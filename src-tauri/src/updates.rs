use semver::Version;
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};
use tauri::Manager;

fn github(args: &[&str], directory: &Path) -> Result<String, String> {
    let mut cmd = Command::new("gh");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let output = cmd
        .current_dir(directory)
        .env("GH_PROMPT_DISABLED", "1")
        .args(args)
        .args(["--repo", "github.com/miranorthstar/cockpit"])
        .output()
        .map_err(|_| "Install GitHub CLI (gh), then restart Cockpit.")?;
    if !output.status.success() {
        return Err(
            "Check your connection and private repository access with gh auth status.".into(),
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn newer(tag: &str, current: &Version) -> Option<Version> {
    let version = Version::parse(tag.strip_prefix('v')?).ok()?;
    (version.pre.is_empty() && version.build.is_empty() && &version > current).then_some(version)
}

#[tauri::command]
pub async fn check_update(app: tauri::AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let tag = github(
            &[
                "release",
                "list",
                "--exclude-drafts",
                "--exclude-pre-releases",
                "--limit",
                "1",
                "--json",
                "tagName",
                "--jq",
                ".[0].tagName // empty",
            ],
            &std::env::temp_dir(),
        )?;
        Ok(newer(&tag, &app.package_info().version).map(|v| v.to_string()))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn matches_checksum(sums: &str, filename: &str, bytes: &[u8]) -> bool {
    let expected = format!("{:X}  {filename}", Sha256::digest(bytes));
    sums.lines()
        .any(|line| line.eq_ignore_ascii_case(&expected))
}

#[tauri::command]
pub async fn download_update(app: tauri::AppHandle, version: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let tag = format!("v{version}");
        let release = newer(&tag, &app.package_info().version).ok_or("Invalid update version.")?;
        let downloads = app.path().download_dir().map_err(|e| e.to_string())?;
        let staging = tempfile::tempdir_in(&downloads).map_err(|e| e.to_string())?;
        let filename = format!("Cockpit_{release}_x64-setup.exe");
        github(
            &[
                "release",
                "download",
                &tag,
                "--pattern",
                &filename,
                "--pattern",
                "SHA256SUMS.txt",
            ],
            staging.path(),
        )?;
        let installer = staging.path().join(&filename);
        let sums =
            fs::read_to_string(staging.path().join("SHA256SUMS.txt")).map_err(|e| e.to_string())?;
        let bytes = fs::read(&installer).map_err(|e| e.to_string())?;
        if !matches_checksum(&sums, &filename, &bytes) {
            return Err("Installer checksum mismatch. Download discarded.".into());
        }
        let target = downloads.join(filename);
        // Never replace an existing download.
        fs::hard_link(installer, &target)
            .map_err(|e| format!("Could not save {}. {e}", target.display()))?;
        Ok(target.display().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_stable_releases() {
        let current = Version::new(0, 1, 9);
        assert!(newer("v0.1.10", &current).is_some());
        for tag in ["", "v0.1.9", "v0.1.8", "v0.2.0-beta", "v0.2.0/other"] {
            assert!(newer(tag, &current).is_none());
        }
    }

    #[test]
    fn require_matching_file_and_digest() {
        let sums = format!("{:X}  setup.exe\r\n", Sha256::digest(b"ok"));
        assert!(matches_checksum(&sums, "setup.exe", b"ok"));
        assert!(!matches_checksum(&sums, "setup.exe", b"changed"));
        assert!(!matches_checksum(&sums, "other.exe", b"ok"));
    }
}
