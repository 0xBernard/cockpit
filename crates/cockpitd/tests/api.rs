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

#[derive(Default)]
struct BlockedHealthProbe {
    calls: AtomicUsize,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

struct StubBackend {
    id: String,
    slow_health: bool,
    turn_counter: Arc<AtomicUsize>,
    health_probe: Option<Arc<BlockedHealthProbe>>,
}

impl StubBackend {
    fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            slow_health: false,
            turn_counter: Arc::new(AtomicUsize::new(0)),
            health_probe: None,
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
            sandbox: cockpit_core::SandboxCapabilities::full(),
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async {
            if self.slow_health {
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
            if let Some(probe) = &self.health_probe {
                probe.calls.fetch_add(1, Ordering::SeqCst);
                probe.started.notify_one();
                probe.release.notified().await;
            }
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
            let allowed = ModelSpec {
                provider_id: ProviderId(id),
                model_id: "stub-model".into(),
                display_name: "Stub Model".into(),
                context_window: Some(128_000),
                supports_reasoning: Some(true),
            };
            Ok(vec![
                ModelSpec {
                    model_id: "opencode-go/claude-haiku-5-5".into(),
                    ..allowed.clone()
                },
                ModelSpec {
                    model_id: "legacy".into(),
                    display_name: "Claude Opus".into(),
                    ..allowed.clone()
                },
                allowed,
            ])
        })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        let n = self.turn_counter.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            let (handle, tx, mut cancel) = TurnHandle::channel(16);
            tokio::spawn(async move {
                if req.user_text.contains("You are @verify")
                    && req.user_text.contains("Read-only pending diffs")
                {
                    assert!(req.user_text.contains("+worker change"));
                    assert_eq!(
                        req.sandbox_policy,
                        Some(cockpit_core::SandboxPolicy::ReadOnly)
                    );
                }
                if req.user_text.contains("You are @")
                    && req.workspace_root.is_some()
                    && req.user_text.contains("test checkout routing")
                {
                    let root = req.workspace_root.as_ref().unwrap();
                    if req.sandbox_policy == Some(cockpit_core::SandboxPolicy::WorkspaceWrite) {
                        fs::write(root.join("README.md"), "worker change").unwrap();
                    } else {
                        assert_eq!(
                            req.sandbox_policy,
                            Some(cockpit_core::SandboxPolicy::ReadOnly)
                        );
                        let is_worktree = root.join(".git").is_file();
                        let expected = if req.user_text.contains("Recheck corrections against")
                            && is_worktree
                        {
                            "worker change"
                        } else {
                            "api test"
                        };
                        assert_eq!(
                            fs::read_to_string(root.join("README.md")).unwrap().trim(),
                            expected
                        );
                    }
                }
                if req.user_text.contains("You are @")
                    && req.user_text.contains("hold until cancelled")
                {
                    let _ = cancel.changed().await;
                    return;
                }
                let _ = tx
                    .send(TurnEvent::SessionBound {
                        provider_session_id: req
                            .provider_session_id
                            .clone()
                            .unwrap_or_else(|| format!("stub-thread-{n}")),
                    })
                    .await;
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: if req.user_text.starts_with("COCKPIT TEAM CONFIGURATION") {
                            assert!(req.tools.is_empty() && req.team.is_none() && req.history.is_empty());
                            assert!(req.structured_output && req.workspace_root.is_none() && req.provider_session_id.is_none());
                            assert!(!req.network_access && !req.user_text.contains("private advice"));
                            assert!(req.user_text.contains(r#""stub":["stub-model"]"#));
                            r#"{"driver":{"provider":"stub","model":"stub-model"},"roles":[{"name":"QA","provider":"stub","model":"stub-model","instructions":"Verify changes."}],"remove":[]}"#.into()
                        } else if req.user_text.starts_with("COCKPIT SWARM PLAN") {
                            if req.user_text.ends_with("configured roles") {
                                assert!(req.user_text.contains("Verify changes."));
                            }
                            assert!(req.tools.is_empty() && req.team.is_none() && req.provider_session_id.is_none());
                            if req.user_text.ends_with("configured roles") {
                                r#"[{"role":"@driver","name":"a","task":"check reasoning"},{"role":"@driver","name":"b","task":"check language"},{"role":"QA","name":"verify","task":"validate","checks":["a","b"]}]"#.into()
                            } else if req.user_text.ends_with("test checkout routing") || req.user_text.ends_with("test background") {
                                r#"[{"role":"@driver","name":"a","task":"test checkout routing"},{"role":"@driver","name":"b","task":"test checkout routing"},{"role":"@driver","name":"verify","task":"check","checks":["a","b"]}]"#.into()
                            } else if req.user_text.ends_with("cancel me") {
                                r#"[{"role":"@driver","name":"a","task":"hold until cancelled"},{"role":"@driver","name":"b","task":"hold until cancelled"},{"role":"@driver","name":"verify","task":"check","checks":["a","b"]}]"#.into()
                            } else if req.user_text.ends_with("invalid plan") {
                                r#"[{"role":"review","task":"read"},{"role":"rogue","task":"skip"}]"#.into()
                            } else {
                                r#"[{"role":"@driver","name":"a","task":"check reasoning"},{"role":"@driver","name":"b","task":"check language"},{"role":"@driver","name":"c","task":"check spelling"},{"role":"@driver","name":"d","task":"find edge cases"},{"role":"@driver","name":"verify","task":"validate","checks":["a","b","c","d"]}]"#.into()
                            }
                        } else if req.user_text.contains("Independently verify the following") && !req.user_text.contains("Swarm delegation is complete") {
                            r#"{"summary":"one correction","fixes":{"a":"correct spelling","rogue":"ignore"}}"#.into()
                        } else if req.user_text.contains("Swarm delegation is complete") {
                            assert!(req.user_text.contains("Detailed markdown"));
                            assert!(req.user_text.contains(r#""verified":true"#));
                            "Synthesis".into()
                        } else if req.user_text.contains("Recheck corrections against") {
                            assert!(req.user_text.contains("correct spelling"));
                            assert!(req.user_text.contains("Detailed markdown"));
                            r#"{"summary":"spelling checked","verified":["a"]}"#.into()
                        } else {
                            format!("# Step {n} Output\n\nDetailed markdown output for step {n}.\n\nSTATUS: completed")
                        },
                    })
                    .await;
                if req.user_text.ends_with("disconnect during turn") {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                }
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
    spawn_test_daemon_with_stub(root, webhooks, StubBackend::new("stub")).await
}

async fn spawn_test_daemon_with_stub(
    root: &Path,
    webhooks: Vec<WebhookConfig>,
    stub: StubBackend,
) -> RunningDaemon {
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
            default_effort: Some("high".into()),
            ..Default::default()
        },
    );
    cfg.daemon.webhooks = webhooks;

    let mut registry = BackendRegistry::new();
    registry.register(Arc::new(stub));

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
async fn team_setup_previews_then_applies_atomically_and_routes_swarm() {
    let dir = TempDir::new("setup");
    let daemon = spawn_test_daemon(dir.path(), vec![]).await;
    let db = &daemon.state.db;
    let id = db.create_session(None, cockpit_core::Mode::Chat, "team", None, None).unwrap().id;
    let client = reqwest::Client::new();
    let url = format!("{}/api/sessions/{id}", daemon.base_url);
    let post = |path: &str, body: serde_json::Value| {
        client.post(format!("{url}/{path}")).bearer_auth(&daemon.token).json(&body).send()
    };
    let plan = json!({"action":"preview","planner":{"provider":"stub","model":"stub-model"},"goal":"Add QA"});
    let preview: serde_json::Value = post("board/configure", plan.clone()).await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(db.roles(&id).unwrap().is_empty());
    assert!(db.get_session_meta(&id).unwrap().unwrap().active_model.is_none());
    let apply = |p: &serde_json::Value| post("board/configure", json!({"action":"apply","preview":p}));
    let mut invalid = preview.clone();
    invalid["changes"]["roles"][0]["model"] = json!("invented");
    assert_eq!(apply(&invalid).await.unwrap().status(), StatusCode::BAD_REQUEST);
    assert!(db.get_session_meta(&id).unwrap().unwrap().active_model.is_none());
    post("board",json!({"action":"role","role":{"name":"Writer","provider":"stub","model":"stub-model","instructions":"private advice"}})).await.unwrap().error_for_status().unwrap();
    assert_eq!(apply(&preview).await.unwrap().status(), StatusCode::BAD_REQUEST);
    let preview = post("board/configure", plan).await.unwrap().error_for_status().unwrap().json().await.unwrap();
    apply(&preview).await.unwrap().error_for_status().unwrap();
    assert_eq!(db.roles(&id).unwrap().len(), 2);
    assert_eq!(db.get_session_meta(&id).unwrap().unwrap().active_model.as_deref(),Some("stub-model"));
    assert!(db.get_session(&id).unwrap().unwrap().messages.is_empty());
    post("turns",json!({"provider_id":"stub","model_id":"stub-model","mode":"chat","user_text":"/swarm --verifier QA configured roles"})).await.unwrap().error_for_status().unwrap();
    tokio::time::timeout(Duration::from_secs(5),async {
        while db.board(&id).unwrap().status=="streaming" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    assert_eq!(db.get_session(&id).unwrap().unwrap().messages.last().unwrap().content_md,"Synthesis");
    assert!(db.board(&id).unwrap().cards.iter().any(|c|c.agent.as_deref()==Some("@verify")));
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn swarm_uses_assigned_roles_reuses_threads_and_rejects_bad_plans() {
    let dir = TempDir::new("swarm");
    let daemon = spawn_test_daemon(dir.path(), Vec::new()).await;
    let db = &daemon.state.db;
    let id = db
        .create_session(
            None,
            cockpit_core::Mode::Chat,
            "driver",
            Some("stub"),
            Some("stub-model"),
        )
        .unwrap()
        .id;
    let client = reqwest::Client::new();
    let send = |text: &str| {
        client.post(format!("{}/api/sessions/{id}/turns",daemon.base_url))
        .bearer_auth(&daemon.token).json(&json!({"provider_id":"stub","model_id":"stub-model","mode":"chat","user_text":text})).send()
    };

    assert_eq!(
        send("/swarm").await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    for text in ["/swarm invalid plan", "/swarm check", "/swarm follow up"] {
        send(text).await.unwrap().error_for_status().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while db.board(&id).unwrap().status == "streaming" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let session = db.get_session(&id).unwrap().unwrap();
        let reply = session.messages.last().unwrap();
        if text.ends_with("invalid plan") {
            assert_eq!(session.status, "error");
            assert!(db.board(&id).unwrap().cards.is_empty());
        } else {
            assert_eq!(reply.content_md, "Synthesis");
            assert_eq!(
                reply
                    .tool_invocations
                    .iter()
                    .filter(|i| i.is_subagent)
                    .count(),
                7
            );
            assert_eq!(
                session.messages[session.messages.len() - 2].content_md,
                text
            );
        }
    }
    let cards = db.board(&id).unwrap().cards;
    assert_eq!(cards.len(), 14);
    assert_eq!(
        cards
            .iter()
            .filter(|c| c.agent.as_deref() == Some("@a"))
            .map(|c| &c.session_id)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        2
    );
    for role in ["@b", "@verify"] {
        let ids: Vec<_> = cards
            .iter()
            .filter(|c| c.agent.as_deref() == Some(role))
            .map(|c| &c.session_id)
            .collect();
        assert_eq!(ids.len(), if role == "@verify" { 4 } else { 2 });
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            2
        );
    }
    let preview = |model: &str| {
        client.post(format!("{}/api/sessions/{id}/context",daemon.base_url))
        .bearer_auth(&daemon.token).json(&json!({"provider_id":"stub","model_id":model,"mode":"chat","user_text":"continue"})).send()
    };
    let same: Value = preview("stub-model").await.unwrap().json().await.unwrap();
    let other: Value = preview("different").await.unwrap().json().await.unwrap();
    assert_eq!(same["history"], json!([]));
    assert_eq!(same["history_truncated"], false);
    assert!(other["history"].as_array().unwrap().len() >= 4);

    send("/swarm cancel me")
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while db
            .board(&id)
            .unwrap()
            .cards
            .iter()
            .filter(|c| c.status == "running")
            .count()
            != 2
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(daemon.state.turns.cancel_session(&id));
        while db.board(&id).unwrap().status == "streaming"
            || db
                .board(&id)
                .unwrap()
                .cards
                .iter()
                .any(|c| c.status == "running")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        db.board(&id)
            .unwrap()
            .cards
            .iter()
            .filter(|c| c.status == "cancelled")
            .count(),
        2
    );
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn consult_is_authenticated_isolated_and_metered() {
    let dir = TempDir::new("consult");
    let daemon = spawn_test_daemon(dir.path(), Vec::new()).await;
    let client = reqwest::Client::new();
    let url = format!("{}/api/consult", daemon.base_url);
    let body = json!({"provider_id":"stub","model_id":"stub-model","user_text":"review"});
    let denied = client.post(&url).json(&body).send().await.unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    let ask = |body: Value| {
        client
            .post(&url)
            .bearer_auth(&daemon.token)
            .json(&body)
            .send()
    };
    let mut invalid = body.clone();
    invalid["workspace_id"] = json!("private");
    assert_eq!(
        ask(invalid).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut unknown = body.clone();
    unknown["provider_id"] = json!("unknown");
    assert_eq!(
        ask(unknown).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let (a, b) = tokio::join!(ask(body.clone()), ask(body));
    let mut ids = Vec::new();
    for response in [a, b] {
        let result: Value = response
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(result["failure"].is_null());
        let s = &result["session"];
        ids.push(s["id"].clone());
        assert_eq!(s["mode"], "chat");
        assert!(s["workspace_id"].is_null());
        assert_eq!(s["status"], "idle");
        assert_eq!(s["messages"].as_array().unwrap().len(), 2);
        let reply = &s["messages"][1];
        assert!(reply["content_md"]
            .as_str()
            .unwrap()
            .contains("Detailed markdown"));
        assert_eq!(reply["usage"]["role_kind"], "subagent");
        assert_eq!(reply["usage"]["input_tokens"], 120);
    }
    assert_ne!(ids[0], ids[1]);
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn named_advisers_resume_native_bindings_across_restarts_and_stay_isolated() {
    let dir = TempDir::new("consult-resume");
    let daemon = spawn_test_daemon(dir.path(), Vec::new()).await;
    let client = reqwest::Client::new();
    async fn ask(daemon: &RunningDaemon, body: &Value) -> Value {
        reqwest::Client::new()
            .post(format!("{}/api/consult", daemon.base_url))
            .bearer_auth(&daemon.token)
            .json(body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
    let mut drivers = Vec::new();
    for _ in 0..2 {
        let s: Value = client
            .post(format!("{}/api/sessions", daemon.base_url))
            .bearer_auth(&daemon.token)
            .json(&json!({"mode":"chat","title":"Driver"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        drivers.push(s["id"].clone());
    }
    let mut body = json!({"driver_id":drivers[0],"agent":"architect","provider_id":"stub",
        "model_id":"stub-model","user_text":"first"});
    let first = ask(&daemon, &body).await;
    assert_eq!(first["decision"]["action"], "fresh");
    assert_eq!(first["actual"]["cache_read_tokens"], 0);
    let original = &first["session"]["id"];
    body["driver_id"] = drivers[1].clone();
    assert_ne!(ask(&daemon, &body).await["session"]["id"], *original);
    body["driver_id"] = drivers[0].clone();
    body["agent"] = json!("reviewer");
    assert_ne!(ask(&daemon, &body).await["session"]["id"], *original);
    daemon.shutdown().await.unwrap();
    let daemon = spawn_test_daemon(dir.path(), Vec::new()).await;
    body["agent"] = json!("architect");
    body["user_text"] = json!("follow up");
    body["preview"] = json!(true);
    assert_eq!(ask(&daemon, &body).await["decision"]["action"], "resume");
    body["preview"] = json!(false);
    for i in 0..4 {
        let result = ask(&daemon, &body).await;
        assert_eq!(result["session"]["id"], *original);
        assert_eq!(
            result["session"]["messages"].as_array().unwrap().len(),
            4 + 2 * i
        );
        assert_eq!(result["actual"]["resumed"], true);
        assert_eq!(result["decision"]["forecast"]["samples"], i);
        if i == 3 {
            assert_eq!(result["decision"]["forecast"]["hit_percent"], 0);
        } else {
            assert!(result["decision"]["forecast"]["hit_percent"].is_null());
        }
    }
    body["session_policy"] = json!("fresh");
    let fresh = ask(&daemon, &body).await;
    assert_ne!(fresh["session"]["id"], *original);
    client
        .delete(format!(
            "{}/api/sessions/{}",
            daemon.base_url,
            fresh["session"]["id"].as_str().unwrap()
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    body["session_policy"] = json!("auto");
    assert_eq!(ask(&daemon, &body).await["decision"]["action"], "fresh");
    daemon.shutdown().await.unwrap();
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
        "/api/model-tiers",
        "/api/workspaces",
        "/api/workflows",
        "/api/runs",
        "/api/gates?status=open",
        "/api/triggers",
        "/api/bootstrap",
        "/api/bootstrap/providers",
        "/api/run-summaries",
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
    assert_eq!(caps_json["capabilities"]["codex_speed_v1"], true);
    assert_eq!(caps_json["capabilities"]["provider_roles_v1"], true);
    assert_eq!(caps_json["capabilities"]["streaming_sse"], true);
    assert_eq!(caps_json["capabilities"]["guarded_failure_isolation_v1"], true);
    // Even a stub claiming a full sandbox cannot issue isolation receipts.
    assert_eq!(caps_json["providers"]["stub"]["supports_guarded_failure_isolation"], false);
    assert_eq!(caps_json["capabilities"]["model_tiers"], true);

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
async fn bootstrap_coalesces_slow_provider_checks_and_reads_fresh_sessions() {
    let dir = TempDir::new("bootstrap-probes");
    let probe = Arc::new(BlockedHealthProbe::default());
    let mut stub = StubBackend::new("stub");
    stub.health_probe = Some(probe.clone());
    let daemon = spawn_test_daemon_with_stub(dir.path(), vec![], stub).await;
    let client = reqwest::Client::new();
    let mut events = client
        .get(format!("{}/api/events", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let read = |path: &str| {
        client
            .get(format!("{}{path}", daemon.base_url))
            .bearer_auth(&daemon.token)
            .timeout(Duration::from_millis(1500))
    };
    let bootstrap = || async {
        read("/api/bootstrap")
            .send()
            .await
            .expect("bootstrap should return while the health check is blocked")
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };

    let compact = || async {
        let response: Value = read("/api/bootstrap?compact=true")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        response["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "stub")
            .unwrap()
            .clone()
    };
    let cold = compact().await;
    assert_eq!(cold["refreshing"], false);
    assert_eq!(cold["health_stale"], true);
    assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
    let (first, second) = tokio::join!(bootstrap(), bootstrap());
    assert_eq!(first["sessions"], json!([]));
    assert_eq!(second["sessions"], json!([]));
    let pending = first["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "stub")
        .unwrap();
    assert_eq!(pending["refreshing"], true);
    assert!(pending["checked_at"].is_null());
    tokio::time::timeout(Duration::from_secs(2), probe.started.notified())
        .await
        .expect("background health check should start");
    let session = daemon
        .state
        .db
        .create_session(None, cockpit_core::Mode::Chat, "new chat", None, None)
        .unwrap();
    assert_eq!(bootstrap().await["sessions"][0]["id"], session.id);
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);

    probe.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut buf = String::new();
        while !buf.contains("event: resync_required") {
            let chunk = events.chunk().await.unwrap().expect("SSE stream ended");
            buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    })
    .await
    .expect("provider refresh should tell connected desktops to resync");
    let ready = bootstrap().await;
    let provider = ready["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "stub")
        .unwrap();
    assert_eq!(provider["health"]["reachable"], true);
    assert_eq!(provider["health"]["authenticated"], true);
    assert_eq!(provider["models"][0]["model_id"], "stub-model");
    assert_eq!(provider["refreshing"], false);
    assert!(provider["checked_at"].is_string());
    daemon
        .state
        .db
        .rename_session(&session.id, "updated")
        .unwrap();
    assert_eq!(bootstrap().await["sessions"][0]["title"], "updated");
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);

    // Explicit requests always check the live adapter and invalidate the display snapshot.
    probe.release.notify_one();
    client
        .post(format!("{}/api/providers/stub/health", daemon.base_url))
        .bearer_auth(&daemon.token)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    probe.release.notify_one();
    let _ = bootstrap().await;
    assert_eq!(probe.calls.load(Ordering::SeqCst), 3);
    // A compact read never starts work. The dedicated endpoint still refreshes
    // a warm provider and returns both observations without marking them stale.
    let warm = compact().await;
    assert_eq!(warm["health"]["reachable"], true);
    assert_eq!(warm["health_stale"], true);
    assert_eq!(probe.calls.load(Ordering::SeqCst), 3);
    probe.release.notify_one();
    let results: Vec<Value> = read("/api/bootstrap/providers")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let fresh = results.iter().find(|p| p["id"] == "stub").unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 4);
    assert_eq!(fresh["health_stale"], false);
    assert_eq!(fresh["models_stale"], false);
    assert_eq!(fresh["refreshing"], false);
    assert_eq!(compact().await["checked_at"], fresh["checked_at"]);
    drop(events);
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
            events: vec![
                "run_started".into(),
                "gate_waiting".into(),
                "run_finished".into(),
            ],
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
        if events.iter().any(|e| e == "run_started")
            && events.iter().any(|e| e == "gate_waiting")
            && events.iter().any(|e| e == "run_finished")
        {
            let messages = received.lock().unwrap();
            let starts: Vec<_> = messages
                .iter()
                .filter(|v| v["event"] == "run_started")
                .collect();
            assert_eq!(starts.len(), 1);
            assert_eq!(starts[0]["run_id"], run_id);
            assert_eq!(starts[0]["triggered"], false);
            assert!(starts[0].get("user_goal").is_none());
            assert!(starts[0].get("trigger_payload_json").is_none());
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

struct SequenceBackend {
    id: String,
    replies: Vec<String>,
    idx: AtomicUsize,
}

impl SequenceBackend {
    fn new(id: &str, replies: Vec<&str>) -> Self {
        Self {
            id: id.into(),
            replies: replies.into_iter().map(String::from).collect(),
            idx: AtomicUsize::new(0),
        }
    }
}

impl Backend for SequenceBackend {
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
            sandbox: cockpit_core::SandboxCapabilities::full(),
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async {
            Ok(BackendHealth {
                reachable: true,
                authenticated: Some(true),
                version: Some("seq-1.0".into()),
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
        let i = self.idx.fetch_add(1, Ordering::SeqCst);
        let text = self
            .replies
            .get(i)
            .cloned()
            .unwrap_or_else(|| "default reply".into());
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(16);
            tokio::spawn(async move {
                let _ = tx.send(TurnEvent::TextDelta { text }).await;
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

fn write_api_script(dir: &Path, name: &str, win_body: &str, unix_body: &str) -> String {
    #[cfg(windows)]
    {
        let _ = unix_body;
        let path = dir.join(format!("{name}.cmd"));
        fs::write(&path, format!("@echo off\r\n{win_body}\r\n")).unwrap();
        format!("\"{}\"", path.display())
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = win_body;
        let path = dir.join(format!("{name}.sh"));
        fs::write(&path, format!("#!/bin/sh\n{unix_body}\n")).unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
        format!("\"{}\"", path.display())
    }
}

#[tokio::test]
async fn slice3_end_to_end_triage_edit_artifacts_triggers_and_unknown_resume() {
    let dir = TempDir::new("slice3");
    let ws_dir = dir.path().join("project");
    let data_dir = dir.path().join("data");
    let home_dir = dir.path().join("home");
    let wf_dir = home_dir.join(".config/cockpit/workflows");
    fs::create_dir_all(&ws_dir).unwrap();
    fs::create_dir_all(&wf_dir).unwrap();

    let trig_payload = ws_dir.join("trig.json");
    fs::write(
        &trig_payload,
        r#"{"fire": true, "dedupe_key": "pr:77", "watermark": {"c": 1}, "user_goal": "Handle PR 77 comments", "payload": {"pr": 77}}"#,
    )
    .unwrap();
    let trig_cmd = write_api_script(
        &ws_dir,
        "trig",
        &format!("type \"{}\"", trig_payload.display()),
        &format!("cat \"{}\"", trig_payload.display()),
    );

    let fetch_cmd = write_api_script(
        &ws_dir,
        "fetch",
        "echo {\"threads\":[{\"id\":\"th-1\",\"text\":\"Add guard\"}]} > \"%COCKPIT_OUT%\\threads.json\"",
        "printf '{\"threads\":[{\"id\":\"th-1\",\"text\":\"Add guard\"}]}\\n' > \"$COCKPIT_OUT/threads.json\"",
    );

    let push_marker = ws_dir.join("pushed.txt");
    let push_cmd = write_api_script(
        &ws_dir,
        "push",
        &format!(
            "copy \"%COCKPIT_RUN_DIR%\\steps\\approve_replies\\latest\\decision.json\" \"{}\" >nul",
            push_marker.display()
        ),
        &format!(
            "cp \"$COCKPIT_RUN_DIR/steps/approve_replies/latest/decision.json\" \"{}\"",
            push_marker.display()
        ),
    );

    let wf_toml = format!(
        r#"
id = "handle-comments"
title = "Handle PR Comments"

[trigger]
kind = "script"
command = {trig_cmd}
every_minutes = 5
workspace_path = {ws}
provider = "stub"
model = "stub-model"
enabled = true

[[steps]]
kind = "script"
id = "fetch"
title = "Fetch Threads"
command = {fetch_cmd}
required_artifacts = ["threads.json"]

[[steps]]
kind = "skill"
id = "validate"
title = "Validate Comments"
sandbox = "read_only"
inputs = ["trigger.json", "fetch/threads.json"]
prompt = "Validate PR comments"
output = {{ file = "verdicts.json", schema = "triage_items" }}

[[steps]]
kind = "gate"
id = "triage"
title = "Triage Comments"
form = "triage_list"
items_from = "validate/verdicts.json"
choices = ["fix", "push_back", "ignore"]
revise_to = "validate"

[[steps]]
kind = "skill"
id = "fix"
title = "Fix Approved Comments"
sandbox = "workspace_write"
inputs = ["triage/decision.json"]
prompt = "Fix approved comments"

[[steps]]
kind = "skill"
id = "draft_replies"
title = "Draft Replies"
sandbox = "read_only"
inputs = ["triage/decision.json"]
prompt = "Draft replies"
output = {{ file = "replies.json", schema = "edit_drafts" }}

[[steps]]
kind = "gate"
id = "approve_replies"
title = "Approve Replies"
form = "edit_text"
items_from = "draft_replies/replies.json"
revise_to = "draft_replies"

[[steps]]
kind = "script"
id = "push_resolve"
title = "Push & Resolve"
command = {push_cmd}
side_effecting = true
"#,
        trig_cmd = serde_json::to_string(&trig_cmd).unwrap(),
        ws = serde_json::to_string(&ws_dir.display().to_string()).unwrap(),
        fetch_cmd = serde_json::to_string(&fetch_cmd).unwrap(),
        push_cmd = serde_json::to_string(&push_cmd).unwrap(),
    );
    fs::write(wf_dir.join("handle-comments.toml"), wf_toml).unwrap();

    let mut cfg = Config::default_providers();
    cfg.providers.insert(
        "stub".into(),
        ProviderConfig {
            enabled: true,
            transport: "codex_cli".into(),
            default_effort: Some("high".into()),
            ..Default::default()
        },
    );

    let seq_backend = SequenceBackend::new(
        "stub",
        vec![
            // validate output (triage_items)
            r#"{"items":[{"id":"th-1","title":"Add null guard","body":"Validator: valid","default":"fix"}]}"#,
            // fix reply
            "Added null guard in handler.",
            // draft_replies output (edit_drafts)
            r#"{"drafts":[{"id":"th-1","title":"Reply to th-1","text":"Done — added the null guard."}]}"#,
        ],
    );
    let mut registry = BackendRegistry::new();
    registry.register(Arc::new(seq_backend));

    let daemon = RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir: data_dir.clone(),
            config_path: home_dir.join(".config/cockpit/config.toml"),
            home_dir: home_dir.clone(),
            workflows_dir: Some(wf_dir),
        },
        cfg,
        registry,
    )
    .await
    .unwrap();
    let client = reqwest::Client::new();

    // 1. List triggers & poke POST /api/triggers/handle-comments/tick.
    let triggers_resp: Value = client
        .get(format!("{}/api/triggers", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(triggers_resp.as_array().unwrap().len(), 1);
    assert_eq!(triggers_resp[0]["trigger_id"], "handle-comments");

    let tick_resp = client
        .post(format!(
            "{}/api/triggers/handle-comments/tick",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(tick_resp.status(), StatusCode::OK);
    let tick_json: Value = tick_resp.json().await.unwrap();
    assert_eq!(tick_json["fired_run_ids"].as_array().unwrap().len(), 1);
    let run_id = tick_json["fired_run_ids"][0].as_str().unwrap().to_string();

    // 2. Wait for triage_list gate and inspect GET /api/gates?status=open envelope.
    let at_triage = wait_for_run_status(
        &client,
        &daemon.base_url,
        &daemon.token,
        &run_id,
        "awaiting_decision",
    )
    .await;
    assert_eq!(at_triage["open_gate"]["form"], "triage_list");
    assert_eq!(
        at_triage["open_gate"]["choices"],
        json!(["fix", "push_back", "ignore"])
    );
    assert_eq!(at_triage["open_gate"]["items"][0]["id"], "th-1");

    let gates: Vec<Value> = client
        .get(format!("{}/api/gates?status=open", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0]["form"], "triage_list");
    let triage_gate_id = gates[0]["gate_id"].as_str().unwrap().to_string();

    // 3. Partial / missing triage answer returns 422.
    let bad_triage = client
        .post(format!(
            "{}/api/runs/{run_id}/gates/{triage_gate_id}",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "gate_revision": 1,
            "action": "approve",
            "items": []
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_triage.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 4. Stale revision returns 409 with authoritative WorkflowRunDetail including `open_gate`.
    let stale_triage = client
        .post(format!(
            "{}/api/runs/{run_id}/gates/{triage_gate_id}",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "gate_revision": 99,
            "action": "approve",
            "items": [{ "id": "th-1", "choice": "fix" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stale_triage.status(), StatusCode::CONFLICT);
    let stale_body: Value = stale_triage.json().await.unwrap();
    assert_eq!(stale_body["run"]["open_gate"]["form"], "triage_list");

    // 5. Valid triage answer advances through fix + draft_replies to edit_text gate.
    let ok_triage = client
        .post(format!(
            "{}/api/runs/{run_id}/gates/{triage_gate_id}",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "gate_revision": 1,
            "action": "approve",
            "items": [{ "id": "th-1", "choice": "fix", "note": "Keep existing check too" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_triage.status(), StatusCode::OK);

    // Wait for `approve_replies` (`edit_text`) gate!
    let at_edit = loop {
        let cur = wait_for_run_status(
            &client,
            &daemon.base_url,
            &daemon.token,
            &run_id,
            "awaiting_decision",
        )
        .await;
        if cur["open_gate"]["form"] == "edit_text" {
            break cur;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    assert_eq!(at_edit["open_gate"]["drafts"][0]["id"], "th-1");
    let edit_gate_id = at_edit["open_gate"]["gate_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 6. Artifact serving: valid artifact returns 200; traversal returns 400.
    let art_ok = client
        .get(format!(
            "{}/api/runs/{run_id}/artifacts/steps/validate/latest/verdicts.json",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(art_ok.status(), StatusCode::OK);
    assert!(art_ok.text().await.unwrap().contains("Add null guard"));

    let art_traversal = client
        .get(format!(
            "{}/api/runs/{run_id}/artifacts/steps%2F..%2F..%2Fdaemon.token",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(art_traversal.status(), StatusCode::BAD_REQUEST);
    let art_err: Value = art_traversal.json().await.unwrap();
    assert_eq!(art_err["error"]["code"], "invalid_artifact_path");

    // 7. Submit edited draft -> push_resolve script copies decision.json to ws_dir/pushed.txt -> completed!
    let ok_edit = client
        .post(format!(
            "{}/api/runs/{run_id}/gates/{edit_gate_id}",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "gate_revision": 1,
            "action": "approve",
            "drafts": [{ "id": "th-1", "text": "Fixed and verified with unit tests." }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_edit.status(), StatusCode::OK);

    let finished = wait_for_run_status(
        &client,
        &daemon.base_url,
        &daemon.token,
        &run_id,
        "completed",
    )
    .await;
    assert_eq!(finished["status"], "completed");
    let pushed = fs::read_to_string(&push_marker).unwrap();
    assert!(pushed.contains("Fixed and verified with unit tests."));

    // 8. Verify POST /api/runs/{id}/resume rejects `unknown` runs with 409 until confirm_unknown=true.
    let ws = daemon
        .state
        .db
        .list_workspaces()
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let sess = daemon
        .state
        .db
        .create_session(
            Some(&ws.id),
            cockpit_core::Mode::Work,
            "Unknown test",
            Some("stub"),
            Some("stub-model"),
        )
        .unwrap();
    let unk_def = cockpit_core::WorkflowDefinition::parse_toml(
        r#"
id = "side-fx-api"
title = "Side Effect API"

[[steps]]
kind = "script"
id = "push"
title = "Push"
command = "exit 0"
side_effecting = true
"#,
    )
    .unwrap();
    let def_json = serde_json::to_string(&unk_def).unwrap();
    let unk_run = daemon
        .state
        .db
        .create_workflow_run(
            &sess.id,
            &ws.id,
            &unk_def.id,
            &unk_def.title,
            &def_json,
            "sha",
            "Unknown recovery test",
        )
        .unwrap();
    let _unk_step = daemon
        .state
        .db
        .create_workflow_step_run_full(
            &unk_run.id,
            &sess.id,
            0,
            "push",
            "Push",
            "script",
            1,
            false,
            None,
            "running",
            Some("exit 0"),
            None,
            None,
            None,
            None,
            None,
            true,
        )
        .unwrap();
    assert_eq!(
        daemon.state.db.recover_interrupted_workflow_runs().unwrap(),
        1
    );

    let resume_no_confirm = client
        .post(format!(
            "{}/api/runs/{}/resume",
            daemon.base_url, unk_run.id
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(resume_no_confirm.status(), StatusCode::CONFLICT);
    let resume_err: Value = resume_no_confirm.json().await.unwrap();
    assert_eq!(
        resume_err["error"]["code"],
        "unknown_step_requires_confirmation"
    );

    let resume_confirmed = client
        .post(format!(
            "{}/api/runs/{}/resume",
            daemon.base_url, unk_run.id
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({ "confirm_unknown": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(resume_confirmed.status(), StatusCode::OK);
    let unk_done = wait_for_run_status(
        &client,
        &daemon.base_url,
        &daemon.token,
        &unk_run.id,
        "completed",
    )
    .await;
    assert_eq!(unk_done["status"], "completed");

    daemon.shutdown().await.unwrap();
}

struct RecordingStubBackend {
    id: String,
    seen: Arc<Mutex<Vec<TurnRequest>>>,
    next_draft: Mutex<Option<&'static str>>,
}

impl RecordingStubBackend {
    fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            next_draft: Mutex::new(None),
            seen: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl Backend for RecordingStubBackend {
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
            usage_granularity: UsageGranularity::None,
            sandbox: cockpit_core::SandboxCapabilities::full(),
        }
    }
    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async {
            Ok(BackendHealth {
                reachable: true,
                authenticated: Some(true),
                version: Some("rec-1".into()),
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
                display_name: "Stub".into(),
                context_window: None,
                supports_reasoning: None,
            }])
        })
    }
    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        let text = if req
            .context_delta
            .as_deref()
            .is_some_and(|delta| delta.contains("schema=\"edit_drafts\""))
        {
            self.next_draft
                .lock()
                .unwrap()
                .take()
                .unwrap_or(r#"{"drafts":[{"id":"plan","text":"Original instruction"}]}"#)
        } else {
            "recorded"
        };
        self.seen.lock().unwrap().push(req);
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx.send(TurnEvent::TextDelta { text: text.into() }).await;
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    }
    fn close_session<'a>(&'a self, _sid: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn init_git_repo_for_api(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let run = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init"]);
    run(&["config", "user.email", "test@cockpit.dev"]);
    run(&["config", "user.name", "Cockpit Test"]);
    fs::write(dir.join("README.md"), "api test\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "init"]);
}

#[tokio::test]
async fn slice4_session_and_run_worktrees_workspace_env_and_prune() {
    let tmp = TempDir::new("slice4-e2e");
    let data_dir = tmp.path().join("data");
    let home_dir = tmp.path().join("home");
    let workflows_dir = tmp.path().join("workflows");
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&home_dir).unwrap();
    fs::create_dir_all(&workflows_dir).unwrap();
    init_git_repo_for_api(&repo_dir);

    fs::write(
        workflows_dir.join("wt-gate.toml"),
        r#"
id = "wt-gate"
title = "Worktree Gate Test"

[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
prompt = "Write plan"
sandbox = "read_only"

[[steps]]
kind = "gate"
id = "confirm"
title = "Confirm"
form = "approve"
"#,
    )
    .unwrap();

    let mut cfg = Config::default_providers();
    cfg.providers.insert(
        "stub".into(),
        ProviderConfig {
            enabled: true,
            transport: "codex_cli".into(),
            default_effort: Some("high".into()),
            ..Default::default()
        },
    );
    let rec_backend = Arc::new(RecordingStubBackend::new("stub"));
    let mut reg = BackendRegistry::new();
    reg.register(rec_backend.clone());

    let daemon = RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir: data_dir.clone(),
            config_path: tmp.path().join("config.toml"),
            home_dir,
            workflows_dir: Some(workflows_dir),
        },
        cfg,
        reg,
    )
    .await
    .unwrap();

    let client = reqwest::Client::new();

    // 1. Register workspace + PATCH workspace env (accepts CARGO_TARGET_DIR, rejects COCKPIT_*).
    let ws: Value = client
        .post(format!("{}/api/workspaces", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "name": "repo",
            "root_path": repo_dir.display().to_string(),
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_string();

    let bad_env = client
        .patch(format!("{}/api/workspaces/{ws_id}", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({ "env": { "COCKPIT_RUN_ID": "nope" } }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_env.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let patched_ws: Value = client
        .patch(format!("{}/api/workspaces/{ws_id}", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "env": { "CARGO_TARGET_DIR": "${COCKPIT_DATA_DIR}/shared-target" }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        patched_ws["env"]["CARGO_TARGET_DIR"],
        "${COCKPIT_DATA_DIR}/shared-target"
    );

    // 2. Session worktree: rejected in Chat mode (422), created in Work mode (201).
    let chat_wt = client
        .post(format!("{}/api/sessions", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "workspace_id": ws_id,
            "mode": "chat",
            "title": "Nope",
            "worktree": { "enabled": true }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat_wt.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let sess_res = client
        .post(format!("{}/api/sessions", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "workspace_id": ws_id,
            "mode": "work",
            "title": "Worktree Session",
            "worktree": { "enabled": true }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sess_res.status(), StatusCode::CREATED);
    let sess: Value = sess_res.json().await.unwrap();
    let sess_id = sess["id"].as_str().unwrap().to_string();
    let sess_wt_path = PathBuf::from(sess["worktree_path"].as_str().unwrap());
    assert!(sess_wt_path.join("README.md").is_file());
    assert_eq!(sess["worktree_status"], "active");

    // 3. Interactive Work turn inside session worktree forwards worktree root + expanded workspace env!
    let turn_res = client
        .post(format!("{}/api/sessions/{sess_id}/turns", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "stub",
            "model_id": "stub-model",
            "mode": "work",
            "user_text": "hello worktree"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(turn_res.status(), StatusCode::OK);
    // Wait briefly for TurnExecutor spawn to invoke RecordingStubBackend::send_turn.
    for _ in 0..40 {
        if !rec_backend.seen.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    {
        let seen = rec_backend.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].workspace_root.as_deref(),
            Some(sess_wt_path.as_path())
        );
        assert_eq!(
            seen[0].env.get("CARGO_TARGET_DIR").map(PathBuf::from),
            Some(data_dir.join("shared-target"))
        );
        assert_eq!(
            seen[0].env.get("COCKPIT_WORKTREE_PATH").map(String::as_str),
            Some(sess_wt_path.display().to_string().as_str())
        );
    }

    // 4. Dirty session worktree blocks DELETE /api/sessions/{id} with 409 unless force=true.
    fs::write(sess_wt_path.join("wip.txt"), "uncommitted\n").unwrap();
    let del_dirty = client
        .delete(format!("{}/api/sessions/{sess_id}", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_dirty.status(), StatusCode::CONFLICT);
    assert!(sess_wt_path.join("wip.txt").is_file());

    // 5. Workflow run with TTL=0 worktree: 409 cleanup while at gate, then pruned after approval!
    let run_res = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "workspace_id": ws_id,
            "workflow_id": "wt-gate",
            "provider_id": "stub",
            "model_id": "stub-model",
            "user_goal": "Test worktree run",
            "worktree": { "enabled": true, "cleanup": "ttl", "ttl_hours": 0 }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(run_res.status(), StatusCode::CREATED);
    let run_body: Value = run_res.json().await.unwrap();
    let run_id = run_body["id"].as_str().unwrap().to_string();
    let run_wt_path = PathBuf::from(run_body["worktree_path"].as_str().unwrap());
    assert!(run_wt_path.join("README.md").is_file());

    let parked = wait_for_run_status(
        &client,
        &daemon.base_url,
        &daemon.token,
        &run_id,
        "awaiting_decision",
    )
    .await;
    let gate_id = parked["open_gate"]["gate_id"].as_str().unwrap().to_string();
    let gate_rev = parked["open_gate"]["gate_revision"].as_i64().unwrap();

    // GET /api/worktrees lists both the live session worktree and the active run worktree.
    let wt_list: Value = client
        .get(format!("{}/api/worktrees", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wt_list["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(wt_list["runs"].as_array().unwrap().len(), 1);

    // Cleanup rejected while run is parked at gate (409).
    let early_clean = client
        .post(format!(
            "{}/api/runs/{run_id}/worktree/cleanup",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({ "force": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(early_clean.status(), StatusCode::CONFLICT);

    // Approve gate -> run completes -> POST /api/worktrees/prune reaps expired run worktree
    // while leaving live session worktree untouched!
    let approve = client
        .post(format!(
            "{}/api/runs/{run_id}/gates/{gate_id}",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({ "gate_revision": gate_rev, "action": "approve" }))
        .send()
        .await
        .unwrap();
    assert_eq!(approve.status(), StatusCode::OK);

    let prune: Value = client
        .post(format!("{}/api/worktrees/prune", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prune["cleaned_run_ids"], json!([run_id]));
    assert!(!run_wt_path.exists());
    assert!(sess_wt_path.join("wip.txt").is_file());

    // Finally force-delete the dirty session -> removes worktree cleanly (204).
    let del_force = client
        .delete(format!(
            "{}/api/sessions/{sess_id}?force=true",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_force.status(), StatusCode::NO_CONTENT);
    assert!(!sess_wt_path.exists());

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn workspace_local_workflows_api_list_filter_and_run() {
    let tmp = TempDir::new("ws-workflows-api");
    let data_dir = tmp.path().join("data");
    let home_dir = tmp.path().join("home");
    let workflows_dir = tmp.path().join("workflows");
    let repo_dir = tmp.path().join("repo");
    let repo_wf_dir = repo_dir.join(".cockpit").join("workflows");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&home_dir).unwrap();
    fs::create_dir_all(&workflows_dir).unwrap();
    fs::create_dir_all(&repo_wf_dir).unwrap();

    fs::write(
        workflows_dir.join("global-wf.toml"),
        r#"
id = "global-wf"
title = "Global Workflow"

[[steps]]
kind = "skill"
id = "step1"
title = "Step 1"
prompt = "Do global work"
sandbox = "read_only"
"#,
    )
    .unwrap();

    fs::write(
        repo_wf_dir.join("repo-experiment.toml"),
        r#"
id = "repo-experiment"
title = "Repo Experiment"

[[steps]]
kind = "skill"
id = "analyze"
title = "Analyze"
prompt = "Run workspace analysis"
sandbox = "read_only"
"#,
    )
    .unwrap();

    let mut cfg = Config::default_providers();
    cfg.providers.insert(
        "stub".into(),
        ProviderConfig {
            enabled: true,
            transport: "codex_cli".into(),
            default_effort: Some("high".into()),
            ..Default::default()
        },
    );
    let rec_backend = Arc::new(RecordingStubBackend::new("stub"));
    let mut reg = BackendRegistry::new();
    reg.register(rec_backend);

    let daemon = RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir,
            config_path: tmp.path().join("config.toml"),
            home_dir,
            workflows_dir: Some(workflows_dir),
        },
        cfg,
        reg,
    )
    .await
    .unwrap();

    let client = reqwest::Client::new();

    // 1. Capabilities advertises workspace_workflows.
    let caps: Value = client
        .get(format!("{}/api/capabilities", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(caps["capabilities"]["workspace_workflows"], json!(true));

    // 2. Register workspace.
    let ws: Value = client
        .post(format!("{}/api/workspaces", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "name": "repo",
            "root_path": repo_dir.display().to_string(),
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_string();

    // 3. GET /api/workflows (no query) returns only global workflows.
    let global_wfs: Vec<Value> = client
        .get(format!("{}/api/workflows", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(global_wfs.len(), 1);
    assert_eq!(global_wfs[0]["id"], "global-wf");
    assert_eq!(global_wfs[0]["scope"], "global");

    // 4. GET /api/workflows?workspace_id=<ws_id> returns global + workspace-local workflows.
    let ws_wfs: Vec<Value> = client
        .get(format!(
            "{}/api/workflows?workspace_id={ws_id}",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ws_wfs.len(), 2);
    let repo_wf = ws_wfs
        .iter()
        .find(|w| w["id"] == "repo-experiment")
        .expect("workspace-local workflow discovered");
    assert_eq!(repo_wf["scope"], "workspace");
    assert_eq!(repo_wf["workspace_id"], ws_id);

    // 5. Unknown workspace_id returns 404.
    let missing_ws = client
        .get(format!(
            "{}/api/workflows?workspace_id=ws_does_not_exist",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(missing_ws.status(), StatusCode::NOT_FOUND);

    // 6. POST /api/runs resolves workspace-local workflow without symlinking into global dir.
    let start_res = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "workspace_id": ws_id,
            "workflow_id": "repo-experiment",
            "provider_id": "stub",
            "model_id": "stub-model",
            "user_goal": "Run local repo experiment"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(start_res.status(), StatusCode::CREATED);
    let started: Value = start_res.json().await.unwrap();
    assert_eq!(started["workflow_id"], "repo-experiment");
    assert_eq!(started["workflow_title"], "Repo Experiment");

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn start_run_accepts_payload_writes_trigger_json_and_exposes_run_meta() {
    let tmp = TempDir::new("payload-meta");
    let data_dir = tmp.path().join("data");
    let home_dir = tmp.path().join("home");
    let workflows_dir = home_dir.join(".config/cockpit/workflows");
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workflows_dir).unwrap();
    fs::create_dir_all(&repo_dir).unwrap();

    let capture_cmd = if cfg!(windows) {
        r#"copy /Y "%COCKPIT_TRIGGER_JSON%" "%COCKPIT_OUT%\trigger.json" >nul && copy /Y "%COCKPIT_RUN_META%" "%COCKPIT_OUT%\run.json" >nul"#
    } else {
        r#"cp "$COCKPIT_TRIGGER_JSON" "$COCKPIT_OUT/trigger.json" && cp "$COCKPIT_RUN_META" "$COCKPIT_OUT/run.json""#
    };

    fs::write(
        workflows_dir.join("payload-capture.toml"),
        format!(
            r#"
id = "payload-capture"
title = "Payload Capture"

[[steps]]
kind = "script"
id = "capture"
title = "Capture trigger & run metadata"
command = '''{capture_cmd}'''
required_artifacts = ["trigger.json", "run.json"]
"#
        ),
    )
    .unwrap();

    let mut cfg = Config::default_providers();
    cfg.providers.insert(
        "stub".into(),
        ProviderConfig {
            enabled: true,
            transport: "codex_cli".into(),
            default_effort: Some("high".into()),
            ..Default::default()
        },
    );
    let mut reg = BackendRegistry::new();
    reg.register(Arc::new(RecordingStubBackend::new("stub")));

    let daemon = RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir,
            config_path: tmp.path().join("config.toml"),
            home_dir,
            workflows_dir: Some(workflows_dir),
        },
        cfg,
        reg,
    )
    .await
    .unwrap();

    let client = reqwest::Client::new();
    let ws: Value = client
        .post(format!("{}/api/workspaces", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "name": "repo",
            "root_path": repo_dir.display().to_string(),
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_string();

    let start_body = json!({
        "workspace_id": ws_id,
        "workflow_id": "payload-capture",
        "provider_id": "stub",
        "model_id": "stub-model",
        "user_goal": "Check PR 4501",
        "idempotency_key": "payload-idem-1",
        "codex_fast_until": "2099-08-30T18:00:00-04:00",
        "codex_standard_speed": true,
        "payload": { "pr_id": 4501, "source": "api" }
    });

    let mut invalid = start_body.clone();
    invalid["codex_fast_until"] = json!("tonight");
    let rejected = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&invalid)
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let created = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&start_body)
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_json: Value = created.json().await.unwrap();
    let run_id = created_json["id"].as_str().unwrap().to_string();

    // Same idempotency_key + same payload replays cleanly with 200 OK.
    let replayed = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&start_body)
        .send()
        .await
        .unwrap();
    assert_eq!(replayed.status(), StatusCode::OK);
    let replayed_json: Value = replayed.json().await.unwrap();
    assert_eq!(replayed_json["id"].as_str(), Some(run_id.as_str()));

    // Same idempotency_key + different payload returns 409 Conflict.
    let mut changed = start_body.clone();
    changed["payload"] = json!({ "pr_id": 9999 });
    let conflict = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&changed)
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);

    let done = wait_for_run_status(
        &client,
        &daemon.base_url,
        &daemon.token,
        &run_id,
        "completed",
    )
    .await;
    assert_eq!(done["status"].as_str(), Some("completed"));

    let trig_art: Value = client
        .get(format!(
            "{}/api/runs/{run_id}/artifacts/steps/capture/latest/trigger.json",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trig_art["pr_id"], json!(4501));
    assert_eq!(trig_art["source"], json!("api"));

    let meta_art: Value = client
        .get(format!(
            "{}/api/runs/{run_id}/artifacts/steps/capture/latest/run.json",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(meta_art["run_id"], json!(run_id));
    assert_eq!(meta_art["user_goal"], json!("Check PR 4501"));
    assert_eq!(meta_art["orchestration"]["codex_standard_speed"], true);
    assert_eq!(
        meta_art["orchestration"]["codex_fast_until"],
        json!("2099-08-30T22:00:00Z")
    );

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn workflow_and_trigger_editor_crud_and_validate_api() {
    let tmp = TempDir::new("wf-editor-crud");
    let data_dir = tmp.path().join("data");
    let home_dir = tmp.path().join("home");
    let workflows_dir = tmp.path().join("workflows");
    let ws_dir = tmp.path().join("workspace-repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&home_dir).unwrap();
    fs::create_dir_all(&workflows_dir).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    let cfg = Config::default_providers();
    let reg = BackendRegistry::new();
    let daemon = RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir,
            config_path: tmp.path().join("config.toml"),
            home_dir,
            workflows_dir: Some(workflows_dir.clone()),
        },
        cfg,
        reg,
    )
    .await
    .unwrap();

    let client = reqwest::Client::new();

    // Register workspace for workspace-scoped workflow CRUD.
    let ws: Value = client
        .post(format!("{}/api/workspaces", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({ "name": "editor-ws", "root_path": ws_dir.display().to_string() }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_string();

    let wf_def = json!({
        "id": "demo-plan",
        "title": "Demo Plan & Build",
        "description": "Plan then approve then implement.",
        "steps": [
            {
                "kind": "skill",
                "id": "plan",
                "title": "Draft Plan",
                "prompt": "Outline the changes.",
                "sandbox": "read_only",
                "captures_plan": true
            },
            {
                "kind": "gate",
                "id": "approve_plan",
                "title": "Approve Plan",
                "form": "approve",
                "revise_to": "plan"
            },
            {
                "kind": "skill",
                "id": "implement",
                "title": "Implement",
                "prompt": "Apply approved plan.",
                "sandbox": "workspace_write",
                "verify": "auto"
            }
        ]
    });

    // 1. Validate workflow definition and receive pretty TOML.
    let val_res: Value = client
        .post(format!("{}/api/workflows/validate", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({ "definition": wf_def }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(val_res["valid"], json!(true));
    let formatted_toml = val_res["formatted_toml"].as_str().unwrap();
    assert!(formatted_toml.contains("verify = \"auto\""));

    // 2. Save global workflow via PUT /api/workflows/{id}.
    let put_res = client
        .put(format!("{}/api/workflows/demo-plan", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({ "scope": "global", "create_only": true, "definition": wf_def }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_res.status(), StatusCode::OK);
    let saved: Value = put_res.json().await.unwrap();
    assert_eq!(saved["id"], json!("demo-plan"));
    assert_eq!(saved["scope"], json!("global"));
    assert!(workflows_dir.join("demo-plan.toml").is_file());

    // An ID entered after creating a draft must not overwrite another workflow.
    let mut replacement = wf_def.clone();
    replacement["title"] = json!("Accidental replacement");
    let duplicate = client
        .put(format!("{}/api/workflows/demo-plan", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({"scope": "global", "create_only": true, "definition": replacement}))
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);
    assert_eq!(
        fs::read_to_string(workflows_dir.join("demo-plan.toml")).unwrap(),
        saved["raw_toml"].as_str().unwrap()
    );
    let source = format!(
        "# Keep this comment\n{}",
        saved["raw_toml"].as_str().unwrap()
    );
    let edit = client
        .put(format!("{}/api/workflows/demo-plan", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({"scope": "global", "raw_toml": source}))
        .send()
        .await
        .unwrap();
    assert_eq!(edit.status(), StatusCode::OK);

    // 3. GET /api/workflows/{id} preserves unexpanded verify shorthand.
    let fetched: Value = client
        .get(format!("{}/api/workflows/demo-plan", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fetched["raw_toml"], json!(source));
    assert_eq!(fetched["definition"]["steps"].as_array().unwrap().len(), 3);
    assert_eq!(fetched["definition"]["steps"][2]["verify"], json!("auto"));

    // 4. Invalid raw TOML save returns 422 with structured issues.
    let bad_put = client
        .put(format!("{}/api/workflows/demo-plan", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({ "scope": "global", "raw_toml": "id = \"demo-plan\"\ntitle = \"Broken\"\nsteps = []\n" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_put.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // A syntactically valid but unsupported condition cannot be erased or executed.
    let unknown = format!("{source}\nwhen = false\n");
    let validation: Value = client
        .post(format!("{}/api/workflows/validate", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({ "raw_toml": unknown }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(validation["valid"], false);
    assert!(validation["issues"][0]["message"]
        .as_str()
        .unwrap()
        .contains("when"));
    assert!(validation.get("formatted_toml").is_none());
    let refused = client
        .put(format!("{}/api/workflows/demo-plan", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({ "scope": "global", "raw_toml": unknown }))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        fs::read_to_string(workflows_dir.join("demo-plan.toml")).unwrap(),
        source
    );

    // 5. Save & delete workspace-scoped workflow.
    let ws_put = client
        .put(format!("{}/api/workflows/local-wf", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "scope": "workspace",
            "workspace_id": ws_id,
            "definition": {
                "id": "local-wf",
                "title": "Workspace Local",
                "steps": [{
                    "kind": "script",
                    "id": "run",
                    "title": "Echo",
                    "command": "echo ok"
                }]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ws_put.status(), StatusCode::OK);
    assert!(ws_dir.join(".cockpit/workflows/local-wf.toml").is_file());

    // A same-ID local/global substitution must be rejected before a run is created.
    for (id, scope) in [("local-wf", "global"), ("demo-plan", "workspace")] {
        let start = client
            .post(format!("{}/api/runs", daemon.base_url))
            .bearer_auth(&daemon.token)
            .json(&json!({
                "workspace_id": ws_id, "workflow_id": id, "expected_scope": scope,
                "provider_id": "codex", "model_id": "gpt-5", "user_goal": "Wrong target"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(start.status(), StatusCode::CONFLICT);
    }

    // No backend is registered and this workflow has no skill steps.
    let script = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "workspace_id": ws_id, "workflow_id": "local-wf", "user_goal": "Run script"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(script.status(), StatusCode::CREATED);
    let run: Value = script.json().await.unwrap();
    wait_for_run_status(
        &client,
        &daemon.base_url,
        &daemon.token,
        run["id"].as_str().unwrap(),
        "completed",
    )
    .await;

    let ws_del = client
        .delete(format!(
            "{}/api/workflows/local-wf?scope=workspace&workspace_id={ws_id}",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(ws_del.status(), StatusCode::NO_CONTENT);
    assert!(!ws_dir.join(".cockpit/workflows/local-wf.toml").exists());

    // 6. Standalone trigger CRUD: PUT -> GET -> DELETE.
    let trig_put = client
        .put(format!("{}/api/triggers/watch-pr", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "title": "Watch PRs",
            "create_only": true,
            "workflow_id": "demo-plan",
            "trigger": {
                "kind": "script",
                "command": "echo '{\"fire\":false}'",
                "every_minutes": 10,
                "timeout_secs": 30,
                "workspace_path": ws_dir.display().to_string(),
                "provider": "codex",
                "model": "gpt-5",
                "allowed_workflows": ["demo-plan"],
                "max_concurrent_runs": 1,
                "window_hours": 24,
                "enabled": false
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(trig_put.status(), StatusCode::OK);
    assert!(workflows_dir.join("triggers/watch-pr.toml").is_file());

    let existing: Value = trig_put.json().await.unwrap();
    let duplicate = client
        .put(format!("{}/api/triggers/watch-pr", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "title": "Replacement", "workflow_id": "demo-plan",
            "trigger": existing["trigger"], "create_only": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);

    let trig_get: Value = client
        .get(format!("{}/api/triggers/watch-pr", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trig_get["title"], json!("Watch PRs"));
    assert_eq!(trig_get["trigger_id"], json!("watch-pr"));
    assert_eq!(trig_get["is_inline"], json!(false));

    let paused: Value = client
        .post(format!("{}/api/triggers/watch-pr/tick", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(paused["fired_run_ids"], json!([]));
    assert_eq!(paused["skipped_reasons"], json!(["disabled"]));
    assert!(paused["error"].is_null());

    let trig_del = client
        .delete(format!("{}/api/triggers/watch-pr", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(trig_del.status(), StatusCode::NO_CONTENT);
    assert!(!workflows_dir.join("triggers/watch-pr.toml").exists());

    // 7. Delete global workflow.
    let del_res = client
        .delete(format!(
            "{}/api/workflows/demo-plan?scope=global",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_res.status(), StatusCode::NO_CONTENT);
    assert!(!workflows_dir.join("demo-plan.toml").exists());

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn work_swarm_routes_writes_to_sibling_checkouts_only() {
    let tmp = TempDir::new("swarm-routing");
    let repo = tmp.path().join("repo");
    init_git_repo_for_api(&repo);
    let daemon = spawn_test_daemon(tmp.path(), Vec::new()).await;
    let db = &daemon.state.db;
    let ws = db
        .upsert_workspace("test", repo.to_str().unwrap(), None, None)
        .unwrap();
    let client = reqwest::Client::new();
    for (command, count) in [
        ("/swarm --read-only test checkout routing", 0),
        ("/swarm test checkout routing", 2),
    ] {
        let id = db
            .create_session(
                Some(&ws.id),
                cockpit_core::Mode::Work,
                "driver",
                Some("stub"),
                Some("stub-model"),
            )
            .unwrap()
            .id;
        client.post(format!("{}/api/sessions/{id}/turns",daemon.base_url))
            .bearer_auth(&daemon.token).json(&json!({"provider_id":"stub","model_id":"stub-model","mode":"work","user_text":command}))
            .send().await.unwrap().error_for_status().unwrap();
        tokio::time::timeout(Duration::from_secs(30), async {
            while db.board(&id).unwrap().status == "streaming" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let session = db.get_session(&id).unwrap().unwrap();
        let reply = session.messages.last().unwrap();
        assert_eq!(reply.content_md, "Synthesis", "{reply:?}");
        assert_eq!(
            fs::read_to_string(repo.join("README.md")).unwrap().trim(),
            "api test"
        );
        let output = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["worktree", "list", "--porcelain"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let list = String::from_utf8(output.stdout).unwrap();
        let paths: Vec<_> = list
            .lines()
            .filter_map(|l| l.strip_prefix("worktree "))
            .skip(1)
            .collect();
        let progress = db.progress(&id).unwrap();
        assert_eq!(progress["changes"].as_array().unwrap().len(), count);
        assert_eq!(progress["tasks"].as_array().unwrap().len(), 3);
        if count > 0 {
            let url = format!("{}/api/sessions/{id}/collaboration", daemon.base_url);
            let call = &progress["changes"][0]["id"];
            let preview: serde_json::Value = client
                .post(&url)
                .bearer_auth(&daemon.token)
                .json(&json!({"action":"review","call":call}))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            assert!(preview["patch"]
                .as_str()
                .unwrap()
                .contains("+worker change"));
            let stale = client
                .post(&url)
                .bearer_auth(&daemon.token)
                .json(&json!({"action":"review","call":call,"approval":"stale"}))
                .send()
                .await
                .unwrap();
            assert!(!stale.status().is_success());
            assert_eq!(
                fs::read_to_string(repo.join("README.md")).unwrap().trim(),
                "api test"
            );
        }
        assert_eq!(paths.len(), count);
        for dir in paths {
            assert_eq!(
                fs::read_to_string(Path::new(dir).join("README.md")).unwrap(),
                "worker change"
            );
        }
    }
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn disconnect_does_not_cancel_or_replay_a_remote_turn() {
    let tmp = TempDir::new("remote-reconnect");
    let daemon = spawn_test_daemon(tmp.path(), Vec::new()).await;
    let id = daemon
        .state
        .db
        .create_session(
            None,
            cockpit_core::Mode::Chat,
            "remote",
            Some("stub"),
            Some("stub-model"),
        )
        .unwrap()
        .id;
    {
        let laptop = reqwest::Client::new();
        let mut stream = laptop
            .get(format!("{}/api/events", daemon.base_url))
            .bearer_auth(&daemon.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        laptop
            .post(format!("{}/api/sessions/{id}/turns", daemon.base_url))
            .bearer_auth(&daemon.token)
            .json(&json!({
                "provider_id":"stub","model_id":"stub-model","mode":"chat",
                "user_text":"disconnect during turn"
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let chunk = tokio::time::timeout(Duration::from_secs(5), stream.chunk())
            .await
            .unwrap()
            .unwrap();
        assert!(chunk.is_some());
        assert_eq!(
            daemon.state.db.get_session(&id).unwrap().unwrap().status,
            "streaming"
        );
        // Both the event stream and the original client drop here.
    }
    tokio::time::timeout(Duration::from_secs(8), async {
        while daemon.state.db.get_session(&id).unwrap().unwrap().status == "streaming" {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let second = reqwest::Client::new();
    let endpoint = format!("{}/api/bootstrap", daemon.base_url);
    assert_eq!(
        second.get(&endpoint).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    for _ in 0..2 {
        let state: Value = second
            .get(&endpoint)
            .bearer_auth(&daemon.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let session = state["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .unwrap();
        assert_eq!(session["status"], "idle");
        assert_eq!(session["messages"].as_array().unwrap().len(), 2);
        assert!(session["messages"][1]["content_md"]
            .as_str()
            .unwrap()
            .contains("Detailed markdown"));
    }
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn background_swarm_and_restart_controls() {
    let tmp = TempDir::new("background");
    let daemon = spawn_test_daemon(tmp.path(), Vec::new()).await;
    let db = &daemon.state.db;
    let parent = db
        .create_session(
            None,
            cockpit_core::Mode::Chat,
            "driver",
            Some("stub"),
            Some("stub-model"),
        )
        .unwrap()
        .id;
    let client = reqwest::Client::new();
    let url = format!("{}/api/sessions/{parent}/collaboration", daemon.base_url);
    let response=client.post(&url).bearer_auth(&daemon.token).json(&json!({"action":"background","workers":2,"tokens":1000,"turn":{"provider_id":"stub","model_id":"stub-model","mode":"chat","user_text":"/swarm test background"}})).send().await.unwrap().error_for_status().unwrap();
    let data: serde_json::Value = response.json().await.unwrap();
    let child = data["id"].as_str().unwrap();
    assert_eq!(db.get_session(&parent).unwrap().unwrap().status, "idle");
    assert_eq!(db.progress(&parent).unwrap()["branches"][0]["id"], child);
    assert_eq!(db.limits(child).unwrap(), (2, 1000));
    assert!(db
        .begin_assignment(child, "manual", "one", "{}", false)
        .unwrap());
    assert!(!db
        .begin_assignment(child, "manual", "one", "{}", true)
        .unwrap());
    db.end_assignment(child, "manual", "one", "done", 1000)
        .unwrap();
    assert!(!db
        .begin_assignment(child, "manual", "two", "{}", false)
        .unwrap());
    assert_eq!(db.assignment(child, "manual", "two").unwrap().0, "budget");
    assert!(db
        .begin_assignment(&parent, "other", "one", "{}", false)
        .unwrap());
    db.end_assignment(&parent, "other", "one", "stopping", 0)
        .unwrap();
    db.end_assignment(&parent, "other", "one", "interrupted", 0)
        .unwrap();
    assert_eq!(db.assignment(&parent, "other", "one").unwrap().0, "stopped");
    assert!(db
        .begin_assignment(&parent, "other", "one", "{}", true)
        .unwrap());
    tokio::time::timeout(Duration::from_secs(30), async {
        while db.board(child).unwrap().status == "streaming" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    db.recover_assignments().unwrap();
    assert_eq!(
        db.assignment(&parent, "other", "one").unwrap().0,
        "interrupted"
    );
    assert!(!db
        .begin_assignment(&parent, "other", "one", "{}", false)
        .unwrap());
    assert!(db
        .get_session(&parent)
        .unwrap()
        .unwrap()
        .messages
        .is_empty());
    assert_eq!(
        db.get_session(child)
            .unwrap()
            .unwrap()
            .messages
            .last()
            .unwrap()
            .content_md,
        "Synthesis"
    );
    let progress = db.progress(child).unwrap();
    let run = progress["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "a")
        .unwrap()["run"]
        .as_str()
        .unwrap();
    let post = |body: serde_json::Value| {
        client
            .post(format!(
                "{}/api/sessions/{child}/collaboration",
                daemon.base_url
            ))
            .bearer_auth(&daemon.token)
            .json(&body)
            .send()
    };
    post(json!({"action":"wake","run":run,"name":"a","instruction":"hold until cancelled"}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !db
            .board(child)
            .unwrap()
            .cards
            .iter()
            .any(|c| c.status == "running" && c.agent.as_deref() == Some("@a"))
        {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    post(json!({"action":"stop","run":run,"name":"a"}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while db.assignment(child, run, "a").unwrap().0 != "stopped" {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(db.assignment(child, run, "b").unwrap().0, "done");
    let role = json!({"name":"Reviewer","provider":"stub","model":"stub-model","instructions":"Check facts"});
    let board_url = format!("{}/api/sessions/{child}/board", daemon.base_url);
    client
        .post(&board_url)
        .bearer_auth(&daemon.token)
        .json(&json!({"action":"role","role":role}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    post(json!({"action":"preset","name":"Facts","save":true}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    db.team_preset(&parent, "Facts", false).unwrap();
    assert_eq!(json!(db.roles(&parent).unwrap()[0]), role);
    let copy = db.branch(child, 16, 0).unwrap();
    let branched = db.get_session(&copy).unwrap().unwrap();
    assert!(!branched.messages.is_empty());
    assert!(branched.bindings.is_empty());
    assert_ne!(
        branched.messages[0].id,
        db.get_session(child).unwrap().unwrap().messages[0].id
    );
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn long_cross_provider_preview_keeps_recent_complete_turns() {
    let tmp = TempDir::new("long-handoff");
    let daemon = spawn_test_daemon(tmp.path(), Vec::new()).await;
    let db = &daemon.state.db;
    let id = db
        .create_session(
            None,
            cockpit_core::Mode::Chat,
            "driver",
            Some("stub"),
            Some("stub-model"),
        )
        .unwrap()
        .id;
    db.append_message(&id, "user", None, None, &"x".repeat(500000), "[]")
        .unwrap();
    db.append_message(
        &id,
        "assistant",
        Some("stub"),
        Some("stub-model"),
        "recent answer",
        "[]",
    )
    .unwrap();
    db.append_message(&id, "user", None, None, "follow up", "[]")
        .unwrap();
    let response:serde_json::Value=reqwest::Client::new().post(format!("{}/api/sessions/{id}/context",daemon.base_url))
        .bearer_auth(&daemon.token).json(&json!({"provider_id":"other-provider","model_id":"chosen-model","mode":"chat","user_text":"continue"}))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(response["history_truncated"], true);
    assert_eq!(response["history"].as_array().unwrap().len(), 2);
    assert_eq!(response["history"][0]["content"], "recent answer");
    assert_eq!(response["history"][1]["content"], "follow up");
    daemon.shutdown().await.unwrap();
}

#[path = "api/approval.rs"]
mod approval;
#[path = "api/grok.rs"]
mod grok;
#[path = "api/local_runs.rs"]
mod local_runs;
#[path = "api/manual.rs"]
mod manual;
#[path = "api/model_policy.rs"]
mod model_policy;

#[path = "api/model_tiers.rs"]
mod model_tiers;
#[path = "api/orchestration.rs"]
mod orchestration;
#[path = "api/run_summaries.rs"]
mod run_summaries;

#[tokio::test]
async fn code_index_warms_reports_and_recovers_without_storing_source() {
    let dir = TempDir::new("index");
    let root = dir.path().join("repo");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("lib.rs"),
        "fn fetch_order() {}\n// unusual-private-comment",
    )
    .unwrap();
    let client = reqwest::Client::new();
    for round in 0..2 {
        let daemon = spawn_test_daemon(dir.path(), vec![]).await;
        let ws: Value = client
            .post(format!("{}/api/workspaces", daemon.base_url))
            .bearer_auth(&daemon.token)
            .json(&json!({"name":"orders","root_path":root}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let id = ws["id"].as_str().unwrap();
        let url = format!("{}/api/workspaces/{id}/snapshot", daemon.base_url);
        assert_eq!(
            client.get(&url).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if daemon.state.turns.code_index.stats(&root).is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let snapshot: Value = client
            .get(&url)
            .bearer_auth(&daemon.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let index = &snapshot["code_index"];
        assert_eq!(index["enabled"], true);
        assert_eq!(index["persistent"], true);
        assert_eq!(index["stats"]["definitions"], 1);
        assert_eq!(index["stats"]["reused"], round);
        assert_eq!(index["usage"], json!([]));
        assert!(!index.to_string().contains("fetch_order"));
        let cache = daemon.state.data_dir.join("code-index.sqlite3");
        daemon.shutdown().await.unwrap();
        assert!(
            !String::from_utf8_lossy(&fs::read(cache).unwrap()).contains("unusual-private-comment")
        );
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}
