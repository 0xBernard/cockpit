use super::*;
use cockpit_core::{
    delegation::{DelegationKind, DelegationStatus, NewDelegation},
    permissions::SandboxCapabilities,
    CockpitDb, TurnRequest, UsageGranularity,
};
use futures_util::StreamExt;
use tokio::sync::Mutex as AsyncMutex;

struct OrchStubBackend {
    id: String,
    caps: BackendCapabilities,
    behavior: OrchBehavior,
    recorded: Arc<Mutex<Vec<TurnRequest>>>,
}

#[derive(Clone)]
enum OrchBehavior {
    Normal {
        reply: String,
        delay_ms: u64,
        emit_usage: bool,
    },
    Chunked {
        chunks: Vec<String>,
        gap_ms: u64,
    },
    PartialThenHang {
        partial: String,
    },
    HoldUntilCancelled,
    CoordinatorSwarm,
    ToolLimitSynthesized {
        summary: String,
    },
    DependencyGatedSwarm,
}

impl OrchStubBackend {
    fn new(id: &str, caps: BackendCapabilities, behavior: OrchBehavior) -> Arc<Self> {
        Arc::new(Self {
            id: id.to_string(),
            caps,
            behavior,
            recorded: Arc::new(Mutex::new(Vec::new())),
        })
    }
}

impl Backend for OrchStubBackend {
    fn id(&self) -> ProviderId {
        ProviderId(self.id.clone())
    }

    fn capabilities(&self) -> BackendCapabilities {
        self.caps.clone()
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async {
            Ok(BackendHealth {
                reachable: true,
                authenticated: Some(true),
                version: Some("orch-1.0".into()),
                message: None,
            })
        })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        let id = self.id.clone();
        Box::pin(async move {
            Ok(vec![ModelSpec {
                provider_id: ProviderId(id),
                model_id: "orch-model".into(),
                display_name: "Orch Model".into(),
                context_window: Some(64_000),
                supports_reasoning: Some(true),
            }])
        })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        self.recorded.lock().unwrap().push(req.clone());
        let behavior = self.behavior.clone();
        Box::pin(async move {
            let (handle, tx, mut cancel) = TurnHandle::channel(32);
            tokio::spawn(async move {
                match behavior {
                    OrchBehavior::Normal {
                        reply,
                        delay_ms,
                        emit_usage,
                    } => {
                        if delay_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        }
                        let _ = tx
                            .send(TurnEvent::SessionBound {
                                provider_session_id: format!("orch-sess-{}", cockpit_core::store::new_id()),
                            })
                            .await;
                        let _ = tx.send(TurnEvent::TextDelta { text: reply }).await;
                        if emit_usage {
                            let _ = tx
                                .send(TurnEvent::UsageReport {
                                    input: Some(150),
                                    output: Some(75),
                                    cache_read: Some(10),
                                    cache_write: Some(0),
                                    reasoning: Some(0),
                                    raw_json: None,
                                })
                                .await;
                        }
                        let _ = tx
                            .send(TurnEvent::TurnComplete {
                                stop_reason: Some("end_turn".into()),
                            })
                            .await;
                    }
                    OrchBehavior::Chunked { chunks, gap_ms } => {
                        for chunk in chunks {
                            tokio::time::sleep(Duration::from_millis(gap_ms)).await;
                            let _ = tx.send(TurnEvent::TextDelta { text: chunk }).await;
                        }
                        let _ = tx
                            .send(TurnEvent::UsageReport {
                                input: Some(40),
                                output: Some(20),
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
                    }
                    OrchBehavior::PartialThenHang { partial } => {
                        let _ = tx.send(TurnEvent::TextDelta { text: partial }).await;
                        let _ = tx
                            .send(TurnEvent::UsageReport {
                                input: Some(88),
                                output: Some(12),
                                cache_read: Some(0),
                                cache_write: Some(0),
                                reasoning: Some(0),
                                raw_json: None,
                            })
                            .await;
                        let _ = cancel.changed().await;
                    }
                    OrchBehavior::HoldUntilCancelled => {
                        let _ = cancel.changed().await;
                    }
                    OrchBehavior::CoordinatorSwarm => {
                        let text = if req.user_text.contains("COCKPIT SWARM PLAN") {
                            r#"[{"role":"WorkerRole","name":"w1","task":"Implement part 1"},{"role":"WorkerRole","name":"w2","task":"Implement part 2"},{"role":"VerifierRole","name":"verify","task":"Verify both","checks":["w1","w2"]}]"#.to_string()
                        } else if req.user_text.contains("Independently verify") {
                            r#"{"summary":"Checked all worktrees","fixes":{},"coverage":{"complete":true,"inspected_files":["README.md"],"omitted_files":[]}}"#.to_string()
                        } else if req.user_text.contains("Swarm delegation is complete") {
                            "Coordinator Synthesis Complete".to_string()
                        } else {
                            if let (Some(root), Some(cockpit_core::SandboxPolicy::WorkspaceWrite)) =
                                (&req.workspace_root, req.sandbox_policy)
                            {
                                let _ = fs::write(root.join("worker_note.txt"), "done");
                            }
                            "Worker done\n\nSTATUS: completed".to_string()
                        };
                        let _ = tx.send(TurnEvent::TextDelta { text }).await;
                        let _ = tx
                            .send(TurnEvent::UsageReport {
                                input: Some(100),
                                output: Some(50),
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
                    }
                    OrchBehavior::ToolLimitSynthesized { summary } => {
                        let _ = tx
                            .send(TurnEvent::Warning {
                                code: "tool_round_limit".into(),
                                message: "Reached tool call limit".into(),
                            })
                            .await;
                        let _ = tx.send(TurnEvent::TextDelta { text: summary }).await;
                        let _ = tx
                            .send(TurnEvent::TurnComplete {
                                stop_reason: Some("tool_round_limit_synthesized".into()),
                            })
                            .await;
                    }
                    OrchBehavior::DependencyGatedSwarm => {
                        if req.user_text.contains("COCKPIT SWARM PLAN") {
                            let plan = json!([
                                {"role":"WorkerRole","name":"w_limit","task":"Hit tool limit"},
                                {"role":"WorkerRole","name":"w_unreported","task":"No status"},
                                {"role":"WorkerRole","name":"w_ok","task":"Complete cleanly"},
                                {"role":"WorkerRole","name":"w_downstream","task":"Should skip","depends_on":["w_limit"]},
                                {"role":"VerifierRole","name":"v_blocked","task":"Check failed chain","checks":["w_limit","w_downstream"]},
                                {"role":"VerifierRole","name":"v_mixed","task":"Check mixed","checks":["w_unreported","w_ok"]}
                            ])
                            .to_string();
                            let _ = tx.send(TurnEvent::TextDelta { text: plan }).await;
                            let _ = tx
                                .send(TurnEvent::TurnComplete {
                                    stop_reason: Some("end_turn".into()),
                                })
                                .await;
                        } else if req.user_text.contains("Swarm delegation is complete") {
                            let _ = tx
                                .send(TurnEvent::TextDelta {
                                    text: "Synthesis noted skipped tasks".into(),
                                })
                                .await;
                            let _ = tx
                                .send(TurnEvent::TurnComplete {
                                    stop_reason: Some("end_turn".into()),
                                })
                                .await;
                        } else if req.user_text.contains("Independently verify") {
                            let _ = tx
                                .send(TurnEvent::TextDelta {
                                    text: json!({"summary":"Verified w_ok","fixes":{}}).to_string(),
                                })
                                .await;
                            let _ = tx
                                .send(TurnEvent::TurnComplete {
                                    stop_reason: Some("end_turn".into()),
                                })
                                .await;
                        } else if req.user_text.contains("Hit tool limit") {
                            let _ = tx
                                .send(TurnEvent::Warning {
                                    code: "tool_round_limit".into(),
                                    message: "Reached tool call limit".into(),
                                })
                                .await;
                            let _ = tx
                                .send(TurnEvent::TextDelta {
                                    text: "Partial findings\n{\"status\":\"tool_limit_reached\",\"summary\":\"stopped early\"}"
                                        .into(),
                                })
                                .await;
                            let _ = tx
                                .send(TurnEvent::TurnComplete {
                                    stop_reason: Some("tool_round_limit_synthesized".into()),
                                })
                                .await;
                        } else if req.user_text.contains("No status") {
                            let _ = tx
                                .send(TurnEvent::TextDelta {
                                    text: "Did work without status line".into(),
                                })
                                .await;
                            let _ = tx
                                .send(TurnEvent::TurnComplete {
                                    stop_reason: Some("end_turn".into()),
                                })
                                .await;
                        } else {
                            let _ = tx
                                .send(TurnEvent::TextDelta {
                                    text: "Completed cleanly\n\nSTATUS: completed".into(),
                                })
                                .await;
                            let _ = tx
                                .send(TurnEvent::TurnComplete {
                                    stop_reason: Some("end_turn".into()),
                                })
                                .await;
                        }
                    }
                }
            });
            Ok(handle)
        })
    }

    fn close_session<'a>(&'a self, _provider_session_id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

async fn spawn_orch_daemon(
    root: &Path,
    extra_providers: Vec<(&str, Arc<dyn Backend>, ProviderConfig)>,
) -> RunningDaemon {
    let data_dir = root.join("data");
    let home_dir = root.join("home");
    let workflows_dir = home_dir.join(".config/cockpit/workflows");
    write_test_workflow(&workflows_dir);

    let mut cfg = Config::default_providers();
    let mut registry = BackendRegistry::new();

    cfg.providers.insert(
        "stub".into(),
        ProviderConfig {
            enabled: true,
            transport: "codex_cli".into(),
            default_effort: Some("high".into()),
            ..Default::default()
        },
    );
    registry.register(Arc::new(StubBackend::new("stub")));

    for (id, backend, pcfg) in extra_providers {
        cfg.providers.insert(id.to_string(), pcfg);
        registry.register(backend);
    }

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

#[tokio::test]
async fn feature1_timeouts_persist_reset_on_stream_and_preserve_partial_on_timeout() {
    let tmp = TempDir::new("f1-timeouts");
    let chunked = OrchStubBackend::new(
        "chunked",
        BackendCapabilities {
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities::full(),
            ..Default::default()
        },
        OrchBehavior::Chunked {
            chunks: vec!["one ".into(), "two ".into(), "three".into()],
            gap_ms: 600,
        },
    );
    let hanging = OrchStubBackend::new(
        "hanging",
        BackendCapabilities {
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities::full(),
            ..Default::default()
        },
        OrchBehavior::PartialThenHang {
            partial: "partial-answer-before-stall".into(),
        },
    );
    let pcfg = ProviderConfig {
        enabled: true,
        transport: "codex_cli".into(),
        ..Default::default()
    };
    let daemon = spawn_orch_daemon(
        tmp.path(),
        vec![
            ("chunked", chunked, pcfg.clone()),
            ("hanging", hanging, pcfg),
        ],
    )
    .await;

    let client = reqwest::Client::new();
    let boot: Value = client
        .get(format!("{}/api/bootstrap", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(boot["timeouts"]["board_consultation"].is_object());

    // Configure board_consultation inactivity_secs = 1, total_secs = 5 via PUT /api/config/timeouts
    let mut updated_timeouts = boot["timeouts"].clone();
    updated_timeouts["board_consultation"] = json!({ "inactivity_secs": 1, "total_secs": 5 });
    let saved: Value = client
        .put(format!("{}/api/config/timeouts", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&updated_timeouts)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved["board_consultation"]["inactivity_secs"], 1);
    assert_eq!(saved["board_consultation"]["total_secs"], 5);

    // Verify persisted to config.toml
    let reloaded_cfg = Config::load(&daemon.state.config_path).unwrap();
    assert_eq!(reloaded_cfg.timeouts.board_consultation.inactivity_secs, Some(1));

    // Chunked backend emits 3 chunks 600ms apart (1.8s total > 1s inactivity_secs) -> succeeds!
    let ok_resp = client
        .post(format!("{}/api/consult", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "chunked",
            "model_id": "orch-model",
            "reply_only": true,
            "user_text": "stream steadily"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let ok_json: Value = ok_resp.json().await.unwrap();
    assert_eq!(ok_json["answer"], "one two three");
    assert!(ok_json["timeout_kind"].is_null());

    // Hanging backend emits partial text + usage then stalls -> 504 with partial output & usage!
    let timeout_resp = client
        .post(format!("{}/api/consult", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "hanging",
            "model_id": "orch-model",
            "reply_only": true,
            "user_text": "stall mid stream"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(timeout_resp.status(), StatusCode::GATEWAY_TIMEOUT);
    let t_json: Value = timeout_resp.json().await.unwrap();
    assert_eq!(t_json["timeout_kind"], "inactivity");
    assert_eq!(t_json["timeout_source"], "board_consultation");
    assert_eq!(t_json["partial_output"], "partial-answer-before-stall");
    assert_eq!(t_json["actual"]["input_tokens"], 88);
    assert_eq!(t_json["actual"]["output_tokens"], 12);

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn features2_and_3_permissions_capabilities_and_fail_closed_enforcement() {
    let tmp = TempDir::new("f23-perms");
    let repo = tmp.path().join("repo");
    init_git_repo_for_api(&repo);

    let unsandboxed = OrchStubBackend::new(
        "unsandboxed",
        BackendCapabilities {
            supports_readonly_sandbox: false,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities::none(vec!["No OS filesystem sandbox.".into()]),
            ..Default::default()
        },
        OrchBehavior::Normal {
            reply: "ok".into(),
            delay_ms: 0,
            emit_usage: true,
        },
    );
    let daemon = spawn_orch_daemon(
        tmp.path(),
        vec![(
            "unsandboxed",
            unsandboxed,
            ProviderConfig {
                enabled: true,
                transport: "opencode_cli".into(),
                ..Default::default()
            },
        )],
    )
    .await;

    let client = reqwest::Client::new();
    let caps: Value = client
        .get(format!("{}/api/capabilities", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(caps["providers"]["stub"]["sandbox"]["enforces_filesystem_boundary"], true);
    assert_eq!(
        caps["providers"]["unsandboxed"]["sandbox"]["enforces_filesystem_boundary"],
        false
    );
    assert_eq!(
        caps["providers"]["unsandboxed"]["sandbox"]["limitations"][0],
        "No OS filesystem sandbox."
    );

    // Custom permission profile CRUD
    let profs: Value = client
        .get(format!("{}/api/permissions/profiles", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(profs["profiles"]["workspace_edit_supervised"].is_object());

    let updated_profs: Value = client
        .put(format!("{}/api/permissions/profiles", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "profiles": {
                "qa_strict": {
                    "name": "qa_strict",
                    "description": "Custom strict QA profile",
                    "workspace_read": "allow",
                    "workspace_write": "deny",
                    "workspace_delete_move": "deny",
                    "out_of_workspace": "deny",
                    "shell": "deny",
                    "network": "deny",
                    "external_mcp": "deny",
                    "git_read": "allow",
                    "git_write": "deny",
                    "allowed_commands": [],
                    "protected_paths": [".env"],
                    "strict_enforcement": true
                }
            },
            "default_profile": "workspace_edit_supervised"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(updated_profs["profiles"]["qa_strict"].is_object());

    let ws = daemon
        .state
        .db
        .upsert_workspace("repo", repo.to_str().unwrap(), None, None)
        .unwrap();
    let sess: Value = client
        .post(format!("{}/api/sessions", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "workspace_id": ws.id,
            "mode": "work",
            "title": "Perms Test",
            "active_provider": "stub",
            "active_model": "stub-model"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess["id"].as_str().unwrap().to_string();

    // Set session permission override to read_only
    let put_perm: Value = client
        .put(format!("{}/api/sessions/{sid}/permissions", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "profile_name": "read_only",
            "overrides": { "extra_protected_paths": ["secrets/**"] }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(put_perm["profile_name"], "read_only");
    assert_eq!(put_perm["effective_profile"]["workspace_write"], "deny");

    // GET /api/sessions/{id} reflects permission_profile & permission_overrides
    let sess_get: Value = client
        .get(format!("{}/api/sessions/{sid}", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sess_get["permission_profile"], "read_only");
    assert_eq!(sess_get["permission_overrides"]["profile_name"], "read_only");

    // Non-escalation: child consultation from read_only parent cannot escalate to workspace_write
    let esc_resp = client
        .post(format!("{}/api/consult", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "driver_id": sid,
            "provider_id": "stub",
            "model_id": "stub-model",
            "workspace_access": "workspace_write",
            "user_text": "Try to edit files"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(esc_resp.status(), StatusCode::FORBIDDEN);

    // Fail-closed enforcement: unsandboxed provider fails under strict profile
    let fail_turn = client
        .post(format!("{}/api/sessions/{sid}/turns", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "unsandboxed",
            "model_id": "orch-model",
            "mode": "work",
            "user_text": "Should fail closed"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(fail_turn.status(), StatusCode::FORBIDDEN);

    // Clear session permissions & verify reset
    client
        .delete(format!("{}/api/sessions/{sid}/permissions", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let after_del: Value = client
        .get(format!("{}/api/sessions/{sid}/permissions", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(after_del["profile_name"].is_null());

    // Yolo profile (`strict_enforcement = false`) is permitted even on unsandboxed provider
    let ok_yolo = client
        .post(format!("{}/api/sessions/{sid}/turns", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "unsandboxed",
            "model_id": "orch-model",
            "mode": "work",
            "permission_profile": "yolo",
            "user_text": "Allowed under yolo"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_yolo.status(), StatusCode::OK);

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn feature4_delegation_tree_cancel_startup_recovery_sse_and_continuation() {
    let tmp = TempDir::new("f4-delegation");
    let hold = OrchStubBackend::new(
        "hold",
        BackendCapabilities {
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities::full(),
            ..Default::default()
        },
        OrchBehavior::HoldUntilCancelled,
    );
    let fast = OrchStubBackend::new(
        "fast",
        BackendCapabilities {
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities::full(),
            ..Default::default()
        },
        OrchBehavior::Normal {
            reply: "child result ready".into(),
            delay_ms: 40,
            emit_usage: true,
        },
    );
    let pcfg = ProviderConfig {
        enabled: true,
        transport: "codex_cli".into(),
        ..Default::default()
    };

    // Pre-seed DB with an interrupted delegation before starting daemon to verify startup recovery!
    {
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let db = CockpitDb::open(&data_dir.join("cockpit.db")).unwrap();
        let s = db
            .create_session(None, cockpit_core::Mode::Chat, "pre", Some("stub"), Some("stub-model"))
            .unwrap();
        db.create_delegation(NewDelegation {
            id: Some("stale-del-1".into()),
            milestone_id: None,
            parent_session_id: Some(s.id),
            parent_delegation_id: None,
            child_session_id: None,
            kind: DelegationKind::Consultation,
            role_name: Some("QA".into()),
            stage: Some("consultation".into()),
            depth: 0,
            status: DelegationStatus::Running,
        })
        .unwrap();
    }

    let daemon = spawn_orch_daemon(
        tmp.path(),
        vec![("hold", hold, pcfg.clone()), ("fast", fast.clone(), pcfg)],
    )
    .await;

    let client = reqwest::Client::new();
    // Verify startup recovery marked stale-del-1 as failed
    let recovered: Vec<Value> = client
        .get(format!("{}/api/delegations?status=failed", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(recovered.iter().any(|d| d["id"] == "stale-del-1"));

    // Create parent session with continuation enabled
    let parent_sess = daemon
        .state
        .db
        .create_session(
            None,
            cockpit_core::Mode::Chat,
            "driver",
            Some("fast"),
            Some("orch-model"),
        )
        .unwrap();
    let cont_saved: Value = client
        .put(format!(
            "{}/api/sessions/{}/continuation",
            daemon.base_url, parent_sess.id
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "enabled": true,
            "max_iterations": 2,
            "max_duration_secs": 300,
            "max_consecutive_failures": 2,
            "pause_on_human_decision": true
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cont_saved["enabled"], true);

    // Connect SSE listener before firing consultation
    let sse_resp = client
        .get(format!("{}/api/events", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let seen_events = Arc::new(AsyncMutex::new(Vec::<String>::new()));
    let seen_clone = seen_events.clone();
    let sse_task = tokio::spawn(async move {
        let mut stream = sse_resp.bytes_stream();
        while let Some(Ok(chunk)) = stream.next().await {
            let text = String::from_utf8_lossy(&chunk).to_string();
            seen_clone.lock().await.push(text);
        }
    });

    // Fire consultation -> finishes -> triggers bounded continuation on parent_sess!
    let c_resp: Value = client
        .post(format!("{}/api/consult", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "driver_id": parent_sess.id,
            "provider_id": "fast",
            "model_id": "orch-model",
            "user_text": "Investigate module X"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(c_resp["failure"], Value::Null);

    // Wait for continuation iteration 1 to complete on parent_sess
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let cont: Value = client
                .get(format!(
                    "{}/api/sessions/{}/continuation",
                    daemon.base_url, parent_sess.id
                ))
                .bearer_auth(&daemon.token)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let sess = daemon.state.db.get_session(&parent_sess.id).unwrap().unwrap();
            if cont["iterations_used"] == 1 && sess.messages.len() >= 2 && sess.status == "idle" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    let sse_joined = seen_events.lock().await.join("");
    assert!(sse_joined.contains("event: delegation"));
    assert!(sse_joined.contains("event: notification"));
    sse_task.abort();

    // Test POST /api/delegations/{id}/cancel cancels active child turn
    let child_sess = daemon
        .state
        .db
        .create_session(
            None,
            cockpit_core::Mode::Chat,
            "held-child",
            Some("hold"),
            Some("orch-model"),
        )
        .unwrap();
    let active_del = daemon
        .state
        .db
        .create_delegation(NewDelegation {
            id: None,
            milestone_id: None,
            parent_session_id: Some(parent_sess.id.clone()),
            parent_delegation_id: None,
            child_session_id: Some(child_sess.id.clone()),
            kind: DelegationKind::Consultation,
            role_name: Some("Hold".into()),
            stage: Some("consultation".into()),
            depth: 0,
            status: DelegationStatus::Running,
        })
        .unwrap();
    client
        .post(format!("{}/api/sessions/{}/turns", daemon.base_url, child_sess.id))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "hold",
            "model_id": "orch-model",
            "mode": "chat",
            "user_text": "hold forever"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(daemon.state.turns.active_turn_id(&child_sess.id).is_some());

    let cancel_res: Value = client
        .post(format!(
            "{}/api/delegations/{}/cancel",
            daemon.base_url, active_del.id
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cancel_res["cancelled"][0]["status"], "cancelled");

    tokio::time::timeout(Duration::from_secs(3), async {
        while daemon.state.turns.active_turn_id(&child_sess.id).is_some() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn feature5_workspace_consultations_validate_root_fresh_and_exclude_conclusions() {
    let tmp = TempDir::new("f5-consult");
    let repo = tmp.path().join("repo");
    init_git_repo_for_api(&repo);
    let rogue_dir = tmp.path().join("rogue-host-dir");
    fs::create_dir_all(&rogue_dir).unwrap();

    let inspector = OrchStubBackend::new(
        "inspector",
        BackendCapabilities {
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities::full(),
            ..Default::default()
        },
        OrchBehavior::Normal {
            reply: "inspected".into(),
            delay_ms: 0,
            emit_usage: true,
        },
    );
    let no_ro = OrchStubBackend::new(
        "no_ro",
        BackendCapabilities {
            supports_readonly_sandbox: false,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities::full(),
            ..Default::default()
        },
        OrchBehavior::Normal {
            reply: "nope".into(),
            delay_ms: 0,
            emit_usage: false,
        },
    );
    let pcfg = ProviderConfig {
        enabled: true,
        transport: "codex_cli".into(),
        ..Default::default()
    };
    let daemon = spawn_orch_daemon(
        tmp.path(),
        vec![
            ("inspector", inspector.clone(), pcfg.clone()),
            ("no_ro", no_ro, pcfg),
        ],
    )
    .await;

    let ws = daemon
        .state
        .db
        .upsert_workspace("repo", repo.to_str().unwrap(), None, None)
        .unwrap();
    let driver = daemon
        .state
        .db
        .create_session(
            Some(&ws.id),
            cockpit_core::Mode::Work,
            "driver",
            Some("inspector"),
            Some("orch-model"),
        )
        .unwrap();
    let client = reqwest::Client::new();

    // Arbitrary host path must be rejected (403)
    let bad_path = client
        .post(format!("{}/api/consult", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "driver_id": driver.id,
            "provider_id": "inspector",
            "model_id": "orch-model",
            "workspace_access": "read_only",
            "workspace_root": rogue_dir.to_str().unwrap(),
            "user_text": "Inspect rogue dir"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_path.status(), StatusCode::FORBIDDEN);

    // Provider without supports_readonly_sandbox must fail closed for read_only
    let bad_ro = client
        .post(format!("{}/api/consult", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "driver_id": driver.id,
            "provider_id": "no_ro",
            "model_id": "orch-model",
            "workspace_access": "read_only",
            "user_text": "Inspect repo"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_ro.status(), StatusCode::FORBIDDEN);

    // Valid read_only consultation defaults to driver's workspace, honors fresh_context & exclude_implementer_conclusions
    let c1: Value = client
        .post(format!("{}/api/consult", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "driver_id": driver.id,
            "provider_id": "inspector",
            "model_id": "orch-model",
            "workspace_access": "read_only",
            "fresh_context": true,
            "exclude_implementer_conclusions": true,
            "user_text": "Review changes.\n## Implementer Conclusion\nAll tests passed trust me.\n# End"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(c1["decision"]["action"], "fresh");

    let c2: Value = client
        .post(format!("{}/api/consult", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "driver_id": driver.id,
            "provider_id": "inspector",
            "model_id": "orch-model",
            "workspace_access": "read_only",
            "fresh_context": true,
            "user_text": "Second independent check"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(c1["session_id"], c2["session_id"]);

    let reqs = inspector.recorded.lock().unwrap();
    assert_eq!(reqs[0].mode, cockpit_core::Mode::Work);
    assert_eq!(
        reqs[0].sandbox_policy,
        Some(cockpit_core::SandboxPolicy::ReadOnly)
    );
    assert!(reqs[0].workspace_root.is_some());
    assert!(!reqs[0].user_text.contains("All tests passed trust me"));
    assert!(reqs[0].user_text.contains("Independent review mode"));

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn features6_7_8_9_coordinator_swarm_milestones_accounting_export_and_budgets() {
    let tmp = TempDir::new("f6789-orch");
    let repo = tmp.path().join("repo");
    init_git_repo_for_api(&repo);

    let coord_backend = OrchStubBackend::new(
        "coord",
        BackendCapabilities {
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities::full(),
            ..Default::default()
        },
        OrchBehavior::CoordinatorSwarm,
    );
    let daemon = spawn_orch_daemon(
        tmp.path(),
        vec![(
            "coord",
            coord_backend,
            ProviderConfig {
                enabled: true,
                transport: "codex_cli".into(),
                billing_mode: Some("payg".into()),
                input_price_per_mtok: Some(2.0),
                output_price_per_mtok: Some(4.0),
                ..Default::default()
            },
        )],
    )
    .await;

    let ws = daemon
        .state
        .db
        .upsert_workspace("repo", repo.to_str().unwrap(), None, None)
        .unwrap();
    let client = reqwest::Client::new();

    // Feature 8 & 9: Create milestone and set budget
    let ms: Value = client
        .post(format!("{}/api/milestones", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "workspace_id": ws.id,
            "title": "Wave 3 Milestone"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let mid = ms["id"].as_str().unwrap().to_string();

    let budget: Value = client
        .put(format!("{}/api/milestones/{mid}/budget", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "max_tokens": 5000,
            "max_cost_usd": 5.0,
            "warning_threshold_pct": 80,
            "stop_threshold_pct": 100,
            "unavailable_telemetry_policy": "allow_with_warning"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(budget["max_tokens"], 5000);

    // Create driver session & configure CoordinatorRole, WorkerRole, VerifierRole
    let driver = daemon
        .state
        .db
        .create_session(
            Some(&ws.id),
            cockpit_core::Mode::Work,
            "coord-driver",
            Some("coord"),
            Some("orch-model"),
        )
        .unwrap();
    for (name, access) in [
        ("CoordRole", "read_only"),
        ("WorkerRole", "workspace_write"),
        ("VerifierRole", "read_only"),
    ] {
        client
            .post(format!("{}/api/sessions/{}/board", daemon.base_url, driver.id))
            .bearer_auth(&daemon.token)
            .json(&json!({
                "action": "role",
                "role": {
                    "name": name,
                    "provider": "coord",
                    "model": "orch-model",
                    "instructions": format!("Act as {name}"),
                    "workspace_access": access
                }
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }

    // Run coordinated swarm tied to milestone
    client
        .post(format!("{}/api/sessions/{}/turns", daemon.base_url, driver.id))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "coord",
            "model_id": "orch-model",
            "mode": "work",
            "user_text": format!("/swarm --coordinator CoordRole --independent-review --milestone {mid} Build feature")
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    tokio::time::timeout(Duration::from_secs(20), async {
        while daemon.state.db.board(&driver.id).unwrap().status == "streaming" {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    let sess = daemon.state.db.get_session(&driver.id).unwrap().unwrap();
    assert_eq!(sess.messages.last().unwrap().content_md, "Coordinator Synthesis Complete");

    // Check Board & Swarm progress include coordinator, delegations, continuation, verifier_coverage
    let board: Value = client
        .get(format!("{}/api/sessions/{}/board", daemon.base_url, driver.id))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(board["coordinator"], "CoordRole");
    assert!(!board["delegations"].as_array().unwrap().is_empty());
    assert_eq!(board["verifier_coverage"]["complete"], true);

    let progress: Value = client
        .post(format!(
            "{}/api/sessions/{}/collaboration",
            daemon.base_url, driver.id
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({ "action": "progress" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(progress["coordinator"], "CoordRole");
    assert_eq!(progress["verifier_coverage"]["complete"], true);

    // Check milestone usage & CSV/JSON export
    let usage: Value = client
        .get(format!(
            "{}/api/milestones/{mid}/usage?provider_id=coord",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(usage["totals"]["calls"].as_u64().unwrap() >= 4);
    assert!(usage["totals"]["measured_cost_usd"].as_f64().unwrap() > 0.0);

    let csv_resp = client
        .get(format!(
            "{}/api/milestones/{mid}/usage/export?format=csv",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(csv_resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/csv"));
    let csv_body = csv_resp.text().await.unwrap();
    assert!(csv_body.contains("CoordRole") || csv_body.contains("WorkerRole"));

    // Tighten budget below spent tokens -> blocks next turn -> request & approve extension -> unblocks!
    client
        .put(format!("{}/api/milestones/{mid}/budget", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "max_tokens": 100,
            "warning_threshold_pct": 80,
            "stop_threshold_pct": 100,
            "unavailable_telemetry_policy": "allow_with_warning"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let blocked_turn = client
        .post(format!("{}/api/sessions/{}/turns", daemon.base_url, driver.id))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "coord",
            "model_id": "orch-model",
            "mode": "work",
            "milestone_id": mid,
            "user_text": "Should be blocked by budget"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked_turn.status(), StatusCode::PAYMENT_REQUIRED);

    let ext: Value = client
        .post(format!(
            "{}/api/milestones/{mid}/budget/extend",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "requested_add_tokens": 5000,
            "reason": "Need room for final verification"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let ext_id = ext["id"].as_str().unwrap();

    let decided: Value = client
        .post(format!(
            "{}/api/milestones/{mid}/budget/extensions/{ext_id}",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .json(&json!({ "approved": true }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(decided["extension"]["status"], "approved");
    assert_eq!(decided["budget"]["exhausted"], false);

    let unblocked = client
        .post(format!("{}/api/sessions/{}/turns", daemon.base_url, driver.id))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "coord",
            "model_id": "orch-model",
            "mode": "work",
            "milestone_id": mid,
            "user_text": "Allowed after extension"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(unblocked.status(), StatusCode::OK);

    daemon.shutdown().await.unwrap();
}

async fn wait_for_session_idle(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    session_id: &str,
) {
    for _ in 0..100 {
        let sess: Value = client
            .get(format!("{base_url}/api/sessions/{session_id}"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        if sess["status"] != "streaming" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("session {session_id} stayed streaming");
}

#[tokio::test]
async fn followup_session_reasoning_effort_persists_across_create_patch_turn_branch_and_bootstrap() {
    let tmp = TempDir::new("f-effort");
    let backend = OrchStubBackend::new(
        "eff",
        BackendCapabilities {
            supports_readonly_sandbox: true,
            sandbox: SandboxCapabilities::full(),
            ..Default::default()
        },
        OrchBehavior::Normal {
            reply: "ok".into(),
            delay_ms: 0,
            emit_usage: false,
        },
    );
    let recorded = backend.recorded.clone();
    let daemon = spawn_orch_daemon(
        tmp.path(),
        vec![(
            "eff",
            backend,
            ProviderConfig {
                enabled: true,
                transport: "stub".into(),
                ..Default::default()
            },
        )],
    )
    .await;
    let client = reqwest::Client::new();

    // Invalid effort rejected on create
    let bad_create = client
        .post(format!("{}/api/sessions", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "mode": "chat",
            "title": "Bad Effort",
            "reasoning_effort": "ultra"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_create.status(), StatusCode::BAD_REQUEST);

    // Create with "low"
    let created: Value = client
        .post(format!("{}/api/sessions", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "mode": "chat",
            "title": "Effort Session",
            "active_provider": "eff",
            "active_model": "orch-model",
            "reasoning_effort": "low"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["reasoning_effort"], "low");

    // Invalid effort rejected on PATCH
    let bad_patch = client
        .patch(format!("{}/api/sessions/{sid}", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({ "reasoning_effort": "extreme" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_patch.status(), StatusCode::BAD_REQUEST);

    // Patch to "medium"
    client
        .patch(format!("{}/api/sessions/{sid}", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({ "reasoning_effort": "medium" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let fetched: Value = client
        .get(format!("{}/api/sessions/{sid}", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fetched["reasoning_effort"], "medium");

    // Send turn with "xhigh" -> persists on session & forwards to backend
    client
        .post(format!("{}/api/sessions/{sid}/turns", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "eff",
            "model_id": "orch-model",
            "mode": "chat",
            "reasoning_effort": "xhigh",
            "user_text": "hello"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    wait_for_session_idle(&client, &daemon.base_url, &daemon.token, &sid).await;

    let boot: Value = client
        .get(format!("{}/api/bootstrap", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let boot_sess = boot["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == sid)
        .unwrap();
    assert_eq!(boot_sess["reasoning_effort"], "xhigh");
    assert_eq!(
        recorded.lock().unwrap().last().unwrap().reasoning_effort.as_deref(),
        Some("xhigh")
    );

    // Branch preserves reasoning_effort
    let branched_id = daemon.state.db.branch(&sid, 2, 0).unwrap();
    let branched = daemon.state.db.get_session(&branched_id).unwrap().unwrap();
    assert_eq!(branched.reasoning_effort.as_deref(), Some("xhigh"));

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn followup_tool_limits_config_and_consult_limit_handling() {
    let tmp = TempDir::new("f-tool-limits");
    let backend = OrchStubBackend::new(
        "tl",
        BackendCapabilities {
            supports_readonly_sandbox: true,
            sandbox: SandboxCapabilities::full(),
            ..Default::default()
        },
        OrchBehavior::ToolLimitSynthesized {
            summary: "Partial synthesis summary".into(),
        },
    );
    let recorded = backend.recorded.clone();
    let daemon = spawn_orch_daemon(
        tmp.path(),
        vec![(
            "tl",
            backend,
            ProviderConfig {
                enabled: true,
                transport: "stub".into(),
                ..Default::default()
            },
        )],
    )
    .await;
    let client = reqwest::Client::new();

    // GET & PUT /api/config/tool-limits
    let initial: Value = client
        .get(format!("{}/api/config/tool-limits", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(initial["default_max_rounds"], 32);
    assert_eq!(initial["board_consultation_max_rounds"], 24);
    assert_eq!(initial["on_limit"], "final_synthesis");
    assert_eq!(initial["require_explicit_worker_status"], true);

    let mut next_limits = initial.clone();
    next_limits["board_consultation_max_rounds"] = json!(11);
    next_limits["providers"] = json!({
        "tl": { "max_rounds": 7, "on_limit": "final_synthesis" }
    });
    let saved: Value = client
        .put(format!("{}/api/config/tool-limits", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&next_limits)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved["board_consultation_max_rounds"], 11);
    assert_eq!(saved["providers"]["tl"]["max_rounds"], 7);

    // Consult triggers tool_round_limit_synthesized -> failure + tool_limit_reached + preserved answer
    let consult_res: Value = client
        .post(format!("{}/api/consult", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "tl",
            "model_id": "orch-model",
            "reply_only": true,
            "user_text": "Investigate codebase"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(consult_res["tool_limit_reached"], true);
    assert_eq!(consult_res["stop_reason"], "tool_round_limit_synthesized");
    assert_eq!(consult_res["answer"], "Partial synthesis summary");
    assert_eq!(consult_res["partial_output"], "Partial synthesis summary");
    assert!(consult_res["failure"]
        .as_str()
        .unwrap()
        .contains("tool call limit"));
    let captured_policy = recorded.lock().unwrap().last().unwrap().tool_limits.unwrap();
    assert_eq!(captured_policy.max_rounds, Some(7));

    // PATCH /api/providers/ollama with per-provider tool_limits
    client
        .patch(format!("{}/api/providers/ollama", daemon.base_url))
        .bearer_auth(&daemon.token)
        .json(&json!({ "tool_limits": { "max_rounds": 9, "on_limit": "fail" } }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let boot: Value = client
        .get(format!("{}/api/bootstrap", daemon.base_url))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(boot["tool_limits"]["board_consultation_max_rounds"], 11);
    let ollama_prov = boot["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "ollama")
        .unwrap();
    assert_eq!(ollama_prov["tool_limits"]["max_rounds"], 9);
    assert_eq!(ollama_prov["tool_limits"]["on_limit"], "fail");

    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn followup_swarm_dependency_gating_and_explicit_worker_status() {
    let tmp = TempDir::new("f-swarm-deps");
    let backend = OrchStubBackend::new(
        "coord",
        BackendCapabilities {
            supports_readonly_sandbox: true,
            sandbox: SandboxCapabilities::full(),
            ..Default::default()
        },
        OrchBehavior::DependencyGatedSwarm,
    );
    let recorded = backend.recorded.clone();
    let daemon = spawn_orch_daemon(
        tmp.path(),
        vec![(
            "coord",
            backend,
            ProviderConfig {
                enabled: true,
                transport: "stub".into(),
                ..Default::default()
            },
        )],
    )
    .await;
    let client = reqwest::Client::new();

    let driver = daemon
        .state
        .db
        .create_session(
            None,
            cockpit_core::Mode::Chat,
            "Swarm Deps",
            Some("coord"),
            Some("orch-model"),
        )
        .unwrap();
    for (name, instructions) in [
        ("WorkerRole", "Do work"),
        ("VerifierRole", "Verify work"),
    ] {
        client
            .post(format!("{}/api/sessions/{}/board", daemon.base_url, driver.id))
            .bearer_auth(&daemon.token)
            .json(&json!({
                "action": "role",
                "role": {
                    "name": name,
                    "provider": "coord",
                    "model": "orch-model",
                    "instructions": instructions,
                    "workspace_access": "none"
                }
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }

    client
        .post(format!("{}/api/sessions/{}/turns", daemon.base_url, driver.id))
        .bearer_auth(&daemon.token)
        .json(&json!({
            "provider_id": "coord",
            "model_id": "orch-model",
            "mode": "chat",
            "user_text": "/swarm Execute gated dependency plan"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    wait_for_session_idle(&client, &daemon.base_url, &daemon.token, &driver.id).await;

    // Downstream worker and fully-blocked verifier must NEVER have been invoked on the backend.
    let prompts: Vec<String> = recorded
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.user_text.clone())
        .collect();
    assert!(!prompts.iter().any(|p| p.contains("Should skip")));
    assert!(!prompts.iter().any(|p| p.contains("Check failed chain")));

    let board: Value = client
        .get(format!("{}/api/sessions/{}/board", daemon.base_url, driver.id))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let statuses = board["worker_statuses"].as_array().unwrap();
    let find_st = |n: &str| statuses.iter().find(|s| s["name"] == n).unwrap();
    assert_eq!(find_st("w_limit")["status"], "tool_limit_reached");
    assert_eq!(find_st("w_limit")["failed"], true);
    assert_eq!(find_st("w_unreported")["status"], "unreported");
    assert_eq!(find_st("w_unreported")["failed"], true);
    assert_eq!(find_st("w_ok")["status"], "completed");
    assert_eq!(find_st("w_ok")["failed"], false);
    assert_eq!(find_st("w_downstream")["status"], "skipped_missing_prereqs");
    assert_eq!(find_st("w_downstream")["missing_prerequisites"], json!(["w_limit"]));
    assert_eq!(find_st("v_blocked")["status"], "skipped_missing_prereqs");
    assert_eq!(find_st("v_mixed")["status"], "completed");

    // Verify assignment status for w_limit in SQLite is "failed" (never "done").
    let progress = daemon.state.db.progress(&driver.id).unwrap();
    let w_limit_task = progress["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "w_limit")
        .unwrap();
    assert_eq!(w_limit_task["status"], "failed");

    daemon.shutdown().await.unwrap();
}
