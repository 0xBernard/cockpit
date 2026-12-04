use super::{
    skills::resolve_skill_markdown, *,
};
use crate::{
    config::Config,
    store::{new_id, WorkflowRunRecord},
    Backend, BackendCapabilities, BackendFuture, BackendHealth, BackendRegistry, CockpitDb, Mode,
    ModelSpec, ProviderId, SandboxPolicy, TurnEvent, TurnEventEnvelope, TurnExecutor, TurnHandle,
    TurnRequest, UsageGranularity,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::sync::Notify;

type TurnScript =
    Box<dyn Fn(usize, TurnRequest) -> BackendFuture<'static, TurnHandle> + Send + Sync>;

struct ScriptedBackend {
    id: ProviderId,
    supports_readonly_sandbox: bool,
    requests: Arc<Mutex<Vec<TurnRequest>>>,
    script: TurnScript,
}

impl ScriptedBackend {
    fn new<F>(id: &str, f: F) -> (Arc<Self>, Arc<Mutex<Vec<TurnRequest>>>)
    where
        F: Fn(usize, TurnRequest) -> BackendFuture<'static, TurnHandle> + Send + Sync + 'static,
    {
        Self::with_readonly_sandbox(id, true, f)
    }

    fn with_readonly_sandbox<F>(
        id: &str,
        supports_readonly_sandbox: bool,
        f: F,
    ) -> (Arc<Self>, Arc<Mutex<Vec<TurnRequest>>>)
    where
        F: Fn(usize, TurnRequest) -> BackendFuture<'static, TurnHandle> + Send + Sync + 'static,
    {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let backend = Arc::new(Self {
            id: ProviderId(id.to_string()),
            supports_readonly_sandbox,
            requests: requests.clone(),
            script: Box::new(f),
        });
        (backend, requests)
    }
}

impl Backend for ScriptedBackend {
    fn id(&self) -> ProviderId {
        self.id.clone()
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            supports_resume: true,
            supports_streaming: true,
            supports_native_tools: true,
            supports_mcp_injection: false,
            supports_attachments: true,
            supports_tool_disable: true,
            supports_readonly_sandbox: self.supports_readonly_sandbox,
            usage_granularity: UsageGranularity::ExactTokens,
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move {
            Ok(BackendHealth {
                reachable: true,
                authenticated: Some(true),
                version: Some("mock-1.0".into()),
                message: None,
            })
        })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        let idx = {
            let mut guard = self.requests.lock().unwrap();
            let i = guard.len();
            guard.push(req.clone());
            i
        };
        (self.script)(idx, req)
    }

    fn close_session<'a>(&'a self, _provider_session_id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move { Ok(()) })
    }
}

struct RecordingSink {
    workflow_events: Mutex<Vec<WorkflowEvent>>,
    turn_events: Mutex<Vec<TurnEventEnvelope>>,
    notify: Notify,
}

impl RecordingSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            workflow_events: Mutex::new(Vec::new()),
            turn_events: Mutex::new(Vec::new()),
            notify: Notify::new(),
        })
    }
}

impl WorkflowEventSink for RecordingSink {
    fn on_workflow_event(&self, event: WorkflowEvent) {
        self.workflow_events.lock().unwrap().push(event);
        self.notify.notify_waiters();
    }
    fn on_turn_event(&self, envelope: TurnEventEnvelope) {
        self.turn_events.lock().unwrap().push(envelope);
    }
}

async fn wait_for_run_status(
    db: &CockpitDb,
    sink: &RecordingSink,
    run_id: &str,
    expected: &str,
) -> WorkflowRunRecord {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let notified = sink.notify.notified();
        if let Some(run) = db.get_workflow_run(run_id).unwrap() {
            if run.status == expected {
                return run;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            let cur = db.get_workflow_run(run_id).unwrap();
            panic!("Timed out waiting for run '{run_id}' to reach '{expected}', got: {cur:?}");
        }
        let _ = tokio::time::timeout(Duration::from_millis(50), notified).await;
    }
}

const TEST_FEATURE_DELIVERY_TOML: &str = r#"
id = "feature-delivery"
title = "Feature Delivery"
description = "Test pipeline"

[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
skill = "plan"
sandbox = "read_only"
fresh_context = false
captures_plan = true

[[steps]]
kind = "gate"
id = "approve_plan"
title = "Approve Plan"
revise_to = "plan"

[[steps]]
kind = "skill"
id = "implement"
title = "Implement"
skill = "implement"
sandbox = "workspace_write"
fresh_context = false

[[steps]]
kind = "check"
id = "test"
title = "Run Check"
command = "auto"
timeout_secs = 300
max_auto_fix_attempts = 1
fix_step = "implement"

[[steps]]
kind = "skill"
id = "review"
title = "Review"
skill = "review"
sandbox = "read_only"
fresh_context = true
include_diff = true

[[steps]]
kind = "gate"
id = "approve_ship"
title = "Approve Ship"
revise_to = "implement"

[[steps]]
kind = "skill"
id = "pr_description"
title = "PR Description"
skill = "pr-description"
sandbox = "read_only"
fresh_context = true
include_diff = true
"#;

const TEST_QUICK_CHANGE_TOML: &str = r#"
id = "quick-change"
title = "Quick Change"
description = "Short test pipeline"

[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
skill = "plan"
sandbox = "read_only"
fresh_context = false
captures_plan = true

[[steps]]
kind = "gate"
id = "approve_plan"
title = "Approve Plan"
revise_to = "plan"

[[steps]]
kind = "skill"
id = "implement"
title = "Implement"
skill = "implement"
sandbox = "workspace_write"
fresh_context = false

[[steps]]
kind = "gate"
id = "approve_result"
title = "Approve Result"
revise_to = "implement"
"#;

fn write_test_skills(dir: &Path) {
    for (name, desc, body) in [
        ("plan", "Draft a read-only plan.", "Draft a plan without editing files."),
        ("implement", "Apply approved edits.", "Implement the approved plan."),
        ("review", "Audit the diff.", "Review the workspace diff."),
        ("pr-description", "Write PR summary.", "Draft a PR description only."),
    ] {
        let sdir = dir.join(name);
        std::fs::create_dir_all(&sdir).unwrap();
        std::fs::write(
            sdir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: \"{desc}\"\n---\n\n{body}\n"),
        )
        .unwrap();
    }
}

fn setup_harness(
    backend: Arc<dyn Backend>,
) -> (
    Arc<CockpitDb>,
    Arc<TurnExecutor>,
    PipelineRunner,
    Arc<RecordingSink>,
    PathBuf,
    String,
) {
    let db = Arc::new(CockpitDb::open_in_memory().unwrap());
    let turns = Arc::new(TurnExecutor::new(db.clone()));
    let mut reg = BackendRegistry::new();
    reg.register(backend);
    let reg = Arc::new(RwLock::new(reg));

    let tmp_root = std::env::temp_dir().join(format!("cockpit-wf-test-{}", new_id()));
    let tmp_ws = tmp_root.join("ws");
    let tmp_wf_dir = tmp_root.join("workflows");
    let tmp_skill_dir = tmp_root.join("external-skills");
    std::fs::create_dir_all(&tmp_ws).unwrap();
    std::fs::create_dir_all(&tmp_wf_dir).unwrap();
    std::fs::create_dir_all(&tmp_skill_dir).unwrap();
    std::fs::write(tmp_ws.join("AGENTS.md"), "Always keep functions small.").unwrap();
    std::fs::write(
        tmp_wf_dir.join("feature-delivery.toml"),
        TEST_FEATURE_DELIVERY_TOML,
    )
    .unwrap();
    std::fs::write(tmp_wf_dir.join("quick-change.toml"), TEST_QUICK_CHANGE_TOML).unwrap();
    write_test_skills(&tmp_skill_dir);

    let mut base_cfg = Config::default_providers();
    base_cfg.skill_dirs.push(tmp_skill_dir);
    let cfg = Arc::new(RwLock::new(base_cfg));

    let ws = db
        .upsert_workspace(
            "demo",
            &tmp_ws.display().to_string(),
            Some("codex"),
            Some("gpt-5.3-codex"),
        )
        .unwrap();
    let sess = db
        .create_session(
            Some(&ws.id),
            Mode::Work,
            "Work session",
            Some("codex"),
            Some("gpt-5.3-codex"),
        )
        .unwrap();

    let sink = RecordingSink::new();
    let runner = PipelineRunner::new(
        db.clone(),
        turns.clone(),
        cfg,
        reg,
        tmp_root.clone(),
        Some(tmp_wf_dir),
    )
    .with_event_sink(sink.clone());

    (db, turns, runner, sink, tmp_ws, sess.id)
}

#[test]
fn user_workflows_and_skill_discovery_respect_precedence_without_concatenation() {
    assert!(load_workflows(None).is_empty());

    let root = std::env::temp_dir().join(format!("cockpit-skill-disc-{}", new_id()));
    let ws = root.join("ws");
    let home = root.join("home");
    let ext = root.join("ext-skills");
    let wf_dir = root.join("workflows");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ext).unwrap();
    std::fs::create_dir_all(&wf_dir).unwrap();

    // Configured external skill
    std::fs::create_dir_all(ext.join("review")).unwrap();
    std::fs::write(
        ext.join("review/SKILL.md"),
        "---\nname: review\ndescription: \"External review\"\n---\n\nExternal body",
    )
    .unwrap();
    std::fs::create_dir_all(ext.join("plan")).unwrap();
    std::fs::write(
        ext.join("plan/SKILL.md"),
        "---\nname: plan\ndescription: \"External plan\"\n---\n\nExternal plan body",
    )
    .unwrap();

    // Workspace override for `plan` must beat configured `ext`
    std::fs::create_dir_all(ws.join(".agents/skills/plan")).unwrap();
    std::fs::write(
        ws.join(".agents/skills/plan/SKILL.md"),
        "---\nname: plan\ndescription: Workspace plan\n---\n\nWorkspace plan body",
    )
    .unwrap();

    let discovered = discover_skills(Some(&ws), &home, &[ext.clone()]);
    assert_eq!(discovered.len(), 2);
    let plan_skill = discovered.iter().find(|s| s.name == "plan").unwrap();
    assert_eq!(plan_skill.source, "workspace");
    assert_eq!(plan_skill.description, "Workspace plan");
    let review_skill = discovered.iter().find(|s| s.name == "review").unwrap();
    assert_eq!(review_skill.source, "configured");
    assert_eq!(review_skill.description, "External review");

    // Resolved SKILL.md replaces fallback prompt completely (no concatenation).
    let body = resolve_skill_markdown(&ws, &home, &[ext.clone()], Some("plan"), "IGNORED").unwrap();
    assert!(body.contains("Workspace plan body"));
    assert!(!body.contains("IGNORED"));

    // Missing skill with no fallback prompt errors cleanly.
    assert!(resolve_skill_markdown(&ws, &home, &[ext], Some("nonexistent"), "").is_err());

    std::fs::write(wf_dir.join("quick.toml"), TEST_QUICK_CHANGE_TOML).unwrap();
    let loaded = load_workflows(Some(&wf_dir));
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].0.id, "quick-change");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn provider_switch_without_fresh_context_is_rejected() {
    let bad = WorkflowDefinition::parse_toml(
        r#"
id = "bad-switch"
title = "Bad Switch"
[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
sandbox = "read_only"
provider = "codex"
prompt = "plan"
[[steps]]
kind = "skill"
id = "review"
title = "Review"
sandbox = "read_only"
provider = "opencode"
fresh_context = false
prompt = "review"
"#,
    )
    .unwrap();
    let err = bad.validate(Some("codex")).unwrap_err();
    assert!(err.contains("fresh_context = true"), "got: {err}");

    let ok = WorkflowDefinition::parse_toml(
        r#"
id = "ok-switch"
title = "OK Switch"
[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
sandbox = "read_only"
provider = "codex"
prompt = "plan"
[[steps]]
kind = "skill"
id = "review"
title = "Review"
sandbox = "read_only"
provider = "opencode"
fresh_context = true
prompt = "review"
"#,
    )
    .unwrap();
    assert!(ok.validate(Some("codex")).is_ok());
}

#[tokio::test]
async fn happy_path_feature_delivery_enforces_gates_sandboxes_and_binding_isolation() {
    let (backend, requests) = ScriptedBackend::new("codex", |idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            let (remote_id, reply) = match idx {
                0 => ("plan_ro_sid", "1. Edit lib.rs\n2. Run cargo test"),
                1 => ("write_driver_sid", "Implemented lib.rs changes."),
                2 => ("review_ro_sid", "LGTM — no bugs found."),
                _ => ("pr_ro_sid", "## Summary\nReady to ship."),
            };
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::SessionBound {
                        provider_session_id: remote_id.into(),
                    })
                    .await;
                let _ = tx.send(TurnEvent::TextDelta { text: reply.into() }).await;
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });

    let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

    let run = runner
        .start_run(StartWorkflowRequest {
            session_id: session_id.clone(),
            workflow_id: "feature-delivery".into(),
            provider_id: "codex".into(),
            model_id: "gpt-5.3-codex".into(),
            user_goal: "Add workflow support".into(),
            reasoning_effort: Some("high".into()),
            check_commands: HashMap::from([("test".into(), "exit 0".into())]),
            ..Default::default()
        })
        .unwrap();

    // Pauses at Gate 1 (Approve Plan).
    let at_gate1 = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    assert_eq!(at_gate1.current_step_idx, 1);
    assert!(db.has_blocking_workflow_run(&session_id).unwrap());

    // Plan step must NOT have written to session_bindings.
    assert!(db
        .get_active_binding(&session_id, "codex", "codex_cli", "gpt-5.3-codex")
        .unwrap()
        .is_none());

    // Approve Gate 1 -> runs implement, check(0), review -> pauses at Gate 2 (Approve Ship).
    runner
        .decide_gate(&run.id, GateDecision::Approve { note: None })
        .unwrap();

    let at_gate2 = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    assert_eq!(at_gate2.current_step_idx, 5);
    assert_eq!(
        at_gate2.approved_plan_md.as_deref(),
        Some("1. Edit lib.rs\n2. Run cargo test")
    );

    // Session's active binding must still be the WorkspaceWrite `implement` binding,
    // NOT overwritten by the fresh-context `review` step!
    let binding = db
        .get_active_binding(&session_id, "codex", "codex_cli", "gpt-5.3-codex")
        .unwrap()
        .unwrap();
    assert_eq!(binding.provider_session_id, "write_driver_sid");

    // Approve Gate 2 -> runs pr_description -> completes!
    runner
        .decide_gate(&run.id, GateDecision::Approve { note: None })
        .unwrap();

    let finished = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    assert_eq!(finished.steps.len(), 7);
    assert!(!db.has_blocking_workflow_run(&session_id).unwrap());

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 4);
    assert_eq!(reqs[0].sandbox_policy, Some(SandboxPolicy::ReadOnly));
    assert_eq!(reqs[0].workspace_root.as_ref(), Some(&tmp_ws));
    assert_eq!(reqs[1].sandbox_policy, Some(SandboxPolicy::WorkspaceWrite));
    assert!(reqs[1]
        .context_delta
        .as_deref()
        .unwrap()
        .contains("1. Edit lib.rs"));
    assert_eq!(reqs[2].sandbox_policy, Some(SandboxPolicy::ReadOnly));
    assert_eq!(reqs[2].provider_session_id, None);
    assert_eq!(reqs[3].sandbox_policy, Some(SandboxPolicy::ReadOnly));
    assert_eq!(reqs[3].provider_session_id, None);

    // Verify StepTurnStarted was emitted for all 4 skill steps.
    let wf_events = sink.workflow_events.lock().unwrap();
    let step_starts = wf_events
        .iter()
        .filter(|e| matches!(e, WorkflowEvent::StepTurnStarted { .. }))
        .count();
    assert_eq!(step_starts, 4);

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn gate_revise_resumes_plan_readonly_thread_and_gate2_revise_resumes_write_binding() {
    let (backend, requests) = ScriptedBackend::new("codex", |idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            let (remote_id, reply) = match idx {
                0 => ("plan_ro_1", "Draft plan v1"),
                1 => ("plan_ro_1", "Revised plan v2"),
                2 => ("write_sid_1", "Impl v1"),
                3 => ("review_sid_1", "Needs null check"),
                4 => ("write_sid_1", "Impl v2 with null check"),
                5 => ("review_sid_2", "LGTM now"),
                _ => ("pr_sid", "PR ready"),
            };
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::SessionBound {
                        provider_session_id: remote_id.into(),
                    })
                    .await;
                let _ = tx.send(TurnEvent::TextDelta { text: reply.into() }).await;
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });

    let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

    let run = runner
        .start_run(StartWorkflowRequest {
            session_id: session_id.clone(),
            workflow_id: "feature-delivery".into(),
            provider_id: "codex".into(),
            model_id: "gpt-5.3-codex".into(),
            user_goal: "Add parser".into(),
            check_commands: HashMap::from([("test".into(), "exit 0".into())]),
            ..Default::default()
        })
        .unwrap();

    wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;

    // Revise at Gate 1 -> re-runs `plan` on `plan_ro_1`.
    runner
        .decide_gate(
            &run.id,
            GateDecision::Revise {
                note: "Split into two functions".into(),
            },
        )
        .unwrap();

    wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;

    // Approve revised plan -> runs implement (idx 2), check, review (idx 3) -> Gate 2.
    runner
        .decide_gate(&run.id, GateDecision::Approve { note: None })
        .unwrap();
    let at_gate2 = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    assert_eq!(at_gate2.approved_plan_md.as_deref(), Some("Revised plan v2"));

    // Revise at Gate 2 -> jumps back to `implement` resuming `write_sid_1`!
    runner
        .decide_gate(
            &run.id,
            GateDecision::Revise {
                note: "Add the null check flagged in review".into(),
            },
        )
        .unwrap();
    wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;

    // Abort at Gate 2.
    let aborted = runner
        .decide_gate(
            &run.id,
            GateDecision::Abort {
                note: Some("Stopping here".into()),
            },
        )
        .unwrap();
    assert_eq!(aborted.status, "aborted");

    let reqs = requests.lock().unwrap();
    // reqs[1] is Plan Revision #2 -> resumed `plan_ro_1` in ReadOnly mode!
    assert_eq!(reqs[1].provider_session_id.as_deref(), Some("plan_ro_1"));
    assert_eq!(reqs[1].sandbox_policy, Some(SandboxPolicy::ReadOnly));
    // reqs[4] is Implement Revision #2 -> resumed `write_sid_1` in WorkspaceWrite mode!
    assert_eq!(reqs[4].provider_session_id.as_deref(), Some("write_sid_1"));
    assert_eq!(reqs[4].sandbox_policy, Some(SandboxPolicy::WorkspaceWrite));
    assert!(reqs[4]
        .context_delta
        .as_deref()
        .unwrap()
        .contains("Add the null check"));

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn check_failure_retries_once_then_pauses_at_escalation_gate() {
    let (backend, requests) = ScriptedBackend::new("codex", |idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            let (remote_id, reply) = match idx {
                0 => ("plan_sid", "Plan"),
                1 => ("write_sid", "Initial impl"),
                _ => ("write_sid", "Auto-fix attempt"),
            };
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::SessionBound {
                        provider_session_id: remote_id.into(),
                    })
                    .await;
                let _ = tx.send(TurnEvent::TextDelta { text: reply.into() }).await;
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });

    let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

    let run = runner
        .start_run(StartWorkflowRequest {
            session_id,
            workflow_id: "feature-delivery".into(),
            provider_id: "codex".into(),
            model_id: "gpt-5.3-codex".into(),
            user_goal: "Trigger failing test".into(),
            check_commands: HashMap::from([(
                "test".into(),
                "echo 'assertion failed at line 42' && exit 2".into(),
            )]),
            ..Default::default()
        })
        .unwrap();

    // Gate 1: approve plan.
    wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    runner
        .decide_gate(&run.id, GateDecision::Approve { note: None })
        .unwrap();

    // Should run: implement (#1) -> check (#1, exit 2) -> auto-fix implement (#2) -> check (#2, exit 2) -> escalation gate!
    let escalated = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    let last_step = escalated.steps.last().unwrap();
    assert_eq!(last_step.step_kind, "gate");
    assert!(last_step.is_escalation);
    assert_eq!(last_step.check_exit_code, Some(2));
    assert!(last_step
        .check_output
        .as_deref()
        .unwrap()
        .contains("assertion failed at line 42"));

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    // Auto-fix turn resumed `write_sid` and received check output in `context_delta`.
    assert_eq!(reqs[2].provider_session_id.as_deref(), Some("write_sid"));
    assert!(reqs[2]
        .context_delta
        .as_deref()
        .unwrap()
        .contains("assertion failed at line 42"));

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn restart_at_gate_recovers_and_cancel_mid_run_aborts_cleanly() {
    let (backend, _requests) = ScriptedBackend::new("codex", |idx, _req| {
        Box::pin(async move {
            let (handle, tx, mut cancel_rx) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::SessionBound {
                        provider_session_id: format!("sid_{idx}"),
                    })
                    .await;
                if idx == 1 {
                    // Block on turn 2 (`implement`) until cancelled.
                    let _ = cancel_rx.changed().await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("cancelled".into()),
                        })
                        .await;
                    return;
                }
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "Plan surviving restart".into(),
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
    });

    let (db, _turns1, runner1, sink1, tmp_ws, session_id) = setup_harness(backend.clone());

    let run = runner1
        .start_run(StartWorkflowRequest {
            session_id: session_id.clone(),
            workflow_id: "quick-change".into(),
            provider_id: "codex".into(),
            model_id: "gpt-5.3-codex".into(),
            user_goal: "Restart test".into(),
            ..Default::default()
        })
        .unwrap();

    wait_for_run_status(&db, &sink1, &run.id, "awaiting_decision").await;

    // Simulate full app quit + relaunch with fresh TurnExecutor and PipelineRunner over same DB.
    drop(runner1);
    db.recover_interrupted_sessions().unwrap();
    assert_eq!(db.recover_interrupted_workflow_runs().unwrap(), 0);

    let after_boot = db.get_workflow_run(&run.id).unwrap().unwrap();
    assert_eq!(after_boot.status, "awaiting_decision");

    let turns2 = Arc::new(TurnExecutor::new(db.clone()));
    let cfg2 = Arc::new(RwLock::new(Config::default_providers()));
    let mut reg = BackendRegistry::new();
    reg.register(backend);
    let sink2 = RecordingSink::new();
    let runner2 = PipelineRunner::new(
        db.clone(),
        turns2,
        cfg2,
        Arc::new(RwLock::new(reg)),
        tmp_ws.clone(),
        None,
    )
    .with_event_sink(sink2.clone());

    // Approve Gate 1 after restart -> enters blocking `implement` turn.
    let resumed = runner2
        .decide_gate(&run.id, GateDecision::Approve { note: None })
        .unwrap();
    assert_eq!(resumed.status, "running");
    assert_eq!(
        resumed.approved_plan_md.as_deref(),
        Some("Plan surviving restart")
    );

    // Give `implement` a moment to start, then abort mid-run.
    tokio::time::sleep(Duration::from_millis(40)).await;
    let aborted = runner2.abort_run(&run.id, Some("User cancelled")).unwrap();
    assert_eq!(aborted.status, "aborted");
    assert!(!db.has_blocking_workflow_run(&session_id).unwrap());

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn inline_verify_per_step_check_overrides_skip_and_dotnet_detection() {
    let dotnet_dir = std::env::temp_dir().join(format!("cockpit-dotnet-{}", new_id()));
    std::fs::create_dir_all(&dotnet_dir).unwrap();
    std::fs::write(dotnet_dir.join("App.csproj"), "<Project />").unwrap();
    assert_eq!(
        detect_workspace_check_command(&dotnet_dir).as_deref(),
        Some("dotnet test")
    );
    let _ = std::fs::remove_dir_all(&dotnet_dir);

    let def = WorkflowDefinition::parse_toml(
        r#"
id = "multi-check"
title = "Multi Check"

[[steps]]
kind = "skill"
id = "build_step"
title = "Build"
sandbox = "workspace_write"
prompt = "Build feature"
verify = "auto"

[[steps]]
kind = "skill"
id = "test_step"
title = "Test"
sandbox = "workspace_write"
prompt = "Add tests"
verify = "auto"
"#,
    )
    .unwrap();
    assert_eq!(def.steps.len(), 4);
    assert_eq!(def.steps[1].id(), "build_step_verify");
    assert_eq!(def.steps[3].id(), "test_step_verify");

    let (backend, _requests) = ScriptedBackend::new("codex", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx.send(TurnEvent::TextDelta { text: "ok".into() }).await;
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });

    let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

    let run = runner
        .start_custom_definition(
            def,
            StartWorkflowRequest {
                session_id,
                workflow_id: "multi-check".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Verify per-step controls".into(),
                check_commands: HashMap::from([(
                    "build_step_verify".into(),
                    "echo build-ok".into(),
                )]),
                skip_checks: vec!["test_step_verify".into()],
                ..Default::default()
            },
        )
        .unwrap();

    let finished = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    assert_eq!(finished.steps.len(), 4);
    assert_eq!(finished.steps[1].step_id, "build_step_verify");
    assert_eq!(finished.steps[1].status, "completed");
    assert_eq!(finished.steps[1].check_exit_code, Some(0));
    assert!(finished.steps[1]
        .check_output
        .as_deref()
        .unwrap()
        .contains("build-ok"));

    assert_eq!(finished.steps[3].step_id, "test_step_verify");
    assert_eq!(finished.steps[3].status, "skipped");
    assert_eq!(finished.steps[3].check_exit_code, None);

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn emits_sandbox_not_enforced_warning_and_displays_skill_without_slash_command() {
    let def = WorkflowDefinition::parse_toml(
        r#"
id = "ro-warn"
title = "Read Only Warn"

[[steps]]
kind = "skill"
id = "review"
title = "Review"
skill = "plan"
sandbox = "read_only"
"#,
    )
    .unwrap();

    let (backend, requests) = ScriptedBackend::with_readonly_sandbox("codex", false, |_i, _r| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx.send(TurnEvent::TextDelta { text: "looks good".into() }).await;
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });

    let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

    let run = runner
        .start_custom_definition(
            def,
            StartWorkflowRequest {
                session_id,
                workflow_id: "ro-warn".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Check changes".into(),
                ..Default::default()
            },
        )
        .unwrap();

    let finished = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    assert_eq!(finished.status, "completed");

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].user_text.contains("skill: plan"));
    assert!(!reqs[0].user_text.contains("\n/plan"));

    let warnings: Vec<String> = sink
        .turn_events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|env| match &env.event {
            TurnEvent::Warning { code, .. } => Some(code.clone()),
            _ => None,
        })
        .collect();
    assert!(warnings.iter().any(|c| c == "sandbox_not_enforced"));

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn autonomous_start_idempotency_and_checked_gate_revision_concurrency() {
    let (backend, requests) = ScriptedBackend::new("codex", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx.send(TurnEvent::TextDelta { text: "step output md".into() }).await;
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });

    let (db, _turns, runner, sink, tmp_ws, _session_id) = setup_harness(backend);
    let ws = db.list_workspaces().unwrap().into_iter().next().unwrap();

    let base_req = StartWorkflowRequest {
        workspace_id: Some(ws.id.clone()),
        workflow_id: "quick-change".into(),
        provider_id: "codex".into(),
        model_id: "gpt-5.3-codex".into(),
        user_goal: "Autonomous run".into(),
        approved_plan_md: Some("# Initial plan".into()),
        idempotency_key: Some("dispatch-42".into()),
        reasoning_effort: Some("medium".into()),
        ..Default::default()
    };

    let first = runner.start_run_idempotent(base_req.clone()).unwrap();
    assert!(!first.replayed);
    assert_eq!(first.run.approved_plan_md.as_deref(), Some("# Initial plan"));
    assert_eq!(first.run.reasoning_effort.as_deref(), Some("medium"));

    // Identical idempotency_key replays without launching a second run.
    let replay = runner.start_run_idempotent(base_req.clone()).unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.run.id, first.run.id);

    // Mismatched payload with same key returns IdempotencyConflict.
    let mut conflicting = base_req;
    conflicting.user_goal = "Different goal".into();
    assert!(matches!(
        runner.start_run_idempotent(conflicting),
        Err(WorkflowError::IdempotencyConflict(_))
    ));

    // Wait for Gate 1 and verify list_open_gates + assistant_output_md hydration.
    let at_gate = wait_for_run_status(&db, &sink, &first.run.id, "awaiting_decision").await;
    assert_eq!(at_gate.steps[0].assistant_output_md.as_deref(), Some("step output md"));
    let open = db.list_open_gates().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].run_id, first.run.id);
    assert_eq!(open[0].gate_revision, 1);

    // Empty revise note returns InvalidGateAnswer (422).
    assert!(matches!(
        runner.decide_gate_checked(
            &first.run.id,
            &open[0].gate_id,
            1,
            GateDecision::Revise { note: "   ".into() },
        ),
        Err(WorkflowError::InvalidGateAnswer(_))
    ));

    // Stale gate_revision returns GateConflict (409) with authoritative run.
    assert!(matches!(
        runner.decide_gate_checked(
            &first.run.id,
            &open[0].gate_id,
            99,
            GateDecision::Approve { note: None },
        ),
        Err(WorkflowError::GateConflict { .. })
    ));

    // Correct revision succeeds and increments gate_revision; second attempt returns GateConflict.
    let approved = runner
        .decide_gate_checked(
            &first.run.id,
            &open[0].gate_id,
            1,
            GateDecision::Approve { note: None },
        )
        .unwrap();
    let resolved_gate = approved.steps.iter().find(|s| s.id == open[0].gate_id).unwrap();
    assert_eq!(resolved_gate.gate_revision, 2);
    assert!(matches!(
        runner.decide_gate_checked(
            &first.run.id,
            &open[0].gate_id,
            1,
            GateDecision::Approve { note: None },
        ),
        Err(WorkflowError::GateConflict { .. })
    ));

    // Wait for next step and verify reasoning_effort ("medium") survived Gate 1!
    wait_for_run_status(&db, &sink, &first.run.id, "awaiting_decision").await;
    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].reasoning_effort.as_deref(), Some("medium"));
    assert_eq!(reqs[1].reasoning_effort.as_deref(), Some("medium"));

    let _ = std::fs::remove_dir_all(&tmp_ws);
}
