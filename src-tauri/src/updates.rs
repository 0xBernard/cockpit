use reqwest::{Client, StatusCode};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path, process::Command, time::Duration};
use tauri::Manager;

const LATEST: &str = "https://api.github.com/repos/miranorthstar/cockpit/releases/latest";
const DOWNLOAD: &str = "https://github.com/miranorthstar/cockpit/releases/download";
const MAX_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

struct Update {
    version: Version,
    name: String,
    size: u64,
    digest: String,
}

fn newer(tag: &str, current: &Version) -> Option<Version> {
    let version = Version::parse(tag.strip_prefix('v')?).ok()?;
    (version.pre.is_empty() && version.build.is_empty() && &version > current).then_some(version)
}

fn select(release: Release, current: &Version) -> Result<Option<Update>, String> {
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let Some(version) = newer(&release.tag_name, current) else {
        return Ok(None);
    };
    let name = format!("Cockpit_{version}_x64-setup.exe");
    let asset = release
        .assets
        .into_iter()
        .find(|a| a.name == name)
        .ok_or("Windows installer unavailable.")?;
    let digest = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or("Release checksum unavailable.")?
        .to_owned();
    if !(1..=MAX_BYTES).contains(&asset.size) {
        return Err("Unexpected installer size.".into());
    }
    Ok(Some(Update {
        version,
        name,
        size: asset.size,
        digest,
    }))
}

fn client() -> Result<Client, String> {
    Client::builder()
        .https_only(true)
        .user_agent("Cockpit-Desktop-Updater")
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| e.to_string())
}

async fn latest(client: &Client, current: &Version) -> Result<Option<Update>, String> {
    let response = client
        .get(LATEST)
        .timeout(Duration::from_secs(25))
        .send()
        .await
        .map_err(|_| "Cannot reach GitHub.")?;
    match response.status() {
        StatusCode::OK => (),
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
            return Err("GitHub request limit reached. Try again later.".into())
        }
        _ => return Err(format!("Release check failed ({}).", response.status())),
    }
    select(
        response
            .json()
            .await
            .map_err(|_| "Invalid release information.")?,
        current,
    )
}

impl Update {
    fn verified(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.size
            && format!("{:x}", Sha256::digest(bytes)).eq_ignore_ascii_case(&self.digest)
    }

    fn existing(&self, dir: &Path) -> Option<Vec<u8>> {
        let path = dir.join(&self.name);
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() != self.size {
            return None;
        }
        fs::read(path).ok().filter(|bytes| self.verified(bytes))
    }

    async fn fetch(&self, client: &Client) -> Result<Vec<u8>, String> {
        // Construct the URL from the validated version, never from an IPC argument.
        let mut response = client
            .get(format!("{DOWNLOAD}/v{}/{}", self.version, self.name))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|_| "Installer download failed.")?;
        let mut bytes = Vec::with_capacity(self.size as usize);
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Download interrupted.")?
        {
            if bytes.len() + chunk.len() > self.size as usize {
                return Err("Unexpected installer size.".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        if !self.verified(&bytes) {
            return Err("Installer verification failed.".into());
        }
        Ok(bytes)
    }
}

// Keep verified bytes in the native process. The webview cannot supply a path or a digest.
#[derive(Default)]
pub struct PendingUpdate(std::sync::Mutex<Option<(Version, Vec<u8>)>>);

#[tauri::command]
pub async fn check_update(app: tauri::AppHandle) -> Result<Option<String>, String> {
    Ok(latest(&client()?, &app.package_info().version)
        .await?
        .map(|u| u.version.to_string()))
}

#[tauri::command]
pub async fn prepare_update(app: tauri::AppHandle, version: String) -> Result<(), String> {
    let client = client()?;
    let update = latest(&client, &app.package_info().version)
        .await?
        .filter(|u| u.version.to_string() == version)
        .ok_or("Release changed. Check for updates again.")?;
    let bytes = match app
        .path()
        .download_dir()
        .ok()
        .and_then(|dir| update.existing(&dir))
    {
        Some(bytes) => bytes,
        None => update.fetch(&client).await?,
    };
    *app.state::<PendingUpdate>()
        .0
        .lock()
        .map_err(|_| "Updater unavailable.")? = Some((update.version, bytes));
    Ok(())
}

fn stage(cache: &Path, bytes: &[u8]) -> Result<tempfile::TempPath, String> {
    fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let mut file = tempfile::Builder::new()
        .prefix("Cockpit-")
        .suffix(".exe")
        .tempfile_in(cache)
        .map_err(|e| e.to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    Ok(file.into_temp_path())
}

#[tauri::command]
pub async fn install_update(app: tauri::AppHandle, version: String) -> Result<(), String> {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return Err("Windows x64 required.".into());
    }
    let (_, bytes) = app
        .state::<PendingUpdate>()
        .0
        .lock()
        .map_err(|_| "Updater unavailable.")?
        .take()
        .filter(|(v, _)| v.to_string() == version)
        .ok_or("No verified update ready.")?;
    let cache = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("updates");
    // Atomically replace only our private cache entry, never a user's download.
    let path = cache.join("Cockpit-update.exe");
    stage(&cache, &bytes)?
        .persist(&path)
        .map_err(|e| e.to_string())?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ until CreateProcess has opened the executable
    }
    let guard = options.open(&path).map_err(|e| e.to_string())?;
    if fs::read(&path).map_err(|e| e.to_string())? != bytes {
        return Err("Staged installer verification failed.".into());
    }
    // Tauri NSIS passive upgrade, preserve existing shortcuts and relaunch on success.
    Command::new(path)
        .current_dir(&cache)
        .args(["/P", "/UPDATE", "/R"])
        .spawn()
        .map_err(|e| format!("Could not start installer. {e}"))?;
    drop(guard);
    app.exit(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Release {
        Release {
            tag_name: "v0.1.10".into(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: "Cockpit_0.1.10_x64-setup.exe".into(),
                size: 4,
                digest: Some(format!("sha256:{:x}", Sha256::digest(b"good"))),
            }],
        }
    }

    #[test]
    fn only_newer_stable_releases() {
        let current = Version::new(0, 1, 9);
        assert!(newer("v0.1.10", &current).is_some());
        for tag in ["", "v0.1.9", "v0.1.8", "v0.2.0-beta", "v0.2.0/other"] {
            assert!(newer(tag, &current).is_none());
        }
        let mut r = fixture();
        r.prerelease = true;
        assert!(select(r, &current).unwrap().is_none());
    }

    #[test]
    fn reject_missing_or_unverified_assets() {
        let current = Version::new(0, 1, 0);
        let mut release = fixture();
        release.assets[0].digest = None;
        assert!(select(release, &current).is_err());
        let mut release = fixture();
        release.assets[0].name = "../setup.exe".into();
        assert!(select(release, &current).is_err());
    }

    #[test]
    fn reuse_only_matching_downloads_and_stage_separately() {
        let u = select(fixture(), &Version::new(0, 1, 0)).unwrap().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(&u.name);
        assert!(u.existing(dir.path()).is_none());
        fs::write(&path, b"good").unwrap();
        let bytes = u.existing(dir.path()).unwrap();
        fs::write(&path, b"evil").unwrap();
        assert!(u.existing(dir.path()).is_none());
        let staged = stage(dir.path(), &bytes).unwrap();
        assert_eq!(fs::read(&staged).unwrap(), b"good");
        assert_eq!(fs::read(path).unwrap(), b"evil");
    }

    #[tokio::test]
    #[ignore = "Uses public GitHub release API and downloads without executing"]
    async fn public_release_download() {
        let http = client().unwrap();
        let u = latest(&http, &Version::new(0, 0, 0))
            .await
            .unwrap()
            .unwrap();
        let bytes = u.fetch(&http).await.unwrap();
        assert!(bytes.starts_with(b"MZ"));
        assert!(u.verified(&bytes));
    }
}
