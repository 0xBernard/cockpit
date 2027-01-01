use super::*;
use axum::{http::header, routing::get};
use reqwest::Method;

async fn launch(root: &Path, api_base_url: Option<String>) -> RunningDaemon {
    let mut config = Config::default_providers();
    let api = config.providers.get_mut("grok_api").unwrap();
    api.base_url = api_base_url;
    let registry = BackendRegistry::from_config(&config);
    RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir: root.join("data"),
            config_path: root.join("config.toml"),
            home_dir: root.join("home"),
            workflows_dir: None,
        },
        config,
        registry,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn grok_credentials_routes() {
    removed_oauth_routes_return_not_found().await;
    provider_api_key_requires_auth_and_stores_only_a_managed_file().await;
    deleting_provider_api_key_preserves_external_files_and_failed_saves().await;
}

async fn removed_oauth_routes_return_not_found() {
    let dir = TempDir::new("removed-grok-oauth-routes");
    let daemon = launch(dir.path(), None).await;
    let client = reqwest::Client::new();
    for (method, path) in [
        (Method::POST, "start"),
        (Method::GET, "status"),
        (Method::POST, "status"),
        (Method::POST, "logout"),
    ] {
        let response = client
            .request(
                method,
                format!("{}/api/providers/grok/oauth/{path}", daemon.base_url),
            )
            .bearer_auth(&daemon.token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    daemon.shutdown().await.unwrap();
}

async fn provider_api_key_requires_auth_and_stores_only_a_managed_file() {
    const SECRET: &str = "xai-test-secret-key-12345";
    let dir = TempDir::new("provider-api-key");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let api = Router::new().route(
        "/v1/models",
        get(|headers: axum::http::HeaderMap| async move {
            if headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                == Some(SECRET)
            {
                (StatusCode::OK, Json(json!({"data": [{"id": "grok-4.7"}]})))
            } else {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error": "missing key"})),
                )
            }
        }),
    );
    let api_task = tokio::spawn(async move { axum::serve(listener, api).await });
    let daemon = launch(dir.path(), Some(api_base_url)).await;
    let config_path = &daemon.state.config_path;
    let config_dir = config_path.parent().unwrap();
    let key_dir = config_dir.join("api-keys");
    let key_path = key_dir.join("grok_api.key");
    let providers_url = format!("{}/api/providers", daemon.base_url);
    let provider_url = format!("{providers_url}/grok_api");
    let api_key_url = format!("{provider_url}/api-key");
    let client = reqwest::Client::new();

    for method in [Method::PUT, Method::DELETE] {
        let response = client
            .request(method, &api_key_url)
            .json(&json!({"api_key": SECRET}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(!response.text().await.unwrap().contains(SECRET));
    }

    for method in [Method::PUT, Method::DELETE] {
        let invalid = client
            .request(method, format!("{providers_url}/..%2Fevil/api-key"))
            .bearer_auth(&daemon.token)
            .json(&json!({"api_key": SECRET}))
            .send()
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        let body = invalid.text().await.unwrap();
        assert!(!body.contains(SECRET));
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap()["error"]["code"],
            "invalid_provider_id"
        );
    }
    assert!(!key_dir.exists());
    assert!(!config_dir.join("evil.key").exists());

    for invalid_body in [
        json!(SECRET),
        json!({"api_key": " "}),
        json!({"api_key": format!("{SECRET}\ninvalid")}),
        json!({"api_key": "x".repeat(513)}),
    ] {
        let invalid = client
            .put(&api_key_url)
            .bearer_auth(&daemon.token)
            .json(&invalid_body)
            .send()
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        let body = invalid.text().await.unwrap();
        assert!(!body.contains(SECRET));
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap()["error"]["code"],
            "invalid_api_key"
        );
    }
    assert!(!key_dir.exists());

    let put = client
        .put(&api_key_url)
        .bearer_auth(&daemon.token)
        .json(&json!({"api_key": format!("  {SECRET}  ")}))
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), StatusCode::OK);
    let response_text = put.text().await.unwrap();
    assert!(!response_text.contains(SECRET));
    let health: BackendHealth = serde_json::from_str(&response_text).unwrap();
    assert!(health.reachable);
    assert_eq!(health.authenticated, Some(true));
    assert!(fs::read_to_string(&key_path).unwrap() == SECRET);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(!fs::read_to_string(config_path).unwrap().contains(SECRET));
    let cfg = Config::load(config_path).unwrap();
    assert_eq!(
        cfg.providers["grok_api"].api_key_file.as_deref(),
        key_path.to_str()
    );

    let patch = client
        .patch(&provider_url)
        .bearer_auth(&daemon.token)
        .json(&json!({"default_effort": "medium"}))
        .send()
        .await
        .unwrap();
    assert_eq!(patch.status(), StatusCode::NO_CONTENT);
    let cfg = Config::load(config_path).unwrap();
    assert_eq!(
        cfg.providers["grok_api"].api_key_file.as_deref(),
        key_path.to_str()
    );

    assert_eq!(
        cfg.providers["grok_api"].default_effort.as_deref(),
        Some("medium")
    );
    let health: BackendHealth = client
        .post(format!("{provider_url}/health"))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(health.reachable);
    assert_eq!(health.authenticated, Some(true));

    let delete = client
        .delete(&api_key_url)
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(delete.status(), StatusCode::NO_CONTENT);
    assert!(!key_path.exists());
    let cfg = Config::load(config_path).unwrap();
    assert!(cfg.providers["grok_api"].api_key_file.is_none());
    assert_eq!(
        cfg.providers["grok_api"].api_key_env.as_deref(),
        Some("XAI_API_KEY")
    );

    daemon.shutdown().await.unwrap();
    api_task.abort();
}

async fn deleting_provider_api_key_preserves_external_files_and_failed_saves() {
    let dir = TempDir::new("external-provider-api-key");
    let daemon = launch(dir.path(), None).await;
    let config_path = &daemon.state.config_path;
    let client = reqwest::Client::new();
    let api_key_url = format!("{}/api/providers/grok_api/api-key", daemon.base_url);
    let external_key = dir.path().join("external.key");
    fs::write(&external_key, "external-test-key").unwrap();
    let api_key_dir = config_path.parent().unwrap().join("api-keys");
    fs::create_dir_all(&api_key_dir).unwrap();
    let managed_key = api_key_dir.join("grok_api.key");
    fs::write(&managed_key, "managed-test-key").unwrap();
    daemon
        .state
        .config
        .write()
        .unwrap()
        .providers
        .get_mut("grok_api")
        .unwrap()
        .api_key_file = Some(managed_key.to_str().unwrap().to_owned());

    // A directory at the config path makes persistence fail without writing outside the fixture.
    fs::create_dir(config_path).unwrap();
    let failed = client
        .delete(&api_key_url)
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        failed.json::<Value>().await.unwrap()["error"]["code"],
        "config_save_failed"
    );
    assert!(managed_key.is_file());
    assert_eq!(
        daemon.state.config.read().unwrap().providers["grok_api"]
            .api_key_file
            .as_deref(),
        managed_key.to_str()
    );
    let failed = client
        .put(&api_key_url)
        .bearer_auth(&daemon.token)
        .json(&json!({"api_key": "replacement-test-key"}))
        .send()
        .await
        .unwrap();
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        failed.json::<Value>().await.unwrap()["error"]["code"],
        "config_save_failed"
    );
    assert!(fs::read_to_string(&managed_key).unwrap() == "managed-test-key");
    fs::remove_dir(config_path).unwrap();

    daemon
        .state
        .config
        .write()
        .unwrap()
        .providers
        .get_mut("grok_api")
        .unwrap()
        .api_key_file = Some(external_key.to_str().unwrap().to_owned());
    let delete = client
        .delete(&api_key_url)
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(delete.status(), StatusCode::NO_CONTENT);
    assert!(external_key.is_file());
    assert!(Config::load(config_path).unwrap().providers["grok_api"]
        .api_key_file
        .is_none());

    daemon.shutdown().await.unwrap();
}
