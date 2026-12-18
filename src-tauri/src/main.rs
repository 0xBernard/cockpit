#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod updates;
mod cloud_keys;
mod provider_install;

use cockpit_core::{
    config::{Config, DaemonConfig},
    default_data_dir,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{Manager, RunEvent, State};

#[derive(Clone, Debug, Serialize)]
struct DaemonConnection {
    label: Option<String>,
    base_url: String,
    token: String,
    mode: String,
}

#[derive(Debug, Deserialize)]
struct DiscoveryFile {
    pid: u32,
    base_url: String,
}

struct DaemonRuntime {
    connection: DaemonConnection,
    data_dir: PathBuf,
    spawned_child: Mutex<Option<Child>>,
    persist_on_close: bool,
}

#[tauri::command]
fn get_daemon_connection(state: State<'_, DaemonRuntime>) -> DaemonConnection {
    state.connection.clone()
}

#[cfg(windows)]
mod win_notify {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::{
            Shell::{
                Shell_NotifyIconW, NIIF_INFO, NIF_ICON, NIF_INFO, NIF_TIP, NIM_ADD, NIM_DELETE,
                NIM_MODIFY, NOTIFYICONDATAW,
            },
            WindowsAndMessaging::{LoadIconW, IDI_APPLICATION},
        },
    };

    const TRAY_ICON_ID: u32 = 1;
    static ICON_ADDED: AtomicBool = AtomicBool::new(false);
    static LAST_HWND: AtomicUsize = AtomicUsize::new(0);

    fn write_utf16<const N: usize>(dest: &mut [u16; N], text: &str) {
        dest.fill(0);
        if N == 0 {
            return;
        }
        let mut idx = 0usize;
        for unit in text.encode_utf16() {
            if idx + 1 >= N {
                break;
            }
            dest[idx] = unit;
            idx += 1;
        }
        dest[idx] = 0;
    }

    pub fn show(hwnd_raw: *mut core::ffi::c_void, title: &str, body: &str) -> Result<(), String> {
        let hwnd = hwnd_raw as HWND;
        LAST_HWND.store(hwnd as usize, Ordering::Relaxed);

        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_INFO | NIF_TIP | NIF_ICON;
        nid.dwInfoFlags = NIIF_INFO;
        nid.hIcon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) };
        write_utf16(&mut nid.szTip, "Cockpit");
        write_utf16(&mut nid.szInfoTitle, title);
        write_utf16(&mut nid.szInfo, body);

        let ok = unsafe {
            if ICON_ADDED.load(Ordering::Relaxed) {
                Shell_NotifyIconW(NIM_MODIFY, &nid) != 0
                    || Shell_NotifyIconW(NIM_ADD, &nid) != 0
            } else {
                Shell_NotifyIconW(NIM_ADD, &nid) != 0
                    || Shell_NotifyIconW(NIM_MODIFY, &nid) != 0
            }
        };

        if ok {
            ICON_ADDED.store(true, Ordering::Relaxed);
            Ok(())
        } else {
            Err("Shell_NotifyIconW failed to display desktop notification.".into())
        }
    }

    pub fn cleanup() {
        if !ICON_ADDED.swap(false, Ordering::Relaxed) {
            return;
        }
        let hwnd_addr = LAST_HWND.swap(0, Ordering::Relaxed);
        if hwnd_addr == 0 {
            return;
        }
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd_addr as HWND;
        nid.uID = TRAY_ICON_ID;
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
}

#[tauri::command]
fn notify_desktop(window: tauri::WebviewWindow, title: String, body: String) -> Result<(), String> {
    let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    #[cfg(windows)]
    {
        let hwnd = window.hwnd().map_err(|e| e.to_string())?;
        win_notify::show(hwnd.0 as *mut core::ffi::c_void, &title, &body)?;
    }
    #[cfg(not(windows))]
    {
        let _ = (title, body);
    }
    Ok(())
}

#[tauri::command]
async fn chatgpt_account(state: State<'_, DaemonRuntime>, action: String) -> Result<(), String> {
    if !matches!(state.connection.mode.as_str(), "local_spawned" | "local_attached") {
        return Err("Manage ChatGPT on the local daemon host.".into());
    }
    #[cfg(windows)]
    {
        use cockpit_core::adapters::chatgpt::auth;
        match action.as_str() {
            "login" => auth::login().await,
            "logout" => auth::logout().await,
            "usage" => auth::manage_usage(),
            _ => return Err("Unknown ChatGPT action.".into()),
        }
        .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = action;
        Err("ChatGPT plan sign-in currently requires Windows.".into())
    }
}

fn read_local_token(data_dir: &Path, daemon_cfg: &DaemonConfig) -> Result<String, String> {
    if let Some(env_var) = daemon_cfg
        .auth_token_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let value = std::env::var(env_var)
            .map_err(|_| format!("daemon.auth_token_env '{env_var}' is not set."))?;
        let trimmed = value.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
        return Err(format!("daemon.auth_token_env '{env_var}' is empty."));
    }

    if let Some(path_str) = daemon_cfg
        .auth_token_file
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let value = fs::read_to_string(path_str)
            .map_err(|e| format!("Failed to read daemon.auth_token_file '{path_str}': {e}"))?;
        let trimmed = value.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
        return Err(format!("daemon.auth_token_file '{path_str}' is empty."));
    }

    let token_path = data_dir.join("daemon.token");
    let value = fs::read_to_string(&token_path)
        .map_err(|e| format!("Failed to read '{}': {e}", token_path.display()))?;
    let trimmed = value.trim().to_string();
    if trimmed.is_empty() {
        return Err(format!("Token file '{}' is empty.", token_path.display()));
    }
    Ok(trimmed)
}

fn desktop_config(
    path: &Path,
    override_url: Option<std::ffi::OsString>,
) -> std::io::Result<Config> {
    if let Some(raw) = override_url {
        // A launcher override must never fall back to starting a local daemon.
        let origin = remote_origin(&raw.to_string_lossy()).map_err(std::io::Error::other)?;
        let mut cfg = Config::default_providers();
        cfg.daemon.remote_url = Some(origin);
        cfg.daemon.remote_token_env = Some("COCKPIT_REMOTE_TOKEN".into());
        return Ok(cfg);
    }
    if !path.try_exists()? {
        return Ok(Config::default_providers());
    }
    // Desktop needs only daemon settings. The server loads its own providers.
    Config::load(path).map_err(|_| {
        std::io::Error::other(
            "Cannot read Cockpit config. Check ~/.config/cockpit/config.toml before starting.",
        )
    })
}

fn remote_origin(raw: &str) -> Result<String, String> {
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid daemon.remote_url")?;
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
    if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Use an HTTPS daemon origin or a loopback SSH tunnel without credentials, path, query or fragment.".into());
    }
    Ok(url.origin().ascii_serialization())
}

fn read_remote_token(daemon_cfg: &DaemonConfig) -> Result<String, String> {
    if let Some(env_var) = daemon_cfg
        .remote_token_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let value = std::env::var(env_var)
            .map_err(|_| format!("daemon.remote_token_env '{env_var}' is not set."))?;
        let trimmed = value.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
        return Err(format!("daemon.remote_token_env '{env_var}' is empty."));
    }

    if let Some(path_str) = daemon_cfg
        .remote_token_file
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let value = fs::read_to_string(path_str)
            .map_err(|e| format!("Failed to read daemon.remote_token_file '{path_str}': {e}"))?;
        let trimmed = value.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
        return Err(format!("daemon.remote_token_file '{path_str}' is empty."));
    }

    Err(
        "daemon.remote_url is set, but neither daemon.remote_token_file nor daemon.remote_token_env is configured."
            .into(),
    )
}

fn read_discovery(data_dir: &Path) -> Option<DiscoveryFile> {
    let raw = fs::read_to_string(data_dir.join("daemon.json")).ok()?;
    serde_json::from_str::<DiscoveryFile>(&raw).ok()
}

async fn probe_health(client: &reqwest::Client, base_url: &str) -> bool {
    let url = format!("{}/api/health", base_url.trim_end_matches('/'));
    match client
        .get(url)
        .timeout(Duration::from_millis(1200))
        .send()
        .await
    {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

fn locate_cockpitd_binary() -> PathBuf {
    let bin_name = if cfg!(windows) {
        "cockpitd.exe"
    } else {
        "cockpitd"
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(bin_name);
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from(bin_name)
}

fn spawn_local_cockpitd(data_dir: &Path, config_path: &Path) -> Result<Child, String> {
    let binary = locate_cockpitd_binary();
    let mut cmd = Command::new(&binary);
    cmd.arg("--data-dir")
        .arg(data_dir)
        .arg("--config")
        .arg(config_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd.spawn().map_err(|e| {
        format!(
            "Failed to start cockpitd ('{}'): {e}. Build cockpitd alongside cockpit-desktop or ensure it is on PATH.",
            binary.display()
        )
    })
}

async fn resolve_daemon_connection(
    data_dir: &Path,
    config_path: &Path,
    config: &Config,
) -> Result<(DaemonConnection, Option<Child>), String> {
    // 1. Remote daemon override.
    if let Some(remote_url) = config
        .daemon
        .remote_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let base_url = remote_origin(remote_url)?;
        let token = read_remote_token(&config.daemon)?;
        return Ok((
            DaemonConnection {
                base_url,
                token,
                label: std::env::var("COCKPIT_REMOTE_LABEL").ok(),
                mode: "remote".into(),
            },
            None,
        ));
    }

    let client = reqwest::Client::new();

    // 2. Attach to an already-running local cockpitd.
    if let Some(disc) = read_discovery(data_dir) {
        if probe_health(&client, &disc.base_url).await {
            let token = read_local_token(data_dir, &config.daemon)?;
            return Ok((
                DaemonConnection {
                    base_url: disc.base_url.trim_end_matches('/').to_string(),
                    token,
                    label: None,
                    mode: "local_attached".into(),
                },
                None,
            ));
        }
    }

    // 3. Auto-spawn local cockpitd and poll /api/health up to 5 seconds.
    let mut child = spawn_local_cockpitd(data_dir, config_path)?;
    let child_pid = child.id();
    let fallback_url = format!("http://{}", config.daemon.bind.trim());
    let deadline = Instant::now() + Duration::from_secs(5);

    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "Auto-spawned cockpitd exited prematurely with status {status}."
            ));
        }

        let candidate_url = read_discovery(data_dir)
            .filter(|d| d.pid == child_pid)
            .map(|d| d.base_url)
            .unwrap_or_else(|| fallback_url.clone());

        if probe_health(&client, &candidate_url).await {
            if let Ok(token) = read_local_token(data_dir, &config.daemon) {
                return Ok((
                    DaemonConnection {
                        base_url: candidate_url.trim_end_matches('/').to_string(),
                        token,
                        label: None,
                        mode: "local_spawned".into(),
                    },
                    Some(child),
                ));
            }
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let _ = child.kill();
    let _ = child.wait();
    Err("Timed out after 5s waiting for auto-spawned cockpitd to become healthy.".into())
}

fn shutdown_spawned_child(runtime: &DaemonRuntime) {
    if runtime.connection.mode != "local_spawned" || runtime.persist_on_close {
        return;
    }
    let Some(mut child) = runtime
        .spawned_child
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
    else {
        return;
    };

    let pid = child.id();

    #[cfg(unix)]
    {
        // Ask cockpitd for graceful shutdown first so it removes daemon.json cleanly.
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    let _ = child.kill();
    let _ = child.wait();

    // Clean up stale discovery file if it still belongs to the child we just stopped.
    if let Some(disc) = read_discovery(&runtime.data_dir) {
        if disc.pid == pid {
            let _ = fs::remove_file(runtime.data_dir.join("daemon.json"));
        }
    }
}

fn main() {
    let app = tauri::Builder::default()
        .manage(updates::PendingUpdate::default())
        .setup(|app| {
            let data_dir = if std::env::var("COCKPIT_DATA_DIR")
                .ok()
                .is_some_and(|v| !v.trim().is_empty())
            {
                default_data_dir()
            } else {
                app.path()
                    .app_data_dir()
                    .unwrap_or_else(|_| default_data_dir())
            };

            let home_dir = app.path().home_dir().unwrap_or_else(|_| PathBuf::from("."));
            let config_path = Config::default_path(&home_dir);
            let config = desktop_config(&config_path, std::env::var_os("COCKPIT_REMOTE_URL"))?;

            let (connection, spawned_child) = tauri::async_runtime::block_on(
                resolve_daemon_connection(&data_dir, &config_path, &config),
            )
            .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;

            app.manage(DaemonRuntime {
                connection,
                data_dir,
                spawned_child: Mutex::new(spawned_child),
                persist_on_close: config.daemon.persist_on_close,
            });
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.set_focus();
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            chatgpt_account,
            cloud_keys::cloud_key,
            cloud_keys::go_usage,
            updates::check_update,
            provider_install::install_cli,
            provider_install::login_cli,
            updates::prepare_update,
            updates::install_update,
            get_daemon_connection,
            notify_desktop
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Cockpit desktop shell");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            #[cfg(windows)]
            win_notify::cleanup();
            if let Some(runtime) = app_handle.try_state::<DaemonRuntime>() {
                shutdown_spawned_child(&runtime);
            }
        }
    });
}

#[cfg(test)]
mod remote_tests {
    use super::*;

    #[test]
    fn remote_override_is_fail_closed() {
        let path = Path::new("nonexistent-client-profile.toml");
        assert!(desktop_config(path, Some("".into())).is_err());
        let profile = desktop_config(path, Some("http://127.0.0.1:17420".into())).unwrap();
        assert_eq!(
            profile.daemon.remote_url.as_deref(),
            Some("http://127.0.0.1:17420")
        );
        assert_eq!(
            profile.daemon.remote_token_env.as_deref(),
            Some("COCKPIT_REMOTE_TOKEN")
        );
    }

    #[test]
    fn accepts_tls_and_loopback_tunnels_only() {
        assert_eq!(
            remote_origin("https://dev.example.test/").unwrap(),
            "https://dev.example.test"
        );
        assert_eq!(
            remote_origin("http://127.0.0.1:17420").unwrap(),
            "http://127.0.0.1:17420"
        );
        for bad in [
            "http://dev.example.test",
            "http://localhost.example.test",
            "file:///example",
            "https://dev.example.test/api",
            "https://user@dev.example.test",
            "https://dev.example.test/?key=1",
        ] {
            assert!(remote_origin(bad).is_err(), "{bad}");
        }
    }
}
