use super::*;

async fn launch(root: &Path) -> RunningDaemon {
    let config_path = root.join("config.toml");
    let config = Config::load_or_default(&config_path);
    RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir: root.join("data"),
            config_path,
            home_dir: root.join("home"),
            workflows_dir: None,
        },
        config,
        BackendRegistry::new(),
    )
    .await
    .unwrap()
}

async fn api(daemon: &RunningDaemon, body: Option<Value>, expected: StatusCode) -> Value {
    let url = format!("{}/api/model-tiers", daemon.base_url);
    let client = reqwest::Client::new();
    let request = match body {
        Some(body) => client.put(url).json(&body),
        None => client.get(url),
    };
    let response = request.bearer_auth(&daemon.token).send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, expected, "{text}");
    serde_json::from_str(&text).unwrap()
}

fn provider<'a>(view: &'a Value, id: &str) -> &'a Value {
    view["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap()
}

#[tokio::test]
async fn edits_preserve_private_toml_and_apply_to_the_running_daemon() {
    let tmp = TempDir::new("tiers-edit");
    let path = tmp.path().join("config.toml");
    let source = r#"# operator settings
[providers."my.local"]
enabled = false
display_name = "My Local"
transport = "openai_compat"
base_url = "https://private.invalid/v1"
api_key_file = "/private/secret.txt"
model_catalog = ["vendor/model:v1", "default", "not an id", "vendor/model:v1"]
tiers = { medium = 'old', light = 'small' } # local defaults

[providers.claude]
transport = 'claude_cli'
enabled = false
[providers.claude.tiers]
heavy = "old-heavy" # preferred for planning
other_key = 'keep'

[unrelated]
key = 'old'
"#;
    fs::write(&path, source).unwrap();
    let daemon = launch(tmp.path()).await;
    let view = api(&daemon, None, StatusCode::OK).await;
    assert!(!view.to_string().contains("private"));
    assert_eq!(
        provider(&view, "my.local"),
        &json!({
            "id":"my.local", "name":"My Local", "enabled":false,
            "models":["vendor/model:v1"], "defaults":{}, "tiers":{"medium":"old", "light":"small"}
        })
    );
    let defaults = Config::default_providers().providers["claude"]
        .tiers
        .clone();
    let claude = provider(&view, "claude");
    assert_eq!(claude["defaults"], json!(defaults));
    let suggestions = claude["models"].as_array().unwrap();
    assert!(suggestions.contains(&json!(defaults.heavy)));
    assert!(suggestions.contains(&json!("old-heavy")));
    assert_eq!(claude["tiers"]["heavy"], "old-heavy");
    assert_eq!(claude["tiers"]["light"], json!(defaults.light));
    // A separate edit to an unrelated setting must survive a tier change.
    let changed = source.replace("key = 'old'", "key = 'edited'");
    fs::write(&path, &changed).unwrap();
    let saved = api(
        &daemon,
        Some(json!({
            "provider":"claude", "expected":claude["tiers"], "tiers":{"heavy":"new-heavy"}
        })),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        changed.replace("old-heavy", "new-heavy")
    );
    assert_eq!(provider(&saved, "claude")["tiers"]["heavy"], "new-heavy");
    assert_eq!(
        daemon.state.config.read().unwrap().providers["claude"]
            .tiers
            .resolve("heavy"),
        Some("new-heavy")
    );
    let saved = api(
        &daemon,
        Some(json!({
            "provider":"my.local", "expected":provider(&saved, "my.local")["tiers"],
            "tiers":{"medium":null, "heavy":"vendor/model:v1"}
        })),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        provider(&saved, "my.local")["tiers"],
        json!({"heavy":"vendor/model:v1"})
    );
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("# local defaults"));
    let saved = api(
        &daemon,
        Some(json!({
            "provider":"claude", "expected":provider(&saved,"claude")["tiers"], "tiers":{}
        })),
        StatusCode::OK,
    )
    .await;
    let reset = fs::read_to_string(&path).unwrap();
    assert!(reset.contains("# preferred for planning"));
    assert!(!reset.contains("new-heavy"));
    assert!(reset.contains("other_key = 'keep'"));
    assert_eq!(api(&daemon, None, StatusCode::OK).await, saved);
    daemon.shutdown().await.unwrap();
    let restarted = launch(tmp.path()).await;
    assert_eq!(api(&restarted, None, StatusCode::OK).await, saved);
    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn first_save_preserves_builtin_provider_and_reset_inherits_defaults() {
    let tmp = TempDir::new("tiers-default");
    let daemon = launch(tmp.path()).await;
    let path = &daemon.state.config_path;
    let view = api(&daemon, None, StatusCode::OK).await;
    let claude = provider(&view, "claude");
    assert!(!path.exists());
    api(
        &daemon,
        Some(json!({"provider":"claude","expected":claude["tiers"],"tiers":{}})),
        StatusCode::OK,
    )
    .await;
    assert!(!path.exists());
    let saved = api(&daemon, Some(json!({
        "provider":"claude", "expected":claude["tiers"],
        "tiers":{"heavy":"opus-custom", "medium":claude["tiers"]["medium"], "light":"custom-fast"}
    })), StatusCode::OK).await;
    let persisted = Config::load(path).unwrap();
    assert_eq!(persisted.providers.len(), 1);
    let stored = &persisted.providers["claude"];
    assert!(!stored.enabled);
    assert_eq!(stored.transport, "claude_cli");
    assert_eq!(stored.binary.as_deref(), Some(Path::new("claude")));
    assert_eq!(stored.tiers.medium, None);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
    }
    let reset = api(&daemon, Some(json!({
        "provider":"claude", "expected":provider(&saved, "claude")["tiers"], "tiers":{"heavy":null}
    })), StatusCode::OK).await;
    assert_eq!(reset, view);
    assert_eq!(
        Config::load(path).unwrap().providers["claude"].tiers,
        Default::default()
    );
    assert_eq!(
        Config::load_or_default(path).providers["claude"].tiers,
        Config::default_providers().providers["claude"].tiers
    );
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn rejects_unsafe_or_incomplete_requests_before_writing() {
    let tmp = TempDir::new("tiers-invalid");
    let daemon = launch(tmp.path()).await;
    let url = format!("{}/api/model-tiers", daemon.base_url);
    let request = json!({"provider":"ollama", "expected":{}, "tiers":{"heavy":"local"}});
    let response = reqwest::Client::new()
        .put(&url)
        .json(&request)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    for invalid in [
        "",
        " ",
        "default",
        "-flag",
        "two words",
        "a/../b",
        "a/..",
        "a//b",
        "bad/",
        "$secret",
        "c\nd",
        "模型",
        &"a".repeat(161),
    ] {
        let mut body = request.clone();
        body["tiers"]["heavy"] = json!(invalid);
        api(&daemon, Some(body), StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    for invalid in [
        json!({"provider":"ollama","tiers":{}}),
        json!({"provider":"ollama","expected":{}}),
        json!({"provider":"ollama","expected":{},"tiers":[]}),
        json!({"provider":"ollama","expected":{"lite":null},"tiers":{}}),
        json!({"provider":"ollama","expected":{},"tiers":{"other":"model"}}),
        json!({"provider":"ollama","expected":{},"tiers":{"heavy":true}}),
        json!({"provider":"ollama","expected":{},"tiers":{},"enabled":false}),
    ] {
        api(&daemon, Some(invalid), StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    api(
        &daemon,
        Some(json!({"provider":"missing","expected":{},"tiers":{}})),
        StatusCode::NOT_FOUND,
    )
    .await;
    assert!(!daemon.state.config_path.exists());
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn stale_or_failed_saves_never_change_disk_or_memory() {
    let tmp = TempDir::new("tiers-conflict");
    let daemon = launch(tmp.path()).await;
    let path = &daemon.state.config_path;
    let original = json!({"provider":"ollama", "expected":{}, "tiers":{"light":"old"}});
    let saved = api(&daemon, Some(original.clone()), StatusCode::OK).await;
    let first = fs::read_to_string(path).unwrap();
    api(&daemon, Some(original), StatusCode::CONFLICT).await;
    assert_eq!(fs::read_to_string(path).unwrap(), first);
    let next = json!({"provider":"ollama", "expected":{"light":"old"}, "tiers":{"light":"new"}});
    for (source, status) in [
        (first.replace("old", "external"), StatusCode::CONFLICT),
        (
            "[malformed private-secret".to_owned(),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "[providers.ollama]\ntransport = 42".to_owned(),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ] {
        fs::write(path, &source).unwrap();
        let error = api(&daemon, Some(next.clone()), status).await;
        assert!(!error.to_string().contains("private-secret"));
        assert_eq!(fs::read_to_string(path).unwrap(), source);
        assert_eq!(api(&daemon, None, StatusCode::OK).await, saved);
    }
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn concurrent_editors_cannot_silently_overwrite_one_another() {
    let tmp = TempDir::new("tiers-concurrent");
    let daemon = launch(tmp.path()).await;
    let client = reqwest::Client::new();
    let put = |model| {
        client
            .put(format!("{}/api/model-tiers", daemon.base_url))
            .bearer_auth(&daemon.token)
            .json(&json!({"provider":"ollama", "expected":{}, "tiers":{"heavy":model}}))
            .send()
    };
    let (first, second) = tokio::join!(put("one"), put("two"));
    let mut results = [first.unwrap(), second.unwrap()];
    results.sort_by_key(|response| response.status());
    let [winner, conflict] = results;
    assert_eq!(winner.status(), StatusCode::OK);
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let saved: Value = winner.json().await.unwrap();
    assert_eq!(api(&daemon, None, StatusCode::OK).await, saved);
    let persisted = Config::load(&daemon.state.config_path).unwrap();
    assert_eq!(
        provider(&saved, "ollama")["tiers"],
        json!(persisted.providers["ollama"].tiers)
    );
    daemon.shutdown().await.unwrap();
}
