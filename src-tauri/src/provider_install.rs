use super::DaemonRuntime;
use tauri::State;

#[cfg(any(windows, test))]
fn installer(mode: &str, transport: &str) -> Result<(&'static str, &'static str), String> {
    if !matches!(mode, "local_spawned" | "local_attached") {
        return Err("Local daemon required.".into());
    }
    // Never interpolate provider configuration or user input into a shell command.
    match transport {
        "agy_acp" | "agy_cli" => Ok((
            "agy",
            "Invoke-RestMethod https://antigravity.google/cli/install.ps1 | Invoke-Expression",
        )),
        "codex_cli" => Ok((
            "codex",
            "Invoke-RestMethod https://chatgpt.com/codex/install.ps1 | Invoke-Expression",
        )),
        "claude_cli" => Ok((
            "claude",
            "Invoke-RestMethod https://claude.ai/install.ps1 | Invoke-Expression",
        )),
        "opencode_cli" => Ok((
            "opencode",
            "npm.cmd install -g @opencode/cli; if ($LASTEXITCODE) { exit 1 }",
        )),
        _ => Err("Unsupported CLI.".into()),
    }
}

#[tauri::command]
pub async fn install_cli(state: State<'_, DaemonRuntime>, transport: String) -> Result<(), String> {
    #[cfg(not(windows))]
    {
        let _ = (state, transport);
        Err("Windows required.".into())
    }
    #[cfg(windows)]
    {
        use cockpit_core::adapters::resolve_binary;
        use std::{os::windows::process::CommandExt, path::Path, process::Command};
        let (binary, script) = installer(&state.connection.mode, &transport)?;
        tauri::async_runtime::spawn_blocking(move || {
            if resolve_binary(Path::new(binary)).is_some() {
                return Ok(());
            }
            if binary == "opencode" && resolve_binary(Path::new("npm")).is_none() {
                return Err("OpenCode installation requires npm.".into());
            }
            let shell =
                Path::new(&std::env::var_os("SystemRoot").ok_or("Windows directory unavailable.")?)
                    .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
            let status = Command::new(shell)
                .current_dir(std::env::temp_dir())
                .creation_flags(0x00000010) // CREATE_NEW_CONSOLE
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!("$ErrorActionPreference='Stop'; {script}"),
                ])
                .status()
                .map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("{binary} installation failed or was cancelled."));
            }
            if resolve_binary(Path::new(binary)).is_none() {
                return Err(format!(
                    "{binary} not detected after installation. Restart Cockpit and check again."
                ));
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_supported_transports_only() {
        for (transport, binary) in [
            ("agy_acp", "agy"),
            ("agy_cli", "agy"),
            ("codex_cli", "codex"),
            ("opencode_cli", "opencode"),
            ("claude_cli", "claude"),
        ] {
            assert_eq!(installer("local_spawned", transport).unwrap().0, binary);
            assert!(installer("remote", transport).is_err());
        }
        assert!(installer("local_attached", "chatgpt_plan").is_err());
        assert!(installer("local_attached", "codex_cli; unknown").is_err());
    }
}
