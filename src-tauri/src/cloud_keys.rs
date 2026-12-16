use super::DaemonRuntime;

#[derive(serde::Serialize)]
pub struct KeyStatus {
    saved: bool,
    legacy: bool,
}

#[tauri::command]
pub async fn cloud_key(
    app: tauri::AppHandle,
    state: tauri::State<'_, DaemonRuntime>,
    provider: String,
    action: String,
    key: Option<String>,
) -> Result<KeyStatus, String> {
    if !matches!(
        state.connection.mode.as_str(),
        "local_attached" | "local_spawned"
    ) {
        return Err("Set up credentials on the daemon host.".into());
    }
    #[cfg(windows)]
    {
        use cockpit_core::adapters::cloud::Cloud;
        use tauri::Manager;
        let cloud = Cloud::from_id(&provider).ok_or("Unknown cloud provider.")?;
        let home = app
            .path()
            .home_dir()
            .map_err(|_| "Windows home folder unavailable.")?;
        match action.as_str() {
            "status" => (),
            "connect" => cloud.connect(key.as_deref().ok_or("Enter a key.")?).await?,
            "import" => cloud.import(&home).await?,
            "finish_import" => cloud.finish_import(&home)?,
            "forget" => cloud.forget()?,
            _ => return Err("Unknown credential operation.".into()),
        }
        Ok(KeyStatus {
            saved: cloud.saved(),
            legacy: cloud.legacy_exists(&home),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (app, provider, action, key);
        Err("Windows Credential Manager is required.".into())
    }
}

#[tauri::command]
pub async fn go_usage(
    app: tauri::AppHandle,
    state: tauri::State<'_, DaemonRuntime>,
) -> Result<cockpit_core::ProviderQuota, String> {
    if !matches!(
        state.connection.mode.as_str(),
        "local_attached" | "local_spawned"
    ) {
        return Err("Check Go usage on the daemon host.".into());
    }
    #[cfg(windows)]
    {
        use tauri::Manager;
        let home = app
            .path()
            .home_dir()
            .map_err(|_| "Windows home folder unavailable.")?;
        cockpit_core::quota::local_go_usage(&home)
            .await
            .map_err(String::from)
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        Err("Configure Go on the daemon host.".into())
    }
}
