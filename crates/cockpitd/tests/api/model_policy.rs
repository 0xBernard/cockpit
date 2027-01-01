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

#[tokio::test]
async fn provider_edits_do_not_forget_retired_catalog_aliases() {
    let tmp = TempDir::new("retired-alias");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let sends = Arc::new(AtomicUsize::new(0));
    let count = sends.clone();
    let app = Router::new()
        .route(
            "/models",
            axum::routing::get(|| async {
                Json(json!({"data":[
                    {"id":"slot-1","name":"Claude Sonnet"},
                    {"id":"slot-2","name":"Allowed"}
                ]}))
            }),
        )
        .route(
            "/chat/completions",
            post(move || async move {
                count.fetch_add(1, Ordering::SeqCst);
                StatusCode::BAD_REQUEST
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut cfg = Config::default_providers();
    cfg.providers.clear();
    let mut provider = ProviderConfig {
        enabled: true,
        transport: "openai_compat".into(),
        base_url: Some(endpoint.clone()),
        model_catalog: vec!["slot-1".into(), "slot-2".into()],
        ..Default::default()
    };
    provider.tiers.medium = Some("slot-1".into());
    cfg.providers.insert("proxy".into(), provider);
    let config_path = tmp.path().join("config.toml");
    cfg.save(&config_path).unwrap();
    let registry = BackendRegistry::from_config(&cfg);
    let daemon = RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir: tmp.path().join("data"),
            home_dir: tmp.path().join("home"),
            config_path,
            workflows_dir: None,
        },
        cfg,
        registry,
    )
    .await
    .unwrap();
    daemon
        .state
        .db
        .create_session_with_id(
            Some("test"),
            None,
            cockpit_core::Mode::Chat,
            "Before",
            None,
            None,
        )
        .unwrap();
    let client = reqwest::Client::new();
    let request = |method, path: &str| {
        client
            .request(method, format!("{}/api/{path}", daemon.base_url))
            .bearer_auth(&daemon.token)
    };
    let refresh = request(Method::POST, "providers/proxy/models/refresh")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(refresh.as_array().unwrap().len(), 1);
    assert_eq!(refresh[0]["model_id"], "slot-2");
    let tiers = request(Method::GET, "model-tiers")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(!tiers.to_string().contains("slot-1"));
    let visible = &tiers["providers"][0]["tiers"];
    let fixed = request(Method::PUT, "model-tiers")
        .json(&json!({"provider":"proxy","expected":visible,"tiers":{"medium":"slot-2"}}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(fixed["providers"][0]["tiers"]["medium"], "slot-2");
    assert!(!fixed.to_string().contains("slot-1"));

    for (method, path, body) in [
        (Method::PATCH, "providers/other", json!({"enabled":false})),
        (Method::DELETE, "providers/other", json!({})),
        (
            Method::PATCH,
            "providers/proxy",
            json!({"display_name":"Updated"}),
        ),
        (Method::PATCH, "providers/proxy", json!({"enabled":false})),
        (Method::PATCH, "providers/proxy", json!({"enabled":true})),
        (Method::DELETE, "providers/proxy", json!({})),
        (
            Method::PATCH,
            "providers/proxy",
            json!({"enabled":true,"transport":"openai_compat","base_url":endpoint}),
        ),
    ] {
        let response = request(method, path).json(&body).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "{path} {body}");
        let snapshot = request(Method::GET, "bootstrap?compact=true")
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(!snapshot["providers"].to_string().contains("slot-1"));
        if daemon.state.registry.read().unwrap().get("proxy").is_some() {
            let turn=request(Method::POST,"sessions/test/turns")
                .json(&json!({"provider_id":"proxy","model_id":"slot-1","mode":"chat","user_text":"test"}))
                .send().await.unwrap();
            assert_eq!(
                turn.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{path} {body}"
            );
            assert_eq!(
                turn.json::<Value>().await.unwrap()["error"]["code"],
                "model_policy"
            );
        }
    }
    assert_eq!(sends.load(Ordering::SeqCst), 0);
    assert!(daemon.state.db.list_sessions().unwrap()[0]
        .messages
        .is_empty());
    daemon.shutdown().await.unwrap();
    server.abort();
}
