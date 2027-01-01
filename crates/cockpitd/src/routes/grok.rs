use super::{error_response, save_provider_config, DaemonState};
use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use cockpit_core::{config::ProviderConfig, store::new_id, xai_oauth, BackendHealth};
use serde::Deserialize;
use std::{
    fs,
    io::{self, Write},
    path::{Path as FsPath, PathBuf},
    sync::Arc,
};

pub(super) fn router() -> Router<Arc<DaemonState>> {
    Router::new()
        .route("/api/providers/{id}/oauth/start", post(start_oauth))
        .route("/api/providers/{id}/oauth/status", get(oauth_status))
        .route("/api/providers/{id}/oauth/logout", post(logout_oauth))
        .route(
            "/api/providers/{id}/api-key",
            put(put_api_key).delete(delete_api_key),
        )
}

fn oauth_path(state: &DaemonState, id: &str) -> Option<PathBuf> {
    state
        .config
        .read()
        .unwrap()
        .providers
        .get(id)
        .filter(|provider| provider.transport == "grok_oauth")
        .map(xai_oauth::token_path_for)
}

fn unsupported_oauth() -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "oauth_unsupported",
        "This provider does not support Grok OAuth.",
    )
}

async fn start_oauth(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    let Some(path) = oauth_path(&state, &id) else {
        return unsupported_oauth();
    };
    let client = xai_oauth::http_client();
    let issuer = xai_oauth::issuer_from_env();
    match xai_oauth::start_device_login(&client, &issuer, &path).await {
        Ok(status) => Json(status).into_response(),
        Err(message) => error_response(StatusCode::BAD_GATEWAY, "oauth_start_failed", message),
    }
}

async fn oauth_status(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    let Some(path) = oauth_path(&state, &id) else {
        return unsupported_oauth();
    };
    Json(xai_oauth::device_flow_status(&path).await).into_response()
}

async fn logout_oauth(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    let Some(path) = oauth_path(&state, &id) else {
        return unsupported_oauth();
    };
    let client = xai_oauth::http_client();
    let issuer = xai_oauth::issuer_from_env();
    match xai_oauth::logout(&client, &issuer, &path).await {
        Ok(()) => {
            state.quotas.invalidate(&id).await;
            state.provider_probes.invalidate(&id);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "oauth_logout_failed",
            "Could not remove the Grok OAuth token.",
        ),
    }
}

#[derive(Deserialize)]
struct PutApiKeyBody {
    api_key: String,
}

fn valid_provider_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn invalid_provider_id() -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_provider_id",
        "Provider ID must contain only ASCII letters, digits, hyphens, or underscores.",
    )
}

fn invalid_api_key() -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_api_key",
        "Provide an API key as a string with 1 to 512 characters and no control characters.",
    )
}

fn config_save_failed() -> Response {
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "config_save_failed",
        "Could not save provider configuration.",
    )
}

fn key_storage_error() -> Response {
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "api_key_write_failed",
        "Could not store the API key.",
    )
}

fn api_key_dir(config_path: &FsPath) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| FsPath::new("."))
        .join("api-keys")
}

fn write_api_key_file(path: &FsPath, contents: &[u8]) -> io::Result<()> {
    let temporary = path.with_file_name(format!(".cockpit-api-key-{}.tmp", new_id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let result = (|| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(contents)?;
        file.sync_all()
    })();
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

async fn put_api_key(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    body: Result<Json<PutApiKeyBody>, JsonRejection>,
) -> Response {
    if !valid_provider_id(&id) {
        return invalid_provider_id();
    }
    let Ok(Json(body)) = body else {
        return invalid_api_key();
    };
    let key = body.api_key.trim();
    if key.is_empty() || key.chars().count() > 512 || key.chars().any(char::is_control) {
        return invalid_api_key();
    }

    let backend = {
        let mut live = state.config.write().unwrap();
        let mut updated = live.clone();
        let entry = updated
            .providers
            .entry(id.clone())
            .or_insert_with(|| ProviderConfig {
                enabled: false,
                transport: "openai_compat".into(),
                ..Default::default()
            });
        let key_dir = api_key_dir(&state.config_path);
        let key_path = key_dir.join(format!("{id}.key"));
        let Some(key_path_str) = key_path.to_str() else {
            return key_storage_error();
        };
        if fs::create_dir_all(&key_dir).is_err()
            || !fs::symlink_metadata(&key_dir).is_ok_and(|meta| meta.is_dir())
        {
            return key_storage_error();
        }

        // Preserve an existing credential if the configuration cannot be saved.
        let previous = match fs::symlink_metadata(&key_path) {
            Ok(meta) if meta.is_file() => match fs::read(&key_path) {
                Ok(contents) => Some(contents),
                Err(_) => return key_storage_error(),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            _ => return key_storage_error(),
        };
        if write_api_key_file(&key_path, key.as_bytes()).is_err() {
            return key_storage_error();
        }
        entry.api_key_file = Some(key_path_str.to_owned());
        if save_provider_config(&state, &mut live, updated, &id).is_err() {
            match previous {
                Some(contents) => {
                    let _ = write_api_key_file(&key_path, &contents);
                }
                None => {
                    let _ = fs::remove_file(&key_path);
                }
            }
            return config_save_failed();
        }
        state.registry.read().unwrap().get(&id)
    };

    state.quotas.invalidate(&id).await;
    state.provider_probes.invalidate(&id);
    let mut health = BackendHealth {
        reachable: false,
        authenticated: None,
        version: None,
        message: Some("Adapter not enabled".into()),
    };
    if let Some(backend) = backend {
        match backend.health_check().await {
            Ok(result) => health = result,
            Err(_) => health.message = Some("Health check failed".into()),
        }
    }
    for field in [&mut health.message, &mut health.version]
        .into_iter()
        .flatten()
    {
        *field = field.replace(key, "[REDACTED]");
    }
    Json(health).into_response()
}

fn remove_managed_api_key(key_dir: &FsPath, path: &FsPath) -> io::Result<()> {
    let result: io::Result<()> = (|| {
        if !fs::symlink_metadata(key_dir)?.is_dir() {
            return Ok(());
        }
        let dir = key_dir.canonicalize()?;
        if !path.starts_with(key_dir) && !path.starts_with(&dir) {
            return Ok(());
        }
        let parent = path.parent().unwrap_or_else(|| FsPath::new("."));
        if parent.canonicalize()?.starts_with(&dir) && path.canonicalize()?.starts_with(&dir) {
            fs::remove_file(path)?;
        }
        Ok(())
    })();
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

async fn delete_api_key(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    if !valid_provider_id(&id) {
        return invalid_provider_id();
    }
    let removed = {
        let mut live = state.config.write().unwrap();
        let mut updated = live.clone();
        let old_path = updated
            .providers
            .get_mut(&id)
            .and_then(|entry| entry.api_key_file.take());
        if save_provider_config(&state, &mut live, updated, &id).is_err() {
            return config_save_failed();
        }
        old_path.map_or(Ok(()), |path| {
            remove_managed_api_key(&api_key_dir(&state.config_path), FsPath::new(&path))
        })
    };
    state.quotas.invalidate(&id).await;
    state.provider_probes.invalidate(&id);
    match removed {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "api_key_delete_failed",
            "Could not remove the stored API key file.",
        ),
    }
}
