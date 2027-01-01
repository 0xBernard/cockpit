use super::*;
use reqwest::Method;

#[tokio::test]
async fn rejected_selections_do_not_mutate_config_or_start_work() {
    let tmp = TempDir::new("model-policy");
    let stub = StubBackend::new("stub");
    let calls = stub.turn_counter.clone();
    let daemon = spawn_test_daemon_with_stub(tmp.path(), vec![], stub).await;
    let client = reqwest::Client::new();
    let request = |method, path: &str| {
        client
            .request(method, format!("{}/api/{path}", daemon.base_url))
            .bearer_auth(&daemon.token)
    };
    let session = daemon
        .state
        .db
        .create_session_with_id(
            Some("safe"),
            None,
            cockpit_core::Mode::Chat,
            "unchanged",
            None,
            None,
        )
        .unwrap();
    let config = fs::read(&daemon.state.config_path).ok();
    let turn = json!({"provider_id":"stub","model_id":"claude-sonnet-5-5","mode":"chat","user_text":"test"});
    for (method, path, body) in [
        (
            Method::PATCH,
            "providers/claude-work",
            json!({"enabled":true}),
        ),
        (
            Method::PATCH,
            "providers/stub",
            json!({"binary":"/opt/bin/claude"}),
        ),
        (
            Method::PATCH,
            "providers/stub",
            json!({"transport":"claude_cli"}),
        ),
        (
            Method::PATCH,
            "providers/stub",
            json!({"base_url":"https://api.anthropic.com/v1"}),
        ),
        (
            Method::PATCH,
            "providers/stub",
            json!({"model_catalog":["ok","vendor/sonnet4"]}),
        ),
        (
            Method::PUT,
            "model-tiers",
            json!({"provider":"stub","expected":{},"tiers":{"medium":"claude-opus-5-5"}}),
        ),
        (
            Method::POST,
            "workspaces",
            json!({"name":"bad","root_path":"/unused","default_provider":"personal-claude"}),
        ),
        (
            Method::POST,
            "sessions",
            json!({"mode":"chat","title":"bad","active_model":"claude-opus-5-5"}),
        ),
        (
            Method::PATCH,
            "sessions/safe",
            json!({"title":"changed","model_id":"anthropic/current"}),
        ),
        (Method::POST, "sessions/safe/turns", turn.clone()),
        (Method::POST, "sessions/safe/context", turn.clone()),
        (
            Method::POST,
            "consult",
            json!({"provider_id":"stub","model_id":"claude-sonnet-5-5","user_text":"test"}),
        ),
        (
            Method::POST,
            "sessions/safe/board",
            json!({"action":"role","role":{"name":"QA","provider":"stub","model":"claude-sonnet-5-5","instructions":"review"}}),
        ),
        (
            Method::POST,
            "sessions/safe/board/configure",
            json!({"action":"preview","planner":{"provider":"stub","model":"claude-sonnet-5-5"},"goal":"review"}),
        ),
        (
            Method::POST,
            "sessions/safe/collaboration",
            json!({"action":"background","workers":2,"tokens":1000,"turn":{"provider_id":"stub","model_id":"claude-haiku-5-5","mode":"chat","user_text":"/swarm test"}}),
        ),
        (
            Method::POST,
            "runs",
            json!({"workflow_id":"test","provider_id":"stub","model_id":"claude-haiku-5-5","user_goal":"test"}),
        ),
    ] {
        let response = request(method, path).json(&body).send().await.unwrap();
        let status = response.status();
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
        assert_eq!(
            body["error"]["code"],
            if path == "model-tiers" {
                "invalid_model_tiers"
            } else {
                "model_policy"
            },
            "{path}: {body}"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(&daemon.state.config_path).ok(), config);
    let providers = daemon.state.config.read().unwrap().providers.clone();
    assert!(!providers.contains_key("claude-work"));
    assert!(providers["stub"].binary.is_none());
    assert_eq!(providers["stub"].transport, "codex_cli");
    assert!(providers["stub"].model_catalog.is_empty());
    assert!(daemon.state.db.list_workspaces().unwrap().is_empty());
    let sessions = daemon.state.db.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title, session.title);
    assert!(sessions[0].messages.is_empty());
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn filtered_catalogs_stay_filtered_after_refresh_and_reconnect() {
    let tmp = TempDir::new("model-catalog");
    let daemon = spawn_test_daemon(tmp.path(), vec![]).await;
    daemon
        .state
        .config
        .write()
        .unwrap()
        .providers
        .get_mut("stub")
        .unwrap()
        .model_catalog = vec!["stub-model".into(), "claude-sonnet-5-5".into()];
    let client = reqwest::Client::new();
    let fetch = |method, path: &'static str| {
        let request = client
            .request(method, format!("{}/api/{path}", daemon.base_url))
            .bearer_auth(&daemon.token);
        async move {
            request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let caps = fetch(Method::GET, "capabilities").await;
    for capability in ["model_policy_v1", "review_fallback_v1"] {
        assert_eq!(caps["capabilities"][capability], true);
    }
    for _ in 0..2 {
        let models = fetch(Method::POST, "providers/stub/models/refresh").await;
        assert_eq!(models.as_array().unwrap().len(), 1);
        assert_eq!(models[0]["model_id"], "stub-model");
        let fresh = fetch(Method::GET, "bootstrap/providers").await;
        let cached = fetch(Method::GET, "bootstrap?compact=true").await;
        for providers in [&fresh, &cached["providers"]] {
            assert!(!providers.to_string().to_lowercase().contains("claude"));
            let stub = providers
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == "stub")
                .unwrap();
            assert_eq!(stub["model_catalog"], json!(["stub-model"]));
            assert_eq!(stub["models"], models);
        }
    }
    daemon.shutdown().await.unwrap();
}
