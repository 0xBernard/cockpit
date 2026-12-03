use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
use cockpit_core::{
    config::{Config, ProviderConfig, WebhookConfig},
    Backend, BackendCapabilities, BackendFuture, BackendHealth, BackendRegistry, ModelSpec,
    ProviderId, TurnEvent, TurnHandle, TurnRequest, UsageGranularity,
};
use cockpitd::{DaemonOptions, RunningDaemon};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::net::TcpListener;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("cockpitd-test-{prefix}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct StubBackend {
    id: String,
    turn_counter: AtomicUsize,
}

impl StubBackend {
    fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            turn_counter: AtomicUsize::new(0),
        }
    }
}

impl Backend for StubBackend {
    fn id(&self) -> ProviderId {
        ProviderId(self.id.clone())
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            supports_resume: true,
            supports_streaming: true,
            supports_native_tools: true,
            supports_mcp_injection: false,
            supports_attachments: false,
            supports_tool_disable: true,
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async {
            Ok(BackendHealth {
                reachable: true,
                authenticated: Some(true),
                version: Some("stub-1.0".into()),
                message: None,
            })
        })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        let id = self.id.clone();
        Box::pin(async move {
            Ok(vec![ModelSpec {
                provider_id: ProviderId(id),
                model_id: "stub-model".into(),
                display_name: "Stub Model".into(),
                context_window: Some(128_000),
                supports_reasoning: Some(true),
            }])
        })
    }

    fn send_turn(&self, _req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        let n = self.turn_counter.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(16);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::SessionBound {
                        provider_session_id: format!("stub-thread-{n}"),
                    })
                    .await;
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: format!(
                            "# Step {n} Output\n\nDetailed markdown output for step {n}."
                        ),
                    })
                    .await;
                let _ = tx
                    .send(TurnEvent::UsageReport {
                        input: Some(120),
                        output: Some(45),
                        cache_read: Some(0),
                        cache_write: Some(0),
                        reasoning: Some(0),
                        raw_json: None,
                    })
                    .await;
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    }

    fn close_session<'a>(&'a self, _provider_session_id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn write_test_workflow(workflows_dir: &Path) {
    fs::create_dir_all(workflows_dir).unwrap();
    let wf = r#"
id = "two-step-gated"
title = "Two-Step Gated"
description = "Plan, gate, implement."

[[steps]]
id = "plan"
title = "Plan"
kind = "skill"
sandbox = "read_only"
captures_plan = true
prompt = "Draft a plan for {{user_goal}}."

[[steps]]
id = "approve_plan"
title = "Approve Plan"
kind = "gate"
revise_to = "plan"

[[steps]]
id = "implement"
title = "Implement"
kind = "skill"
sandbox = "workspace_write"
prompt = "Implement the approved plan: {{approved_plan}}"
"#;
    fs::write(workflows_dir.join("two-step-gated.toml"), wf).unwrap();
}

async fn spawn_test_daemon(root: &Path, webhooks: Vec<WebhookConfig>) -> RunningDaemon {
    let data_dir = root.join("data");
    let home_dir = root.join("home");
    let workflows_dir = home_dir.join(".config/cockpit/workflows");
    write_test_workflow(&workflows_dir);

    let mut cfg = Config::default_providers();
    cfg.providers.insert(
        "stub".into(),
        ProviderConfig {
            enabled: true,
            transport: "codex_cli".into(),
            binary: None,
            base_url: None,
            api_key_env: None,
            api_key_file: None,
            auth_source: None,
            default_effort: Some("high".into()),
            permission_mode: None,
            allowed_tools: Vec::new(),
            model_catalog: Vec::new(),
        },
    );
    cfg.daemon.webhooks = webhooks;

    let mut registry = BackendRegistry::new();
    registry.register(Arc::new(StubBackend::new("stub")));

    RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir,
            config_path: home_dir.join(".config/cockpit/config.toml"),
            home_dir,
            workflows_dir: Some(workflows_dir),
        },
        cfg,
        registry,
    )
    .await
    .expect("daemon should start")
}

async fn wait_for_run_status(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    run_id: &str,
    target_status: &str,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let resp = client
            .get(format!("{base_url}/api/runs/{run_id}"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = resp.json().await.unwrap();
        if body["status"].as_str() == Some(target_status) {
            return body;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for run {run_id} to reach '{target_status}'; last body: {body}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn health_is_open_and_all_other_api_routes_require_bearer_auth() {
    let dir = TempDir::new("auth");
    let daemon = spawn_test_daemon(dir.path(), Vec::new()).await;
    let client = reqwest::Client::new();

    // Unauthenticated health succeeds.
    let health = client
        .get(format!("{}/api/health", daemon.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    let health_json: Value = health.json().await.unwrap();
    assert_eq!(health_json["ok"], true);

    // Every protected route rejects missing or wrong token without echoing token.
    for path in [
        "/api/capabilities",
        "/api/workspaces",
        "/api/workflows",
        "/api/runs",
        "/api/gates?status=open",
        "/api/bootstrap",
        "/api/events",
    ] {
        let no_auth = client
            .get(format!("{}{path}", daemon.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(no_auth.status(), StatusCode::UNAUTHORIZED, "GET {path}");
        let body = no_auth.text().await.unwrap();
        assert!(!body.contains(&daemon.token));

        let bad_auth = client
            .get(format!("{}{path}", daemon.base_url))
            .bearer_auth("wrong-token")
            .send()
            .await
            .unwrap();
        assert_eq!(
            bad_auth.status(),
            StatusCode::UNAUTHORIZED,
            "bad auth {path}"
        );
    }

    // Valid Bearer token succeeds.
    let caps = client
        .get(format!("{}/api/capabilities", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(caps.status(), StatusCode::OK);
    let caps_json: Value = caps.json().await.unwrap();
    assert_eq!(caps_json["capabilities"]["can_dispatch"], true);
    assert_eq!(caps_json["capabilities"]["streaming_sse"], true);

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn single_writer_lock_rejects_second_daemon_and_cleans_up_discovery_on_shutdown() {
    let dir = TempDir::new("lock");
    let daemon1 = spawn_test_daemon(dir.path(), Vec::new()).await;

    let discovery_path = dir.path().join("data").join("daemon.json");
    assert!(
        discovery_path.is_file(),
        "daemon.json should exist while running"
    );

    // Second daemon targeting the same data_dir must fail with a lock error pointing to daemon.json.
    let data_dir = dir.path().join("data");
    let home_dir = dir.path().join("home");
    let err = match RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir: data_dir.clone(),
            config_path: home_dir.join(".config/cockpit/config.toml"),
            home_dir: home_dir.clone(),
            workflows_dir: Some(home_dir.join(".config/cockpit/workflows")),
        },
        Config::default_providers(),
        BackendRegistry::new(),
    )
    .await
    {
        Ok(_) => panic!("second daemon should have failed to acquire lock"),
        Err(e) => e,
    };
    assert!(
        err.contains("daemon.json"),
        "expected error mentioning daemon.json, got: {err}"
    );

    // After clean shutdown, daemon.json is removed and a new daemon can acquire the lock.
    daemon1.shutdown().await.unwrap();
    assert!(
        !discovery_path.exists(),
        "daemon.json should be removed on graceful shutdown"
    );

    let daemon2 = spawn_test_daemon(dir.path(), Vec::new()).await;
    assert!(discovery_path.is_file());
    daemon2.shutdown().await.unwrap();
}

#[tokio::test]
async fn end_to_end_automation_idempotency_concurrent_gates_and_step_outputs() {
    let dir = TempDir::new("e2e");
    let ws_dir = dir.path().join("project");
    fs::create_dir_all(&ws_dir).unwrap();

    let daemon = spawn_test_daemon(dir.path(), Vec::new()).await;
    let client = reqwest::Client::new();

    // 1. Upsert workspace.
    let ws_resp = client
        .post(format!("{}/api/workspaces", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "name": "orders-api",
            "root_path": ws_dir.to_string_lossy(),
            "default_provider": "stub",
            "default_model": "stub-model"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ws_resp.status(), StatusCode::OK);
    let ws: Value = ws_resp.json().await.unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_string();

    // 2. Start run without session_id, with approved_plan_md and Idempotency-Key header.
    let start_payload = json!({
        "workspace_id": ws_id,
        "workflow_id": "two-step-gated",
        "provider_id": "stub",
        "model_id": "stub-model",
        "user_goal": "Add health endpoint",
        "approved_plan_md": "Initial plan context",
        "reasoning_effort": "high"
    });
    let create_resp = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .header("Idempotency-Key", "idem-run-001")
        .json(&start_payload)
        .send()
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let run: Value = create_resp.json().await.unwrap();
    let run_id = run["id"].as_str().unwrap().to_string();
    assert_eq!(run["approved_plan_md"], "Initial plan context");
    assert_eq!(run["idempotency_key"], "idem-run-001");
    assert_eq!(run["reasoning_effort"], "high");

    // 3. Exact replay returns 200 OK with the same run ID.
    let replay_resp = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .header("Idempotency-Key", "idem-run-001")
        .json(&start_payload)
        .send()
        .await
        .unwrap();
    assert_eq!(replay_resp.status(), StatusCode::OK);
    let replayed: Value = replay_resp.json().await.unwrap();
    assert_eq!(replayed["id"], run_id);

    // 4. Reusing key with different goal returns 409 Conflict.
    let conflict_resp = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .header("Idempotency-Key", "idem-run-001")
        .json(&json!({
            "workspace_id": ws_id,
            "workflow_id": "two-step-gated",
            "provider_id": "stub",
            "model_id": "stub-model",
            "user_goal": "Different goal",
            "approved_plan_md": "Initial plan context"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);

    // 5. Wait for gate and verify GET /api/gates?status=open envelope.
    let detail = wait_for_run_status(
        &client,
        &daemon.base_url,
        &daemon.token,
        &run_id,
        "awaiting_decision",
    )
    .await;
    assert!(detail["open_gate"].is_object());

    let gates_resp = client
        .get(format!("{}/api/gates?status=open", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(gates_resp.status(), StatusCode::OK);
    let gates: Vec<Value> = gates_resp.json().await.unwrap();
    assert_eq!(gates.len(), 1);
    let gate = &gates[0];
    assert_eq!(gate["run_id"], run_id);
    assert_eq!(gate["form"], "approve");
    assert_eq!(gate["gate_revision"], 1);
    assert_eq!(gate["workspace"]["name"], "orders-api");
    let gate_id = gate["gate_id"].as_str().unwrap().to_string();
    assert_eq!(
        gate["answer"]["path"],
        format!("/api/runs/{run_id}/gates/{gate_id}")
    );

    // 6. Invalid revise (empty note) returns 422 Unprocessable Entity.
    let invalid_revise = client
        .post(format!(
            "{}/api/runs/{run_id}/gates/{gate_id}",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "gate_revision": 1,
            "action": "revise",
            "note": "   "
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid_revise.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 7. Two concurrent approve submissions with gate_revision = 1 -> one 200, one 409 with `run`.
    let url = format!("{}/api/runs/{run_id}/gates/{gate_id}", daemon.base_url);
    let req1 = client
        .post(&url)
        .bearer_auth(&daemon.token)
        .json(&json!({ "gate_revision": 1, "action": "approve", "note": "ship it" }))
        .send();
    let req2 = client
        .post(&url)
        .bearer_auth(&daemon.token)
        .json(&json!({ "gate_revision": 1, "action": "approve", "note": "duplicate" }))
        .send();
    let (r1, r2) = tokio::join!(req1, req2);
    let r1 = r1.unwrap();
    let r2 = r2.unwrap();
    let s1 = r1.status();
    let s2 = r2.status();
    assert!(
        (s1 == StatusCode::OK && s2 == StatusCode::CONFLICT)
            || (s1 == StatusCode::CONFLICT && s2 == StatusCode::OK),
        "expected one 200 and one 409, got {s1} and {s2}"
    );
    let conflict_body: Value = if s1 == StatusCode::CONFLICT {
        r1.json().await.unwrap()
    } else {
        r2.json().await.unwrap()
    };
    assert_eq!(conflict_body["error"]["code"], "gate_conflict");
    assert!(conflict_body["run"]["id"].as_str() == Some(&run_id));

    // 8. Wait for run completion and confirm GET /api/runs/{id} includes step Markdown outputs.
    let finished = wait_for_run_status(
        &client,
        &daemon.base_url,
        &daemon.token,
        &run_id,
        "completed",
    )
    .await;
    let steps = finished["steps"].as_array().unwrap();
    let skill_outputs: Vec<&str> = steps
        .iter()
        .filter(|s| s["step_kind"] == "skill")
        .filter_map(|s| s["assistant_output_md"].as_str())
        .collect();
    assert_eq!(skill_outputs.len(), 2);
    assert!(skill_outputs[0].contains("Detailed markdown output for step 1"));
    assert!(skill_outputs[1].contains("Detailed markdown output for step 2"));

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn sse_stream_delivers_live_workflow_and_turn_events() {
    let dir = TempDir::new("sse");
    let ws_dir = dir.path().join("project");
    fs::create_dir_all(&ws_dir).unwrap();

    let daemon = spawn_test_daemon(dir.path(), Vec::new()).await;
    let client = reqwest::Client::new();

    // Open authenticated SSE stream before starting a run.
    let mut sse_resp = client
        .get(format!("{}/api/events", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);

    // Start a run via REST.
    let ws: Value = client
        .post(format!("{}/api/workspaces", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "name": "sse-ws",
            "root_path": ws_dir.to_string_lossy()
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let create = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "workspace_id": ws["id"],
            "workflow_id": "two-step-gated",
            "provider_id": "stub",
            "model_id": "stub-model",
            "user_goal": "Test live SSE"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create.status(), StatusCode::CREATED);

    // Read chunks until we observe both `workflow_event` and `turn_event` frames.
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut saw_workflow = false;
    let mut saw_turn = false;
    while !(saw_workflow && saw_turn) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for SSE frames; buffer:\n{buf}"
        );
        let chunk = tokio::time::timeout(remaining, sse_resp.chunk())
            .await
            .expect("chunk timeout")
            .unwrap()
            .expect("SSE stream ended prematurely");
        buf.push_str(&String::from_utf8_lossy(&chunk));
        if buf.contains("event: workflow_event") {
            saw_workflow = true;
        }
        if buf.contains("event: turn_event") {
            saw_turn = true;
        }
    }

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn webhooks_deliver_gate_and_finish_events_and_failures_do_not_stall_runs() {
    let dir = TempDir::new("webhooks");
    let ws_dir = dir.path().join("project");
    fs::create_dir_all(&ws_dir).unwrap();

    // Local stub webhook receiver: /ok records payloads; /fail always returns 500.
    let received: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let hook_router = Router::new()
        .route(
            "/ok",
            post(
                |State(rec): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                    rec.lock().unwrap().push(body);
                    StatusCode::OK
                },
            ),
        )
        .route(
            "/fail",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .with_state(received.clone());

    let hook_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_addr = hook_listener.local_addr().unwrap();
    let hook_task = tokio::spawn(async move {
        let _ = axum::serve(hook_listener, hook_router).await;
    });

    let webhooks = vec![
        WebhookConfig {
            url: format!("http://{hook_addr}/ok"),
            events: vec!["gate_waiting".into(), "run_finished".into()],
            secret_env: None,
            timeout_secs: 2,
        },
        WebhookConfig {
            url: format!("http://{hook_addr}/fail"),
            events: vec!["gate_waiting".into(), "run_finished".into()],
            secret_env: None,
            timeout_secs: 1,
        },
    ];

    let daemon = spawn_test_daemon(dir.path(), webhooks).await;
    let client = reqwest::Client::new();

    let ws: Value = client
        .post(format!("{}/api/workspaces", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "name": "hook-ws",
            "root_path": ws_dir.to_string_lossy()
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let run: Value = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "workspace_id": ws["id"],
            "workflow_id": "two-step-gated",
            "provider_id": "stub",
            "model_id": "stub-model",
            "user_goal": "Verify webhooks"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run_id = run["id"].as_str().unwrap().to_string();

    let detail = wait_for_run_status(
        &client,
        &daemon.base_url,
        &daemon.token,
        &run_id,
        "awaiting_decision",
    )
    .await;
    let gate_id = detail["open_gate"]["gate_id"].as_str().unwrap().to_string();

    // Approve gate -> run completes despite the failing /fail webhook.
    let approve = client
        .post(format!(
            "{}/api/runs/{run_id}/gates/{gate_id}",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({ "gate_revision": 1, "action": "approve" }))
        .send()
        .await
        .unwrap();
    assert_eq!(approve.status(), StatusCode::OK);

    let _finished = wait_for_run_status(
        &client,
        &daemon.base_url,
        &daemon.token,
        &run_id,
        "completed",
    )
    .await;

    // Wait briefly for detached webhook deliveries to land.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let events: Vec<String> = received
            .lock()
            .unwrap()
            .iter()
            .filter_map(|v| v["event"].as_str().map(String::from))
            .collect();
        if events.iter().any(|e| e == "gate_waiting") && events.iter().any(|e| e == "run_finished")
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "missing expected webhook events; received: {events:?}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    daemon.shutdown().await.unwrap();
    hook_task.abort();
}
