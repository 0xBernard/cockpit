use super::{skills::resolve_skill_markdown, *};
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

mod correctness;
mod error_reporting;
#[cfg(target_os = "macos")]
mod guarded_cli;
mod model_policy;
mod provider_roles;
mod review_fallback;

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
    fn validate_model(&self, id: &str) -> Result<(), String> {
        if id == "retired-catalog-alias" {
            return Err("model_policy: blocked catalog alias".into());
        }
        crate::model_policy::validate_explicit_selection(&self.id.0, id)
    }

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
            sandbox: Default::default(),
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
        (
            "plan",
            "Draft a read-only plan.",
            "Draft a plan without editing files.",
        ),
        (
            "implement",
            "Apply approved edits.",
            "Implement the approved plan.",
        ),
        ("review", "Audit the diff.", "Review the workspace diff."),
        (
            "pr-description",
            "Write PR summary.",
            "Draft a PR description only.",
        ),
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
    setup_harness_with_guard(backend, None, None)
}

fn setup_harness_with_guard(
    backend: Arc<dyn Backend>,
    guard: Option<&Path>,
    second_backend: Option<Arc<dyn Backend>>,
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
    if let Some(second) = second_backend {
        reg.register(second);
    }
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
    if let Some(path) = guard {
        base_cfg
            .workspace_defaults
            .env
            .insert("WORKFLOW_REVIEW_GUARD".into(), path.display().to_string());
    }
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
                for input in [20, 120] {
                    let _ = tx
                        .send(TurnEvent::UsageReport {
                            input: Some(input),
                            output: Some(42),
                            cache_read: Some(9),
                            cache_write: None,
                            reasoning: None,
                            raw_json: None,
                        })
                        .await;
                }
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
    // Multiple reports for the plan should not duplicate the step or leak into the gate.
    assert_eq!(at_gate1.steps.len(), 2);
    let plan = &at_gate1.steps[0];
    assert_eq!(plan.assistant_provider_id.as_deref(), Some("codex"));
    assert_eq!(plan.assistant_model_id.as_deref(), Some("gpt-5.3-codex"));
    assert_eq!(plan.usage.as_ref().unwrap().input_tokens, Some(120));
    assert_eq!(plan.usage.as_ref().unwrap().output_tokens, Some(42));
    assert!(at_gate1.steps[1].usage.is_none());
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
    assert_eq!(
        at_gate2.approved_plan_md.as_deref(),
        Some("Revised plan v2")
    );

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
async fn aborting_interrupted_history_leaves_a_new_turn_in_the_same_session_running() {
    let (ready, mut turns_started) = tokio::sync::mpsc::unbounded_channel();
    let (backend, _) = ScriptedBackend::new("codex", move |_, _| {
        let (handle, output, cancelled) = TurnHandle::channel(8);
        ready.send((output, cancelled)).unwrap();
        Box::pin(async move { Ok(handle) })
    });
    let (db, turns, runner, _, tmp_ws, session_id) = setup_harness(backend.clone());
    let workspace = db.list_workspaces().unwrap().remove(0);
    let def = WorkflowDefinition::parse_toml(TEST_QUICK_CHANGE_TOML).unwrap();
    let old = db
        .create_workflow_run(
            &session_id,
            &workspace.id,
            &def.id,
            &def.title,
            &serde_json::to_string(&def).unwrap(),
            "sha",
            "Earlier workflow",
        )
        .unwrap();
    assert_eq!(db.recover_interrupted_workflow_runs().unwrap(), 1);
    assert!(!db.has_blocking_workflow_run(&session_id).unwrap());

    let chat = turns
        .start_turn(
            backend,
            crate::TurnInput::new(
                &session_id,
                "codex",
                "codex_cli",
                "m",
                Mode::Work,
                "New chat",
            ),
        )
        .unwrap();
    let (output, cancelled) = tokio::time::timeout(Duration::from_secs(2), turns_started.recv())
        .await
        .unwrap()
        .unwrap();
    let aborted = runner.abort_run(&old.id, Some("Discard old run")).unwrap();
    assert_eq!(aborted.status, "aborted");
    assert!(
        !*cancelled.borrow(),
        "aborting history cancelled a new chat"
    );
    output
        .send(TurnEvent::TurnComplete {
            stop_reason: Some("end_turn".into()),
        })
        .await
        .unwrap();
    assert_eq!(
        chat.completion.await.unwrap().status,
        crate::TurnFinalStatus::Completed
    );
    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn restart_at_gate_recovers_and_cancel_mid_run_aborts_cleanly() {
    let started = Arc::new(Notify::new());
    let cancelled = Arc::new(Notify::new());
    let started_signal = started.clone();
    let cancelled_signal = cancelled.clone();
    let (backend, _requests) = ScriptedBackend::new("codex", move |idx, _req| {
        let started = started_signal.clone();
        let cancelled = cancelled_signal.clone();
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
                    started.notify_one();
                    let _ = cancel_rx.changed().await;
                    if *cancel_rx.borrow() {
                        cancelled.notify_one();
                    }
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
    // Restart with the same skill directory as the original runner.
    let mut cfg2 = Config::default_providers();
    cfg2.skill_dirs
        .push(tmp_ws.parent().unwrap().join("external-skills"));
    let cfg2 = Arc::new(RwLock::new(cfg2));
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

    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("implement must start");
    let aborted = runner2.abort_run(&run.id, Some("User cancelled")).unwrap();
    assert_eq!(aborted.status, "aborted");
    tokio::time::timeout(Duration::from_secs(2), cancelled.notified())
        .await
        .expect("aborting the active run must reach its provider");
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
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "looks good".into(),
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
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "step output md".into(),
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
        codex_standard_speed: true,
        codex_fast_until: serde_json::from_value(serde_json::json!("2099-01-01T00:00:00Z"))
            .unwrap(),
        ..Default::default()
    };

    let first = runner.start_run_idempotent(base_req.clone()).unwrap();
    assert!(!first.replayed);
    assert_eq!(
        first.run.approved_plan_md.as_deref(),
        Some("# Initial plan")
    );
    assert_eq!(first.run.reasoning_effort.as_deref(), Some("medium"));

    // Identical idempotency_key replays without launching a second run.
    let replay = runner.start_run_idempotent(base_req.clone()).unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.run.id, first.run.id);
    {
        let events = sink.workflow_events.lock().unwrap();
        assert!(matches!(
            events.first(),
            Some(WorkflowEvent::SessionCreated { session }) if session.id == first.run.session_id
        ));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, WorkflowEvent::SessionCreated { .. }))
                .count(),
            1
        );
    }

    let deadline = base_req.codex_fast_until;
    let mut changed_standard = base_req.clone();
    changed_standard.codex_standard_speed = false;
    assert!(matches!(
        runner.start_run_idempotent(changed_standard),
        Err(WorkflowError::IdempotencyConflict(_))
    ));
    let mut changed_speed = base_req.clone();
    changed_speed.codex_fast_until = None;
    assert!(matches!(
        runner.start_run_idempotent(changed_speed),
        Err(WorkflowError::IdempotencyConflict(_))
    ));
    // Mismatched payload with same key returns IdempotencyConflict.
    let mut conflicting = base_req;
    conflicting.user_goal = "Different goal".into();
    assert!(matches!(
        runner.start_run_idempotent(conflicting),
        Err(WorkflowError::IdempotencyConflict(_))
    ));

    // Wait for Gate 1 and verify list_open_gates + assistant_output_md hydration.
    let at_gate = wait_for_run_status(&db, &sink, &first.run.id, "awaiting_decision").await;
    assert_eq!(
        at_gate.steps[0].assistant_output_md.as_deref(),
        Some("step output md")
    );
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
    let resolved_gate = approved
        .steps
        .iter()
        .find(|s| s.id == open[0].gate_id)
        .unwrap();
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
    assert_eq!(reqs[0].codex_fast_until, deadline);
    assert_eq!(reqs[1].codex_fast_until, deadline);
    assert!(reqs.iter().all(|req| req.codex_standard_speed));

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

fn write_test_script(dir: &Path, name: &str, win_body: &str, unix_body: &str) -> String {
    #[cfg(windows)]
    {
        let _ = unix_body;
        let path = dir.join(format!("{name}.cmd"));
        std::fs::write(&path, format!("@echo off\r\n{win_body}\r\n")).unwrap();
        format!("\"{}\"", path.display())
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = win_body;
        let path = dir.join(format!("{name}.sh"));
        std::fs::write(&path, format!("#!/bin/sh\n{unix_body}\n")).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        format!("\"{}\"", path.display())
    }
}

#[test]
fn extract_and_validate_output_covers_raw_fenced_and_schema_errors() {
    let triage_spec = OutputSpec {
        file: "verdicts.json".into(),
        schema: OutputSchema::TriageItems,
    };
    let raw_ok = r#"{"items":[{"id":"t1","title":"Check null","default":"fix"}]}"#;
    assert!(extract_and_validate_output(raw_ok, &triage_spec).is_ok());

    let fenced_ok = "Here are my findings:\n```json\n{\"items\":[{\"id\":\"t1\",\"title\":\"Use helper\"}]}\n```\nDone!";
    let out = extract_and_validate_output(fenced_ok, &triage_spec).unwrap();
    assert!(out.contains("\"Use helper\""));

    // Duplicate IDs rejected.
    let dup_ids = r#"{"items":[{"id":"t1","title":"A"},{"id":"t1","title":"B"}]}"#;
    assert!(extract_and_validate_output(dup_ids, &triage_spec)
        .unwrap_err()
        .contains("Duplicate"));

    // Missing JSON rejected.
    assert!(extract_and_validate_output("Just prose, no JSON.", &triage_spec).is_err());

    // Findings invalid severity rejected.
    let findings_spec = OutputSpec {
        file: "findings.json".into(),
        schema: OutputSchema::Findings,
    };
    let bad_sev = r#"{"items":[{"id":"f1","severity":"URGENT","title":"Oops"}]}"#;
    assert!(extract_and_validate_output(bad_sev, &findings_spec)
        .unwrap_err()
        .contains("severity"));

    // PickOptions default must match an option ID.
    let pick_spec = OutputSpec {
        file: "opts.json".into(),
        schema: OutputSchema::PickOptions,
    };
    let bad_default = r#"{"options":[{"id":"a","label":"Option A"}],"default":"missing"}"#;
    assert!(extract_and_validate_output(bad_default, &pick_spec)
        .unwrap_err()
        .contains("default"));
}

#[tokio::test]
async fn skill_output_validation_retries_once_then_succeeds_and_escalates_on_second_failure() {
    // Case 1: Bad output on attempt 1 -> auto-retry -> valid fenced JSON on attempt 2 -> completes!
    let (backend_ok, reqs_ok) = ScriptedBackend::new("codex", |idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            let reply = if idx == 0 {
                "Sorry, forgot the JSON block!"
            } else {
                "Retried:\n```json\n{\"items\":[{\"id\":\"c1\",\"title\":\"Fix bug\",\"default\":\"fix\"}]}\n```"
            };
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::SessionBound {
                        provider_session_id: "ro_sid".into(),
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
    let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend_ok);
    let def = WorkflowDefinition::parse_toml(
        r#"
id = "out-retry"
title = "Output Retry"

[[steps]]
kind = "skill"
id = "validate"
title = "Validate"
sandbox = "read_only"
prompt = "Produce triage items"
output = { file = "verdicts.json", schema = "triage_items" }
"#,
    )
    .unwrap();

    let run = runner
        .start_custom_definition(
            def.clone(),
            StartWorkflowRequest {
                session_id,
                workflow_id: "out-retry".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Validate threads".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let finished = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    assert_eq!(finished.steps.len(), 2);
    assert_eq!(finished.steps[0].status, "failed");
    assert_eq!(finished.steps[1].status, "completed");
    let run_dir = PathBuf::from(finished.run_dir.unwrap());
    let persisted =
        std::fs::read_to_string(run_dir.join("steps/validate/latest/verdicts.json")).unwrap();
    assert!(persisted.contains("\"Fix bug\""));
    let captured_reqs = reqs_ok.lock().unwrap();
    assert_eq!(captured_reqs.len(), 2);
    assert!(captured_reqs[1]
        .context_delta
        .as_deref()
        .unwrap()
        .contains("output_schema_validation_failed"));
    assert_eq!(
        captured_reqs[1].provider_session_id.as_deref(),
        Some("ro_sid")
    );
    let _ = std::fs::remove_dir_all(&tmp_ws);

    // Case 2: Both attempts fail -> parks at `{id}_output_escalation` gate!
    let (backend_fail, _) = ScriptedBackend::new("codex", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "still no json".into(),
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
    let (db2, _turns2, runner2, sink2, tmp_ws2, session_id2) = setup_harness(backend_fail);
    let run2 = runner2
        .start_custom_definition(
            def,
            StartWorkflowRequest {
                session_id: session_id2,
                workflow_id: "out-retry".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Trigger escalation".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let esc = wait_for_run_status(&db2, &sink2, &run2.id, "awaiting_decision").await;
    let last = esc.steps.last().unwrap();
    assert!(last.is_escalation);
    assert_eq!(last.step_id, "validate_output_escalation");
    assert!(last
        .check_output
        .as_deref()
        .unwrap()
        .contains("still no json"));
    let _ = std::fs::remove_dir_all(&tmp_ws2);
}

#[tokio::test]
async fn script_step_exports_env_checks_required_artifacts_and_handles_timeouts() {
    let (backend, _) = ScriptedBackend::new("codex", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(4);
            let _ = tx
                .send(TurnEvent::TurnComplete {
                    stop_reason: Some("end_turn".into()),
                })
                .await;
            Ok(handle)
        })
    });
    let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

    // 1. Script writes env vars into $COCKPIT_OUT/env.txt and captures stdout as out.json.
    let ok_cmd = write_test_script(
        &tmp_ws,
        "emit_artifacts",
        "echo %COCKPIT_RUN_ID%:%COCKPIT_STEP_ID%:%COCKPIT_ATTEMPT% > \"%COCKPIT_OUT%\\env.txt\"\r\necho {\"ok\":true}",
        "printf '%s:%s:%s\\n' \"$COCKPIT_RUN_ID\" \"$COCKPIT_STEP_ID\" \"$COCKPIT_ATTEMPT\" > \"$COCKPIT_OUT/env.txt\"\nprintf '{\"ok\":true}\\n'",
    );
    let ok_def = WorkflowDefinition {
        max_auto_repairs: None,
        review_fallback: None,
        id: "script-ok".into(),
        title: "Script OK".into(),
        description: String::new(),
        trigger: None,
        on_failure: None,
        worktree: None,
        steps: vec![WorkflowStepDef::Script {
            id: "fetch".into(),
            title: "Fetch".into(),
            command: ok_cmd,
            timeout_secs: 30,
            side_effecting: false,
            capture_stdout_as: Some("out.json".into()),
            output: Some(OutputSpec {
                file: "out.json".into(),
                schema: OutputSchema::JsonObject,
            }),
            required_artifacts: vec!["env.txt".into(), "out.json".into()],
            revise_to: None,
        }],
    };
    let run = runner
        .start_custom_definition(
            ok_def,
            StartWorkflowRequest {
                session_id: session_id.clone(),
                workflow_id: "script-ok".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Run script".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let done = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    let run_dir = PathBuf::from(done.run_dir.unwrap());
    let env_txt = std::fs::read_to_string(run_dir.join("steps/fetch/latest/env.txt")).unwrap();
    assert!(env_txt.contains(&format!("{}:fetch:1", run.id)));
    let out_json = std::fs::read_to_string(run_dir.join("steps/fetch/latest/out.json")).unwrap();
    assert!(out_json.contains("\"ok\":true"));

    // 2. Exit-0 script that forgets a required artifact must FAIL verification & park at escalation!
    let missing_art_def = WorkflowDefinition {
        max_auto_repairs: None,
        review_fallback: None,
        id: "script-missing-art".into(),
        title: "Missing Artifact".into(),
        description: String::new(),
        trigger: None,
        on_failure: None,
        worktree: None,
        steps: vec![WorkflowStepDef::Script {
            id: "noop".into(),
            title: "Noop Exit 0".into(),
            command: "exit 0".into(),
            timeout_secs: 30,
            side_effecting: false,
            capture_stdout_as: None,
            output: None,
            required_artifacts: vec!["must_exist.json".into()],
            revise_to: None,
        }],
    };
    let run2 = runner
        .start_custom_definition(
            missing_art_def,
            StartWorkflowRequest {
                session_id: session_id.clone(),
                workflow_id: "script-missing-art".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Verify missing artifact fails".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let esc = wait_for_run_status(&db, &sink, &run2.id, "awaiting_decision").await;
    assert!(esc.steps.last().unwrap().is_escalation);
    assert!(esc
        .steps
        .last()
        .unwrap()
        .check_output
        .as_deref()
        .unwrap()
        .contains("must_exist.json"));
    runner.abort_run(&run2.id, None).unwrap();

    // 3. Timeout kills slow script and parks at escalation gate.
    let slow_cmd = write_test_script(
        &tmp_ws,
        "slow_script",
        "ping -n 6 127.0.0.1 >nul",
        "sleep 5",
    );
    let timeout_def = WorkflowDefinition {
        max_auto_repairs: None,
        review_fallback: None,
        id: "script-timeout".into(),
        title: "Script Timeout".into(),
        description: String::new(),
        trigger: None,
        on_failure: None,
        worktree: None,
        steps: vec![WorkflowStepDef::Script {
            id: "hang".into(),
            title: "Hang".into(),
            command: slow_cmd,
            timeout_secs: 1,
            side_effecting: false,
            capture_stdout_as: None,
            output: None,
            required_artifacts: Vec::new(),
            revise_to: None,
        }],
    };
    let run3 = runner
        .start_custom_definition(
            timeout_def,
            StartWorkflowRequest {
                session_id,
                workflow_id: "script-timeout".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Timeout test".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let esc_to = wait_for_run_status(&db, &sink, &run3.id, "awaiting_decision").await;
    assert!(esc_to
        .steps
        .last()
        .unwrap()
        .check_output
        .as_deref()
        .unwrap()
        .contains("timed out"));

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn count_step_loops_to_fix_step_and_escalates_to_triage_list_after_budget() {
    // 2 rounds with MAJOR finding -> auto-fix loop -> still 1 MAJOR finding -> escalates to triage_list!
    let (backend, requests) = ScriptedBackend::new("codex", |idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            // idx 0: implement, idx 1: review #1 (1 MAJOR + 1 NIT), idx 2: fix #1, idx 3: review #2 (still 1 MAJOR)
            let reply = match idx {
                0 => "Initial implementation complete.",
                1 => {
                    r#"{"items":[{"id":"f1","severity":"MAJOR","file":"src/lib.rs","line":10,"title":"Unchecked unwrap"},{"id":"f2","severity":"NIT","title":"Rename var"}]}"#
                }
                2 => "Attempted fix.",
                _ => {
                    r#"{"items":[{"id":"f1","severity":"MAJOR","file":"src/lib.rs","line":10,"title":"Unchecked unwrap still present"}]}"#
                }
            };
            tokio::spawn(async move {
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
    let def = WorkflowDefinition::parse_toml(
        r#"
id = "review-loop"
title = "Review Loop"

[[steps]]
kind = "skill"
id = "fix"
title = "Implement / Fix"
sandbox = "workspace_write"
prompt = "Implement or fix issues."

[[steps]]
kind = "skill"
id = "review"
title = "Review"
sandbox = "read_only"
fresh_context = true
prompt = "Review diff"
output = { file = "findings.json", schema = "findings" }

[[steps]]
kind = "count"
id = "review_clean"
title = "Zero CRITICAL/MAJOR/MINOR findings"
source_step = "review"
file = "findings.json"
items_field = "items"
filter = { field = "severity", in = ["CRITICAL", "MAJOR", "MINOR"] }
max_count = 0
max_auto_fix_attempts = 1
fix_step = "fix"
"#,
    )
    .unwrap();

    let run = runner
        .start_custom_definition(
            def,
            StartWorkflowRequest {
                session_id,
                workflow_id: "review-loop".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Clean review".into(),
                ..Default::default()
            },
        )
        .unwrap();

    let esc = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    let gate = esc.steps.last().unwrap();
    assert!(gate.is_escalation);
    assert_eq!(gate.gate_form.as_deref(), Some("triage_list"));
    let payload: GatePayload =
        serde_json::from_str(gate.gate_payload_json.as_deref().unwrap()).unwrap();
    assert_eq!(payload.choices, vec!["fix", "ignore"]);
    assert_eq!(payload.items.len(), 1);
    assert!(payload.items[0].title.contains("[MAJOR]"));

    // Verify auto-fix turn received `<count_rule_failed>` with the MAJOR finding (and NOT the NIT).
    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 4);
    let fix_delta = reqs[2].context_delta.as_deref().unwrap();
    assert!(fix_delta.contains("<count_rule_failed"));
    assert!(fix_delta.contains("Unchecked unwrap"));
    assert!(!fix_delta.contains("Rename var"));

    // Answering the escalated triage_list gate with invalid choice fails validation (422).
    assert!(matches!(
        runner.decide_gate_with_answer(
            &run.id,
            &gate.id,
            1,
            GateAnswer {
                action: "approve".into(),
                note: None,
                choice: None,
                drafts: None,
                items: Some(vec![GateTriageAnswer {
                    id: "f1".into(),
                    choice: "bogus".into(),
                    note: None,
                }]),
            },
        ),
        Err(WorkflowError::InvalidGateAnswer(_))
    ));

    // Valid answer completes the run and writes decision.json!
    let done = runner
        .decide_gate_with_answer(
            &run.id,
            &gate.id,
            1,
            GateAnswer {
                action: "approve".into(),
                note: None,
                choice: None,
                drafts: None,
                items: Some(vec![GateTriageAnswer {
                    id: "f1".into(),
                    choice: "ignore".into(),
                    note: Some("acceptable in test".into()),
                }]),
            },
        )
        .unwrap();
    assert_eq!(done.status, "completed");

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn typed_gates_validate_422_write_decision_json_and_support_skip_when() {
    let (backend, requests) = ScriptedBackend::new("codex", |idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            let reply = match idx {
                0 => {
                    r#"{"options":[{"id":"opt_a","label":"Option A"},{"id":"opt_b","label":"Option B"}],"default":"opt_b"}"#
                }
                1 => r#"{"drafts":[{"id":"d1","title":"Reply 1","text":"Original text"}]}"#,
                _ => "Used decision.json and trigger.json!",
            };
            tokio::spawn(async move {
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
    let def = WorkflowDefinition::parse_toml(
        r#"
id = "typed-gates"
title = "Typed Gates"

[[steps]]
kind = "skill"
id = "propose"
title = "Propose Options"
sandbox = "read_only"
prompt = "Propose options"
output = { file = "options.json", schema = "pick_options" }

[[steps]]
kind = "gate"
id = "choose"
title = "Choose One"
form = "pick_one"
items_from = "propose/options.json"
skip_when = { source = "trigger.json", field = "questions_mode", equals = "auto" }

[[steps]]
kind = "skill"
id = "draft"
title = "Draft Replies"
sandbox = "read_only"
inputs = ["trigger.json", "choose/decision.json"]
prompt = "Draft replies"
output = { file = "drafts.json", schema = "edit_drafts" }

[[steps]]
kind = "gate"
id = "approve_drafts"
title = "Edit Drafts"
form = "edit_text"
items_from = "draft/drafts.json"
revise_to = "draft"

[[steps]]
kind = "skill"
id = "consume"
title = "Consume Decision"
sandbox = "read_only"
inputs = ["approve_drafts/decision.json"]
prompt = "Finish"
"#,
    )
    .unwrap();

    // Start with trigger payload `questions_mode = "auto"` -> `choose` gate auto-skips!
    let run = runner
        .start_custom_definition(
            def,
            StartWorkflowRequest {
                session_id,
                workflow_id: "typed-gates".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Test typed gates".into(),
                trigger_payload_json: Some(r#"{"questions_mode":"auto","pr":42}"#.into()),
                ..Default::default()
            },
        )
        .unwrap();

    // Should auto-skip `choose` (picking default `opt_b`) and pause at `approve_drafts` (`edit_text`)!
    let at_edit = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    let skipped_gate = at_edit
        .steps
        .iter()
        .find(|s| s.step_id == "choose")
        .unwrap();
    assert_eq!(skipped_gate.status, "skipped");
    let run_dir = PathBuf::from(at_edit.run_dir.clone().unwrap());
    let choose_dec =
        std::fs::read_to_string(run_dir.join("steps/choose/latest/decision.json")).unwrap();
    assert!(choose_dec.contains("\"auto_skipped\": true"));
    assert!(choose_dec.contains("\"choice\": \"opt_b\""));

    // Verify `draft` step received both `trigger.json` and `choose/decision.json` via `inputs`.
    {
        let reqs = requests.lock().unwrap();
        let draft_delta = reqs[1].context_delta.as_deref().unwrap();
        assert!(draft_delta.contains("<cockpit_step_input path=\"trigger.json\">"));
        assert!(draft_delta.contains("\"pr\":42"));
        assert!(draft_delta.contains("<cockpit_step_input path=\"choose/decision.json\">"));
        assert!(draft_delta.contains("\"opt_b\""));
    }

    let edit_gate = at_edit.steps.last().unwrap();
    assert_eq!(edit_gate.step_id, "approve_drafts");
    assert_eq!(edit_gate.gate_form.as_deref(), Some("edit_text"));

    // Missing draft ID returns 422 InvalidGateAnswer.
    assert!(matches!(
        runner.decide_gate_with_answer(
            &run.id,
            &edit_gate.id,
            1,
            GateAnswer {
                action: "approve".into(),
                note: None,
                choice: None,
                drafts: Some(vec![]),
                items: None,
            },
        ),
        Err(WorkflowError::InvalidGateAnswer(_))
    ));

    // Unknown draft ID returns 422 InvalidGateAnswer.
    assert!(matches!(
        runner.decide_gate_with_answer(
            &run.id,
            &edit_gate.id,
            1,
            GateAnswer {
                action: "approve".into(),
                note: None,
                choice: None,
                drafts: Some(vec![GateDraftAnswer {
                    id: "unknown".into(),
                    text: "x".into(),
                }]),
                items: None,
            },
        ),
        Err(WorkflowError::InvalidGateAnswer(_))
    ));

    // Exact edited draft persists byte-for-byte in decision.json and feeds `consume` step!
    runner
        .decide_gate_with_answer(
            &run.id,
            &edit_gate.id,
            1,
            GateAnswer {
                action: "approve".into(),
                note: None,
                choice: None,
                drafts: Some(vec![GateDraftAnswer {
                    id: "d1".into(),
                    text: "Edited reply byte-for-byte!".into(),
                }]),
                items: None,
            },
        )
        .unwrap();

    let finished = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    assert_eq!(finished.status, "completed");
    let edit_dec =
        std::fs::read_to_string(run_dir.join("steps/approve_drafts/latest/decision.json")).unwrap();
    assert!(edit_dec.contains("Edited reply byte-for-byte!"));
    let reqs = requests.lock().unwrap();
    assert!(reqs[2]
        .context_delta
        .as_deref()
        .unwrap()
        .contains("Edited reply byte-for-byte!"));

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn unknown_crash_recovery_requires_explicit_confirm_unknown_on_resume() {
    let (backend, _) = ScriptedBackend::new("codex", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(4);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "resumed".into(),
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
    let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);
    let ws = db.list_workspaces().unwrap().into_iter().next().unwrap();

    let def = WorkflowDefinition::parse_toml(
        r#"
id = "side-fx"
title = "Side Effecting"

[[steps]]
kind = "script"
id = "push"
title = "Push"
command = "exit 0"
side_effecting = true
"#,
    )
    .unwrap();
    let def_json = serde_json::to_string(&def).unwrap();
    let run = db
        .create_workflow_run(
            &session_id,
            &ws.id,
            &def.id,
            &def.title,
            &def_json,
            "sha",
            "Push",
        )
        .unwrap();
    let _step = db
        .create_workflow_step_run_full(
            &run.id,
            &session_id,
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

    assert_eq!(db.recover_interrupted_workflow_runs().unwrap(), 1);
    assert_eq!(
        db.get_workflow_run(&run.id).unwrap().unwrap().status,
        "unknown"
    );

    // Resume without confirm_unknown MUST fail with UnknownRequiresConfirmation!
    assert!(matches!(
        runner.resume_run(&run.id, false),
        Err(WorkflowError::UnknownRequiresConfirmation { .. })
    ));

    // Resume WITH confirm_unknown = true succeeds and finishes the run!
    let resumed = runner.resume_run(&run.id, true).unwrap();
    assert_eq!(resumed.status, "running");
    let done = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    assert_eq!(done.status, "completed");

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[tokio::test]
async fn trigger_evaluator_enforces_noop_dedupe_caps_watermarks_and_routed_triggers() {
    let (backend, _) = ScriptedBackend::new("codex", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "handled".into(),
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
    let (db, turns, _runner, sink, tmp_ws, _session_id) = setup_harness(backend.clone());
    let root = tmp_ws.parent().unwrap().to_path_buf();
    let wf_dir = root.join("workflows-trig");
    let triggers_dir = wf_dir.join("triggers");
    std::fs::create_dir_all(&triggers_dir).unwrap();

    // JSON payload file swapped between ticks so trigger script stays simple and cross-platform.
    let out_file = tmp_ws.join("trigger_out.json");
    let trigger_cmd = write_test_script(
        &tmp_ws,
        "emit_trigger",
        &format!("type \"{}\"", out_file.display()),
        &format!("cat \"{}\"", out_file.display()),
    );

    // Inline triggered workflow with gated step + max_runs_per_window = 2.
    let wf_toml = format!(
        r#"
id = "pr-watch"
title = "PR Watch"

[trigger]
kind = "script"
command = {cmd}
every_minutes = 5
workspace_path = {ws}
provider = "codex"
model = "gpt-5.3-codex"
max_concurrent_runs = 1
max_runs_per_window = 2
window_hours = 24
enabled = true

[[steps]]
kind = "skill"
id = "validate"
title = "Validate"
sandbox = "read_only"
prompt = "Validate"

[[steps]]
kind = "gate"
id = "approve"
title = "Approve"
revise_to = "validate"
"#,
        cmd = serde_json::to_string(&trigger_cmd).unwrap(),
        ws = serde_json::to_string(&tmp_ws.display().to_string()).unwrap(),
    );
    std::fs::write(wf_dir.join("pr-watch.toml"), wf_toml).unwrap();

    // Standalone routed trigger targeting `pr-watch` via `allowed_workflows`.
    let routed_toml = format!(
        r#"
id = "unified-poller"
title = "Unified Poller"

[trigger]
kind = "script"
command = {cmd}
every_minutes = 5
workspace_path = {ws}
provider = "codex"
model = "gpt-5.3-codex"
allowed_workflows = ["pr-watch"]
max_concurrent_runs = 1
enabled = true
"#,
        cmd = serde_json::to_string(&trigger_cmd).unwrap(),
        ws = serde_json::to_string(&tmp_ws.display().to_string()).unwrap(),
    );
    std::fs::write(triggers_dir.join("unified.toml"), routed_toml).unwrap();

    let cfg = Arc::new(RwLock::new(Config::default_providers()));
    let mut reg = BackendRegistry::new();
    reg.register(backend);
    let runner = PipelineRunner::new(
        db.clone(),
        turns,
        cfg.clone(),
        Arc::new(RwLock::new(reg)),
        root.clone(),
        Some(wf_dir),
    )
    .with_data_dir(root.join("data"))
    .with_event_sink(sink.clone());

    // Standalone trigger does NOT pollute list_available workflows!
    assert_eq!(runner.list_available().len(), 1);
    assert_eq!(runner.list_triggers().len(), 2);

    // 1. {"fire": false} creates zero runs and updates last_checked_at.
    std::fs::write(&out_file, r#"{"fire": false}"#).unwrap();
    let t0 = runner.tick_trigger("pr-watch").await.unwrap();
    assert!(t0.fired_run_ids.is_empty());
    assert!(t0.error.is_none());
    assert!(db.list_workflow_runs().unwrap().is_empty());

    let current_count = || {
        runner
            .list_trigger_summaries()
            .into_iter()
            .find(|t| t.trigger_id == "pr-watch")
            .unwrap()
            .window_counts["pr-watch"]
    };
    assert_eq!(current_count(), Some(0));

    // 2. {"fire": true, "dedupe_key": "pr:1"} launches 1 run and writes trigger.json.
    std::fs::write(
        &out_file,
        r#"{"fire": true, "dedupe_key": "pr:1", "watermark": {"comment_id": 10}, "user_goal": "Handle PR 1", "payload": {"pr": 1}}"#,
    )
    .unwrap();
    let t1 = runner.tick_trigger("pr-watch").await.unwrap();
    assert_eq!(t1.fired_run_ids.len(), 1);
    let run1_id = t1.fired_run_ids[0].clone();
    let at_gate = wait_for_run_status(&db, &sink, &run1_id, "awaiting_decision").await;
    let trigger_json_path = PathBuf::from(at_gate.run_dir.unwrap()).join("trigger.json");
    assert!(std::fs::read_to_string(&trigger_json_path)
        .unwrap()
        .contains("\"pr\": 1"));

    // 3. Second tick while active skips cleanly without advancing watermark!
    std::fs::write(
        &out_file,
        r#"{"fire": true, "dedupe_key": "pr:1", "watermark": {"comment_id": 11}, "user_goal": "Handle PR 1 again"}"#,
    )
    .unwrap();
    let t2 = runner.tick_trigger("pr-watch").await.unwrap();
    assert!(t2.fired_run_ids.is_empty());
    assert!(t2
        .skipped_reasons
        .iter()
        .any(|s| s.contains("dedupe_active")));
    let st_before = db
        .list_trigger_states(Some("pr-watch"))
        .unwrap()
        .into_iter()
        .find(|s| s.dedupe_key == "pr:1")
        .unwrap();
    assert!(st_before.watermark_json.as_deref().unwrap().contains("10"));

    // A refused resume must leave the same gate available, even when the policy
    // was added after the run started. No new step or revision may be consumed.
    cfg.write().unwrap().trigger_resume_checks.insert(
        "pr-watch".into(),
        "echo private-test-output && exit 9".into(),
    );
    for decision in [
        GateDecision::Approve { note: None },
        GateDecision::Revise {
            note: "Fix all".into(),
        },
    ] {
        let err = runner.decide_gate(&run1_id, decision).unwrap_err();
        assert!(matches!(err, WorkflowError::InvalidState(_)));
        assert!(!err.to_string().contains("private-test-output"));
        assert_eq!(
            db.get_workflow_run(&run1_id).unwrap().unwrap().steps,
            at_gate.steps
        );
    }
    let allow = write_test_script(
        &tmp_ws,
        "check_lease",
        r#"if not exist "%COCKPIT_TRIGGER_JSON%" exit /b 3"#,
        r#"test -s "$COCKPIT_TRIGGER_JSON" && test -n "$COCKPIT_RUN_ID""#,
    );
    cfg.write()
        .unwrap()
        .trigger_resume_checks
        .insert("pr-watch".into(), allow);
    std::fs::write(&trigger_json_path, "{}").unwrap();
    assert!(runner
        .decide_gate(&run1_id, GateDecision::Approve { note: None })
        .is_err());
    std::fs::write(
        &trigger_json_path,
        at_gate.trigger_payload_json.as_deref().unwrap(),
    )
    .unwrap();

    // 4. Complete run1 -> tick with new watermark launches run2!
    runner
        .decide_gate(&run1_id, GateDecision::Approve { note: None })
        .unwrap();
    wait_for_run_status(&db, &sink, &run1_id, "completed").await;
    cfg.write().unwrap().trigger_resume_checks.clear();

    let t3 = runner.tick_trigger("pr-watch").await.unwrap();
    assert_eq!(t3.fired_run_ids.len(), 1);
    let run2_id = t3.fired_run_ids[0].clone();
    wait_for_run_status(&db, &sink, &run2_id, "awaiting_decision").await;
    runner
        .decide_gate(&run2_id, GateDecision::Approve { note: None })
        .unwrap();
    wait_for_run_status(&db, &sink, &run2_id, "completed").await;

    // 5. Third run within 24h window is blocked by max_runs_per_window = 2 without advancing watermark!
    std::fs::write(
        &out_file,
        r#"{"fire": true, "dedupe_key": "pr:1", "watermark": {"comment_id": 12}, "user_goal": "Over cap"}"#,
    )
    .unwrap();
    let t4 = runner.tick_trigger("pr-watch").await.unwrap();
    assert!(t4.fired_run_ids.is_empty());
    assert!(t4.skipped_reasons.iter().any(|s| s.contains("cap_window")));
    assert_eq!(current_count(), Some(2));
    let st_after_cap = db
        .list_trigger_states(Some("pr-watch"))
        .unwrap()
        .into_iter()
        .find(|s| s.dedupe_key == "pr:1")
        .unwrap();
    assert!(st_after_cap
        .watermark_json
        .as_deref()
        .unwrap()
        .contains("11"));

    // 6. Standalone routed trigger rejects disallowed workflow_id, accepts allowed workflow_id.
    std::fs::write(
        &out_file,
        r#"{"fire": true, "workflow_id": "forbidden-wf", "dedupe_key": "x:1", "user_goal": "Nope"}"#,
    )
    .unwrap();
    let t_bad = runner.tick_trigger("unified-poller").await.unwrap();
    assert!(t_bad.fired_run_ids.is_empty());
    assert!(t_bad
        .skipped_reasons
        .iter()
        .any(|s| s.contains("disallowed workflow")));

    std::fs::write(
        &out_file,
        r#"{"fire": true, "workflow_id": "pr-watch", "dedupe_key": "routed:1", "watermark": 1, "user_goal": "Routed run"}"#,
    )
    .unwrap();
    let t_routed = runner.tick_trigger("unified-poller").await.unwrap();
    assert_eq!(t_routed.fired_run_ids.len(), 1);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn trigger_evaluator_routes_event_workspace_and_checks_caps_before_script() {
    let release = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(tokio::sync::Notify::new());
    let release_clone = release.clone();
    let started_clone = started.clone();
    let (backend, _) = ScriptedBackend::new("codex", move |_idx, _req| {
        let rel = release_clone.clone();
        let st = started_clone.clone();
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                st.notify_one();
                rel.notified().await;
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "done".into(),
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

    let (db, turns, _runner, sink, tmp_ws, _session_id) = setup_harness(backend.clone());
    let root = tmp_ws.parent().unwrap().to_path_buf();
    let tmp_ws_b = root.join("workspace-b");
    std::fs::create_dir_all(&tmp_ws_b).unwrap();

    let wf_dir = root.join("workflows-cap");
    let triggers_dir = wf_dir.join("triggers");
    std::fs::create_dir_all(&triggers_dir).unwrap();

    let out_file = tmp_ws.join("trigger_out.json");
    let calls_file = tmp_ws.join("calls.log");
    let trigger_cmd = write_test_script(
        &tmp_ws,
        "count_trigger",
        &format!(
            "echo tick>>\"{}\" && type \"{}\"",
            calls_file.display(),
            out_file.display()
        ),
        &format!(
            "echo tick >> \"{}\" && cat \"{}\"",
            calls_file.display(),
            out_file.display()
        ),
    );

    let wf_toml = r#"
id = "hygiene"
title = "Hygiene"

[[steps]]
kind = "skill"
id = "work"
title = "Work"
sandbox = "read_only"
prompt = "Work"
"#;
    std::fs::write(wf_dir.join("hygiene.toml"), wf_toml).unwrap();

    let routed_toml = format!(
        r#"
id = "pull"
title = "Pull"

[trigger]
kind = "script"
command = {cmd}
every_minutes = 15
workspace_path = {ws}
provider = "codex"
model = "gpt-5.3-codex"
allowed_workflows = ["hygiene"]
max_concurrent_runs = 1
max_runs_per_window = 1
window_hours = 24
enabled = true
"#,
        cmd = serde_json::to_string(&trigger_cmd).unwrap(),
        ws = serde_json::to_string(&tmp_ws.display().to_string()).unwrap(),
    );
    std::fs::write(triggers_dir.join("pull.toml"), routed_toml).unwrap();

    let cfg = Arc::new(RwLock::new(Config::default_providers()));
    let mut reg = BackendRegistry::new();
    reg.register(backend);
    let runner = PipelineRunner::new(
        db.clone(),
        turns,
        cfg,
        Arc::new(RwLock::new(reg)),
        root.clone(),
        Some(wf_dir),
    )
    .with_data_dir(root.join("data"))
    .with_event_sink(sink.clone());

    let call_count = || -> usize {
        std::fs::read_to_string(&calls_file)
            .map(|s| s.lines().count())
            .unwrap_or(0)
    };

    // 1. Invalid workspace_path skips cleanly without starting a run.
    let missing = root.join("does-not-exist");
    std::fs::write(
        &out_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "hygiene",
            "dedupe_key": "item:bad",
            "user_goal": "Bad repo",
            "workspace_path": missing.display().to_string(),
        })
        .to_string(),
    )
    .unwrap();
    let t_missing = runner.tick_trigger("pull").await.unwrap();
    assert!(t_missing.fired_run_ids.is_empty());
    assert!(t_missing
        .skipped_reasons
        .iter()
        .any(|s| s.contains("does not exist")));
    assert_eq!(call_count(), 1);

    // 2. Valid workspace_path routes the run to workspace-b instead of default tmp_ws.
    std::fs::write(
        &out_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "hygiene",
            "dedupe_key": "item:b",
            "user_goal": "Run in B",
            "workspace_path": tmp_ws_b.display().to_string(),
        })
        .to_string(),
    )
    .unwrap();
    let t_ok = runner.tick_trigger("pull").await.unwrap();
    assert_eq!(t_ok.fired_run_ids.len(), 1);
    assert_eq!(call_count(), 2);
    let run_id = t_ok.fired_run_ids[0].clone();
    let run_rec = db.get_workflow_run(&run_id).unwrap().unwrap();
    let ws_rec = db.get_workspace(&run_rec.workspace_id).unwrap().unwrap();
    assert_eq!(ws_rec.root_path, tmp_ws_b.display().to_string());

    // Wait until the backend turn is active (`running`), then tick again:
    // concurrency cap MUST short-circuit before running the script!
    started.notified().await;
    let t_busy = runner.tick_trigger("pull").await.unwrap();
    assert!(t_busy.fired_run_ids.is_empty());
    assert!(t_busy
        .skipped_reasons
        .iter()
        .any(|s| s.contains("cap_concurrent")));
    assert_eq!(
        call_count(),
        2,
        "trigger script must not run while at concurrency cap"
    );

    // 3. Complete run -> window cap (1/1 in 24h) MUST also short-circuit before running the script!
    release.notify_one();
    wait_for_run_status(&db, &sink, &run_id, "completed").await;
    let t_win = runner.tick_trigger("pull").await.unwrap();
    assert!(t_win.fired_run_ids.is_empty());
    assert!(t_win
        .skipped_reasons
        .iter()
        .any(|s| s.contains("cap_window")));
    assert_eq!(
        call_count(),
        2,
        "trigger script must not run while at window cap"
    );

    let _ = std::fs::remove_dir_all(&root);
}

fn init_temp_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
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
    std::fs::write(dir.join("shared.txt"), "base\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
}

#[tokio::test]
async fn slice4_parallel_worktree_runs_isolate_edits_and_propagate_workspace_env() {
    let root = std::env::temp_dir().join(format!("cockpit-slice4-wf-{}", new_id()));
    let repo = root.join("repo");
    let data_dir = root.join("data");
    init_temp_git_repo(&repo);

    let db = Arc::new(CockpitDb::open_in_memory().unwrap());
    let mut ws_env = std::collections::BTreeMap::new();
    ws_env.insert(
        "CARGO_TARGET_DIR".into(),
        "${COCKPIT_DATA_DIR}/shared-target".into(),
    );
    let ws = db
        .upsert_workspace_with_env(
            "demo",
            &repo.display().to_string(),
            None,
            None,
            Some(&ws_env),
        )
        .unwrap();

    let turns = Arc::new(TurnExecutor::new(db.clone()));
    let mut cfg = Config::default_providers();
    cfg.workspace_defaults
        .env
        .insert("SCCACHE_DIR".into(), "~/sccache".into());
    let config = Arc::new(RwLock::new(cfg));

    let (backend, requests) = ScriptedBackend::new("codex", |_idx, _req| {
        Box::pin(async {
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
    let mut reg = BackendRegistry::new();
    reg.register(backend.clone());
    let registry = Arc::new(RwLock::new(reg));

    let sink = RecordingSink::new();
    let runner = PipelineRunner::new(db.clone(), turns, config, registry, root.clone(), None)
        .with_data_dir(data_dir.clone())
        .with_event_sink(sink.clone());

    let script_cmd = write_test_script(
        &repo,
        "edit_shared",
        "@echo off\r\necho %COCKPIT_RUN_ID% > shared.txt\r\necho %CARGO_TARGET_DIR% > \"%COCKPIT_OUT%\\env.txt\"\r\n",
        "printf '%s\\n' \"$COCKPIT_RUN_ID\" > shared.txt\nprintf '%s|%s|%s\\n' \"$CARGO_TARGET_DIR\" \"$COCKPIT_WORKTREE_PATH\" \"$COCKPIT_BASE_REPO_ROOT\" > \"$COCKPIT_OUT/env.txt\"\n",
    );
    // Commit helper script so both worktrees inherit it.
    let _ = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["add", "."])
        .status();
    let _ = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["commit", "-m", "add script"])
        .status();

    let def = WorkflowDefinition {
        max_auto_repairs: None,
        review_fallback: None,
        id: "wt-iso".into(),
        title: "Worktree Isolation".into(),
        description: String::new(),
        trigger: None,
        on_failure: None,
        worktree: Some(crate::WorktreeSpec {
            enabled: true,
            cleanup: Some(crate::WorktreeCleanupPolicy::OnFinish),
            force_cleanup_dirty: false,
            ..Default::default()
        }),
        steps: vec![
            WorkflowStepDef::Skill {
                id: "plan".into(),
                title: "Plan".into(),
                skill: None,
                prompt: "Inspect repo".into(),
                instructions: String::new(),
                sandbox: SandboxPolicy::ReadOnly,
                fresh_context: false,
                captures_plan: false,
                include_diff: false,
                provider: None,
                provider_role: None,
                model: None,
                tier: None,
                verify: None,
                network: false,
                inputs: Vec::new(),
                output: None,
                required_artifacts: Vec::new(),
                timeout_secs: 30,
                side_effecting: false,
            },
            WorkflowStepDef::Script {
                id: "edit".into(),
                title: "Edit".into(),
                command: script_cmd,
                timeout_secs: 30,
                side_effecting: false,
                capture_stdout_as: None,
                output: None,
                required_artifacts: vec!["env.txt".into()],
                revise_to: None,
            },
        ],
    };

    // Both scripts write, but each gets a distinct checkout and branch.
    let r1 = runner
        .start_custom_definition(
            def.clone(),
            StartWorkflowRequest {
                workspace_id: Some(ws.id.clone()),
                workflow_id: "wt-iso".into(),
                provider_id: "codex".into(),
                model_id: "m".into(),
                user_goal: "Run 1".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let second = || {
        runner.start_custom_definition(
            def.clone(),
            StartWorkflowRequest {
                workspace_id: Some(ws.id.clone()),
                workflow_id: "wt-iso".into(),
                provider_id: "codex".into(),
                model_id: "m".into(),
                user_goal: "Run 2".into(),
                ..Default::default()
            },
        )
    };
    let r2 = second().unwrap();
    let d1 = wait_for_run_status(&db, &sink, &r1.id, "completed").await;
    assert_ne!(r1.worktree_branch, r2.worktree_branch);

    assert_ne!(r1.worktree_path, r2.worktree_path);
    assert!(r1.worktree_path.is_some());
    assert!(r2.worktree_path.is_some());

    let d2 = wait_for_run_status(&db, &sink, &r2.id, "completed").await;

    // Because each script dirtied `shared.txt` and `force_cleanup_dirty = false`, both are retained_dirty!
    assert_eq!(d1.worktree_status.as_deref(), Some("retained_dirty"));
    assert_eq!(d2.worktree_status.as_deref(), Some("retained_dirty"));

    // Primary checkout was NEVER touched.
    assert_eq!(
        std::fs::read_to_string(repo.join("shared.txt")).unwrap(),
        "base\n"
    );
    assert!(std::fs::read_to_string(
        PathBuf::from(d1.worktree_path.as_ref().unwrap()).join("shared.txt")
    )
    .unwrap()
    .contains(&r1.id));
    assert!(std::fs::read_to_string(
        PathBuf::from(d2.worktree_path.as_ref().unwrap()).join("shared.txt")
    )
    .unwrap()
    .contains(&r2.id));

    // Skill requests received the isolated worktree as workspace_root and expanded workspace env!
    let seen = requests.lock().unwrap();
    assert_eq!(seen.len(), 2);
    for req in seen.iter() {
        assert_ne!(req.workspace_root.as_deref(), Some(repo.as_path()));
        assert_eq!(
            req.env.get("CARGO_TARGET_DIR").map(PathBuf::from),
            Some(data_dir.join("shared-target"))
        );
        assert!(req.env.contains_key("COCKPIT_WORKTREE_PATH"));
        assert_eq!(
            req.env.get("COCKPIT_BASE_REPO_ROOT").map(String::as_str),
            Some(repo.display().to_string().as_str())
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn slice4_session_worktree_inheritance_and_missing_worktree_fail_fast() {
    let root = std::env::temp_dir().join(format!("cockpit-slice4-sess-{}", new_id()));
    let repo = root.join("repo");
    let data_dir = root.join("data");
    init_temp_git_repo(&repo);

    let db = Arc::new(CockpitDb::open_in_memory().unwrap());
    let ws = db
        .upsert_workspace("demo", &repo.display().to_string(), None, None)
        .unwrap();
    let sess = db
        .create_session(
            Some(&ws.id),
            Mode::Work,
            "Session WT",
            Some("codex"),
            Some("m"),
        )
        .unwrap();

    let wt_mgr = crate::WorktreeManager::new();
    let wt_root = data_dir.join("worktrees");
    let sess_wt =
        crate::WorktreeManager::session_worktree_path(&wt_root, &ws.id, &sess.id).unwrap();
    let prov = wt_mgr
        .create_worktree_sync(
            &repo,
            &wt_root,
            &sess_wt,
            "HEAD",
            Some("cockpit/session/inherit"),
            false,
            false,
        )
        .unwrap();
    db.set_session_worktree(
        &sess.id,
        &prov.path.display().to_string(),
        prov.branch.as_deref(),
        "HEAD",
        "active",
    )
    .unwrap();

    let turns = Arc::new(TurnExecutor::new(db.clone()));
    let config = Arc::new(RwLock::new(Config::default_providers()));
    let (backend, requests) = ScriptedBackend::new("codex", |_idx, _req| {
        Box::pin(async {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "done".into(),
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
    let mut reg = BackendRegistry::new();
    reg.register(backend.clone());
    let registry = Arc::new(RwLock::new(reg));
    let sink = RecordingSink::new();

    let runner = PipelineRunner::new(
        db.clone(),
        turns.clone(),
        config,
        registry,
        root.clone(),
        None,
    )
    .with_data_dir(data_dir.clone())
    .with_worktree_manager(wt_mgr.clone())
    .with_event_sink(sink.clone());

    // Workflow started inside a session that already owns a worktree reuses it and leaves it intact!
    let def = WorkflowDefinition {
        max_auto_repairs: None,
        review_fallback: None,
        id: "inherit-wt".into(),
        title: "Inherit WT".into(),
        description: String::new(),
        trigger: None,
        on_failure: None,
        worktree: None,
        steps: vec![WorkflowStepDef::Skill {
            id: "s1".into(),
            title: "S1".into(),
            skill: None,
            prompt: "Hello".into(),
            instructions: String::new(),
            sandbox: SandboxPolicy::ReadOnly,
            fresh_context: false,
            captures_plan: false,
            include_diff: false,
            provider: None,
            provider_role: None,
            model: None,
            tier: None,
            verify: None,
            network: false,
            inputs: Vec::new(),
            output: None,
            required_artifacts: Vec::new(),
            timeout_secs: 30,
            side_effecting: false,
        }],
    };
    let run = runner
        .start_custom_definition(
            def,
            StartWorkflowRequest {
                session_id: sess.id.clone(),
                workflow_id: "inherit-wt".into(),
                provider_id: "codex".into(),
                model_id: "m".into(),
                user_goal: "Reuse session worktree".into(),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(run.worktree_path, None);
    let done = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    assert_eq!(done.status, "completed");
    assert!(
        prov.path.is_dir(),
        "session worktree must remain untouched after workflow finishes"
    );
    {
        let seen = requests.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].workspace_root.as_deref(), Some(prov.path.as_path()));
    }

    // Externally removing the session worktree causes the next turn to fail fast (no silent fallback!).
    let _ = std::fs::remove_dir_all(&prov.path);
    let mut ti = crate::TurnInput::new(
        &sess.id,
        "codex",
        "codex_cli",
        "m",
        Mode::Work,
        "after delete",
    );
    ti.workspace_root_override = None;
    let err = turns
        .start_turn(backend, ti)
        .err()
        .expect("turn must fail when worktree is gone");
    assert!(err.to_string().contains("no longer exists"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn triage_list_gate_parses_top_level_and_per_item_images() {
    let root = std::env::temp_dir().join(format!("cockpit-triage-imgs-{}", new_id()));
    let latest = root.join("steps").join("pack").join("latest");
    std::fs::create_dir_all(&latest).unwrap();

    let raw = serde_json::json!({
        "summary": "Review visual candidates",
        "images": [
            { "path": "overview.png", "caption": "Overview plate" },
            { "path": "   ", "caption": "ignored empty" }
        ],
        "items": [
            {
                "id": "cand-1",
                "title": "Candidate 1",
                "default": "keep",
                "images": [
                    { "path": "cand-1.png", "caption": "Crop 1" },
                    { "path": "steps/other/latest/alt.png" }
                ]
            },
            {
                "id": "cand-2",
                "title": "Candidate 2"
            }
        ]
    });

    artifacts::validate_json_schema(&raw, OutputSchema::TriageItems)
        .expect_err("whitespace-only image path must fail triage_items validation");

    let valid = serde_json::json!({
        "summary": "Review visual candidates",
        "images": [
            { "path": "overview.png", "caption": "Overview plate" }
        ],
        "items": [
            {
                "id": "cand-1",
                "title": "Candidate 1",
                "default": "keep",
                "images": [
                    { "path": "cand-1.png", "caption": "Crop 1" },
                    { "path": "steps/other/latest/alt.png" }
                ]
            },
            {
                "id": "cand-2",
                "title": "Candidate 2"
            }
        ]
    });
    artifacts::validate_json_schema(&valid, OutputSchema::TriageItems)
        .expect("valid top-level and per-item images should pass triage_items validation");

    let bad_type = serde_json::json!({
        "items": [{ "id": "c1", "title": "C1", "images": "not-an-array" }]
    });
    assert!(artifacts::validate_json_schema(&bad_type, OutputSchema::TriageItems).is_err());

    std::fs::write(latest.join("items.json"), serde_json::to_vec(&raw).unwrap()).unwrap();
    let payload = gates::build_gate_payload(
        "run-42",
        Some(&root),
        "Triage visual items",
        GateForm::TriageList,
        Some("pack/items.json"),
        &["keep".into(), "drop".into()],
        None,
    )
    .expect("build_gate_payload should succeed");

    assert_eq!(payload.images.len(), 1);
    assert_eq!(payload.images[0].path, "overview.png");
    assert_eq!(
        payload.images[0].url.as_deref(),
        Some("/api/runs/run-42/artifacts/steps/pack/latest/overview.png")
    );
    assert_eq!(payload.items.len(), 2);
    assert_eq!(payload.items[0].images.len(), 2);
    assert_eq!(
        payload.items[0].images[0].url.as_deref(),
        Some("/api/runs/run-42/artifacts/steps/pack/latest/cand-1.png")
    );
    assert_eq!(
        payload.items[0].images[1].url.as_deref(),
        Some("/api/runs/run-42/artifacts/steps/other/latest/alt.png")
    );
    assert!(payload.items[1].images.is_empty());

    // Empty item.images omits the field on serialization for backwards compatibility.
    let serialized = serde_json::to_value(&payload).unwrap();
    assert!(serialized["items"][1].get("images").is_none());

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn trigger_routes_per_event_workspace_and_checks_concurrency_before_spawning_script() {
    let (release_tx, release_rx) = tokio::sync::watch::channel(false);
    let (backend, requests) = ScriptedBackend::new("codex", move |_idx, _req| {
        let mut rx = release_rx.clone();
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                while !*rx.borrow_and_update() {
                    if rx.changed().await.is_err() {
                        break;
                    }
                }
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "done".into(),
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

    let (db, turns, _runner, sink, default_ws, _session_id) = setup_harness(backend.clone());
    let root = default_ws.parent().unwrap().to_path_buf();
    let repo_a = root.join("repo-alpha");
    let repo_b = root.join("repo-beta");
    let repo_c = root.join("repo-gamma");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();
    std::fs::create_dir_all(&repo_c).unwrap();
    let ws_c = db
        .upsert_workspace("gamma", &repo_c.display().to_string(), None, None)
        .unwrap();

    let wf_dir = root.join("workflows-multi-ws");
    let triggers_dir = wf_dir.join("triggers");
    std::fs::create_dir_all(&triggers_dir).unwrap();

    let out_file = default_ws.join("trigger_out.json");
    let ran_marker = default_ws.join("script_ran.log");
    let trigger_cmd = write_test_script(
        &default_ws,
        "emit_and_mark",
        &format!(
            "echo tick>>\"{}\"\r\ntype \"{}\"",
            ran_marker.display(),
            out_file.display()
        ),
        &format!(
            "echo tick >> \"{}\"\ncat \"{}\"",
            ran_marker.display(),
            out_file.display()
        ),
    );

    let wf_toml = r#"
id = "multi-job"
title = "Multi-repo Job"

[[steps]]
kind = "skill"
id = "work"
title = "Work"
sandbox = "read_only"
prompt = "Do scoped work"
"#;
    std::fs::write(wf_dir.join("multi-job.toml"), wf_toml).unwrap();

    let trig_toml = format!(
        r#"
id = "multi-pull"
title = "Multi-repo Pull"

[trigger]
kind = "script"
command = {cmd}
every_minutes = 15
workspace_path = {ws}
provider = "codex"
model = "gpt-5.3-codex"
allowed_workflows = ["multi-job"]
max_concurrent_runs = 2
enabled = true
"#,
        cmd = serde_json::to_string(&trigger_cmd).unwrap(),
        ws = serde_json::to_string(&default_ws.display().to_string()).unwrap(),
    );
    std::fs::write(triggers_dir.join("multi-pull.toml"), trig_toml).unwrap();

    let cfg = Arc::new(RwLock::new(Config::default_providers()));
    let mut reg = BackendRegistry::new();
    reg.register(backend);
    let runner = PipelineRunner::new(
        db.clone(),
        turns,
        cfg,
        Arc::new(RwLock::new(reg)),
        root.clone(),
        Some(wf_dir),
    )
    .with_data_dir(root.join("data"))
    .with_event_sink(sink.clone());

    // 1. Tick 1 routes to repo_a via per-event `workspace_path`.
    std::fs::write(
        &out_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "multi-job",
            "dedupe_key": "job:a",
            "watermark": "r1",
            "user_goal": "Work on alpha",
            "workspace_path": repo_a.display().to_string(),
        })
        .to_string(),
    )
    .unwrap();
    let t1 = runner.tick_trigger("multi-pull").await.unwrap();
    assert_eq!(t1.fired_run_ids.len(), 1);
    let run_a = db.get_workflow_run(&t1.fired_run_ids[0]).unwrap().unwrap();
    let ws_a = db.get_workspace(&run_a.workspace_id).unwrap().unwrap();
    assert_eq!(PathBuf::from(&ws_a.root_path), repo_a);

    // 2. Tick 2 invalid workspace_path (missing dir) and relative path are skipped instead of falling back.
    let missing_dir = root.join("does-not-exist");
    std::fs::write(
        &out_file,
        serde_json::json!({
            "events": [
                {
                    "workflow_id": "multi-job",
                    "dedupe_key": "job:missing",
                    "user_goal": "Bad path",
                    "workspace_path": missing_dir.display().to_string(),
                },
                {
                    "workflow_id": "multi-job",
                    "dedupe_key": "job:rel",
                    "user_goal": "Relative path",
                    "workspace_path": "relative/repo",
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let t_bad = runner.tick_trigger("multi-pull").await.unwrap();
    assert!(t_bad.fired_run_ids.is_empty());
    assert!(t_bad
        .skipped_reasons
        .iter()
        .any(|s| s.contains("does not exist on disk")));
    assert!(t_bad
        .skipped_reasons
        .iter()
        .any(|s| s.contains("must be an absolute path")));

    // 3. Tick 3 routes to repo_b while repo_a is still running (max_concurrent_runs = 2).
    std::fs::write(
        &out_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "multi-job",
            "dedupe_key": "job:b",
            "watermark": "r2",
            "user_goal": "Work on beta",
            "workspace_path": repo_b.display().to_string(),
        })
        .to_string(),
    )
    .unwrap();
    let t2 = runner.tick_trigger("multi-pull").await.unwrap();
    assert_eq!(t2.fired_run_ids.len(), 1);
    let run_b = db.get_workflow_run(&t2.fired_run_ids[0]).unwrap().unwrap();
    let ws_b = db.get_workspace(&run_b.workspace_id).unwrap().unwrap();
    assert_eq!(PathBuf::from(&ws_b.root_path), repo_b);

    let runs_before_cap = std::fs::read_to_string(&ran_marker)
        .unwrap()
        .lines()
        .count();
    assert_eq!(runs_before_cap, 3);

    // 4. With 2/2 runs active, Tick 4 MUST short-circuit before spawning the trigger script!
    std::fs::write(
        &out_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "multi-job",
            "dedupe_key": "job:c",
            "watermark": "r3",
            "user_goal": "Should never be polled while full",
            "workspace_id": ws_c.id,
        })
        .to_string(),
    )
    .unwrap();
    let t_capped = runner.tick_trigger("multi-pull").await.unwrap();
    assert!(t_capped.fired_run_ids.is_empty());
    assert!(t_capped
        .skipped_reasons
        .iter()
        .any(|s| s.contains("cap_concurrent:multi-pull:running=2/2")));
    let runs_after_cap = std::fs::read_to_string(&ran_marker)
        .unwrap()
        .lines()
        .count();
    assert_eq!(
        runs_after_cap, runs_before_cap,
        "trigger script must not spawn when already at max_concurrent_runs"
    );

    // Release both active runs, wait for completion, and confirm requests ran in distinct folders.
    let _ = release_tx.send(true);
    wait_for_run_status(&db, &sink, &run_a.id, "completed").await;
    wait_for_run_status(&db, &sink, &run_b.id, "completed").await;
    let seen_roots: Vec<PathBuf> = requests
        .lock()
        .unwrap()
        .iter()
        .filter_map(|r| r.workspace_root.clone())
        .collect();
    assert!(seen_roots.contains(&repo_a));
    assert!(seen_roots.contains(&repo_b));

    // 5. After runs complete, per-event `workspace_id` routes cleanly to repo_c.
    let t3 = runner.tick_trigger("multi-pull").await.unwrap();
    assert_eq!(t3.fired_run_ids.len(), 1);
    let run_c = db.get_workflow_run(&t3.fired_run_ids[0]).unwrap().unwrap();
    assert_eq!(run_c.workspace_id, ws_c.id);
    wait_for_run_status(&db, &sink, &run_c.id, "completed").await;

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn trigger_exports_partial_window_cap_env_and_preserves_custom_workspace_name() {
    let (backend, _) = ScriptedBackend::new("codex", move |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "done".into(),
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

    let (db, turns, _runner, sink, default_ws, _session_id) = setup_harness(backend.clone());
    let root = default_ws.parent().unwrap().to_path_buf();
    let repo_alpha = root.join("repo-alpha");
    std::fs::create_dir_all(&repo_alpha).unwrap();
    let custom_ws = db
        .upsert_workspace(
            "Custom Alpha",
            &repo_alpha.display().to_string(),
            None,
            None,
        )
        .unwrap();

    let wf_dir = root.join("workflows-partial-cap");
    let triggers_dir = wf_dir.join("triggers");
    std::fs::create_dir_all(&triggers_dir).unwrap();
    for wf_id in ["wf-a", "wf-b"] {
        let toml = format!(
            "id = \"{wf_id}\"\ntitle = \"{wf_id}\"\n\n[[steps]]\nkind = \"skill\"\nid = \"work\"\ntitle = \"Work\"\nsandbox = \"read_only\"\nprompt = \"Work\"\n"
        );
        std::fs::write(wf_dir.join(format!("{wf_id}.toml")), toml).unwrap();
    }

    let out_file = default_ws.join("trigger_out.json");
    let env_log = default_ws.join("env.log");
    let trigger_cmd = write_test_script(
        &default_ws,
        "log_cap_env",
        &format!(
            "echo avail=%COCKPIT_AVAILABLE_WORKFLOWS%^|exhausted=%COCKPIT_EXHAUSTED_WORKFLOWS%>>\"{}\"\r\ntype \"{}\"",
            env_log.display(),
            out_file.display()
        ),
        &format!(
            "printf 'avail=%s|exhausted=%s\\n' \"$COCKPIT_AVAILABLE_WORKFLOWS\" \"$COCKPIT_EXHAUSTED_WORKFLOWS\" >> \"{}\"\ncat \"{}\"",
            env_log.display(),
            out_file.display()
        ),
    );

    let trig_toml = format!(
        r#"
id = "partial-pull"
title = "Partial Cap Pull"

[trigger]
kind = "script"
command = {cmd}
every_minutes = 15
workspace_path = {ws}
provider = "codex"
model = "gpt-5.3-codex"
allowed_workflows = ["wf-a", "wf-b"]
max_concurrent_runs = 1
max_runs_per_window = 1
window_hours = 24
enabled = true
"#,
        cmd = serde_json::to_string(&trigger_cmd).unwrap(),
        ws = serde_json::to_string(&default_ws.display().to_string()).unwrap(),
    );
    std::fs::write(triggers_dir.join("partial-pull.toml"), trig_toml).unwrap();

    let cfg = Arc::new(RwLock::new(Config::default_providers()));
    let mut reg = BackendRegistry::new();
    reg.register(backend);
    let runner = PipelineRunner::new(
        db.clone(),
        turns,
        cfg,
        Arc::new(RwLock::new(reg)),
        root.clone(),
        Some(wf_dir),
    )
    .with_data_dir(root.join("data"))
    .with_event_sink(sink.clone());

    let ws_count_before = db.list_workspaces().unwrap().len();
    let trailing_sep_path = format!("{}{}", repo_alpha.display(), std::path::MAIN_SEPARATOR);
    std::fs::write(
        &out_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "wf-a",
            "dedupe_key": "job:1",
            "watermark": "r1",
            "user_goal": "Run wf-a",
            "workspace_path": trailing_sep_path,
        })
        .to_string(),
    )
    .unwrap();
    let t1 = runner.tick_trigger("partial-pull").await.unwrap();
    assert_eq!(t1.fired_run_ids.len(), 1);
    let run_1 = db.get_workflow_run(&t1.fired_run_ids[0]).unwrap().unwrap();
    assert_eq!(run_1.workspace_id, custom_ws.id);
    assert_eq!(db.list_workspaces().unwrap().len(), ws_count_before);
    assert_eq!(
        db.get_workspace(&custom_ws.id).unwrap().unwrap().name,
        "Custom Alpha"
    );
    wait_for_run_status(&db, &sink, &run_1.id, "completed").await;

    // Tick 2: wf-a exhausted (1/1), wf-b still available (0/1).
    std::fs::write(
        &out_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "wf-b",
            "dedupe_key": "job:2",
            "watermark": "r2",
            "user_goal": "Run wf-b",
        })
        .to_string(),
    )
    .unwrap();
    let t2 = runner.tick_trigger("partial-pull").await.unwrap();
    assert_eq!(t2.fired_run_ids.len(), 1);
    wait_for_run_status(&db, &sink, &t2.fired_run_ids[0], "completed").await;

    // Tick 3: both exhausted; script must not run again.
    let t3 = runner.tick_trigger("partial-pull").await.unwrap();
    assert!(t3.fired_run_ids.is_empty());
    assert!(t3
        .skipped_reasons
        .iter()
        .any(|s| s.contains("cap_window:wf-a:1/1")));

    let lines: Vec<String> = std::fs::read_to_string(&env_log)
        .unwrap()
        .lines()
        .map(|l| l.trim().to_string())
        .collect();
    assert_eq!(
        lines,
        vec![
            "avail=wf-a,wf-b|exhausted=".to_string(),
            "avail=wf-b|exhausted=wf-a".to_string(),
        ]
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn workflow_on_failure_hook_runs_once_on_abort_and_not_on_completion() {
    let root = std::env::temp_dir().join(format!("cockpit-on-failure-{}", crate::store::new_id()));
    let ws_dir = root.join("repo");
    let wf_dir = root.join("workflows");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&ws_dir).unwrap();
    std::fs::create_dir_all(&wf_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let hook_out = root.join("hook.log");
    let hook_cmd = write_test_script(
        &root,
        "on_fail",
        &format!(
            "echo %COCKPIT_FAILURE_STATUS%:%COCKPIT_FAILURE_REASON%:%COCKPIT_FAILURE_STEP_ID%>>\"{}\"",
            hook_out.display()
        ),
        &format!(
            "printf '%s:%s:%s\\n' \"$COCKPIT_FAILURE_STATUS\" \"$COCKPIT_FAILURE_REASON\" \"$COCKPIT_FAILURE_STEP_ID\" >> \"{}\"",
            hook_out.display()
        ),
    );

    let wf_toml = format!(
        r#"
id = "hooked-wf"
title = "Hooked workflow"

[on_failure]
command = {cmd}
timeout_secs = 15

[[steps]]
id = "review_gate"
kind = "gate"
title = "Approve?"
form = "approve"
"#,
        cmd = serde_json::to_string(&hook_cmd).unwrap(),
    );
    std::fs::write(wf_dir.join("hooked-wf.toml"), wf_toml).unwrap();

    let db = Arc::new(CockpitDb::open(&data_dir.join("cockpit.db")).unwrap());
    let ws = db
        .upsert_workspace(
            "repo",
            &ws_dir.display().to_string(),
            Some("codex"),
            Some("m"),
        )
        .unwrap();
    let cfg = Arc::new(RwLock::new(Config::default_providers()));
    let sink = RecordingSink::new();
    let turns = Arc::new(TurnExecutor::new(db.clone()));
    let (backend, _) = ScriptedBackend::new("codex", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });
    let mut reg = BackendRegistry::new();
    reg.register(backend);
    let runner = PipelineRunner::new(
        db.clone(),
        turns,
        cfg,
        Arc::new(RwLock::new(reg)),
        root.clone(),
        Some(wf_dir.clone()),
    )
    .with_data_dir(data_dir.clone())
    .with_event_sink(sink.clone());

    // 1. Completing normally does NOT trigger on_failure.
    let ok_run = runner
        .start_run(StartWorkflowRequest {
            workspace_id: Some(ws.id.clone()),
            workflow_id: "hooked-wf".into(),
            provider_id: "codex".into(),
            model_id: "m".into(),
            user_goal: "Complete cleanly".into(),
            ..Default::default()
        })
        .unwrap();
    wait_for_run_status(&db, &sink, &ok_run.id, "awaiting_decision").await;
    runner
        .decide_gate(&ok_run.id, GateDecision::Approve { note: None })
        .unwrap();
    wait_for_run_status(&db, &sink, &ok_run.id, "completed").await;
    let late = runner.abort_run(&ok_run.id, Some("Delayed abort")).unwrap();
    assert_eq!(late.status, "completed");
    assert!(!hook_out.exists(), "on_failure must not fire on completion");

    // 2. Aborting at the gate triggers on_failure strictly once and records on_failure.log.
    let aborted_run = runner
        .start_run(StartWorkflowRequest {
            workspace_id: Some(ws.id.clone()),
            workflow_id: "hooked-wf".into(),
            provider_id: "codex".into(),
            model_id: "m".into(),
            user_goal: "Abort me".into(),
            ..Default::default()
        })
        .unwrap();
    wait_for_run_status(&db, &sink, &aborted_run.id, "awaiting_decision").await;
    runner
        .decide_gate(
            &aborted_run.id,
            GateDecision::Abort {
                note: Some("stop-now".into()),
            },
        )
        .unwrap();
    let recorded = std::fs::read_to_string(&hook_out).unwrap();
    let lines: Vec<&str> = recorded.lines().map(str::trim).collect();
    assert_eq!(lines, vec!["aborted:stop-now:review_gate"]);
    let log_file = PathBuf::from(aborted_run.run_dir.unwrap()).join("on_failure.log");
    assert!(log_file.is_file());

    // Calling abort_run again must NOT run on_failure a second time.
    let _ = runner.abort_run(&aborted_run.id, Some("duplicate"));
    let recorded_after = std::fs::read_to_string(&hook_out).unwrap();
    assert_eq!(recorded_after.lines().count(), 1);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn trigger_prevalidates_workflows_allows_step1_override_and_runs_start_failure_hook() {
    let root = std::env::temp_dir().join(format!("cockpit-trig-hard-{}", crate::store::new_id()));
    let repo_dir = root.join("repo");
    let wf_dir = root.join("workflows");
    let triggers_dir = wf_dir.join("triggers");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&triggers_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    // 1. Step 1 overriding trigger base provider ("gemini" -> "opencode") without fresh_context is valid;
    //    step 2 switching providers ("opencode" -> "codex") without fresh_context is still invalid.
    let step1_override = WorkflowDefinition::parse_toml(
        r#"
id = "multi-lab"
title = "Multi Lab"

[[steps]]
id = "implement"
kind = "skill"
title = "Implement"
sandbox = "workspace_write"
provider = "opencode"
model = "openai/gpt-5.3-codex"
prompt = "Implement"

[[steps]]
id = "review"
kind = "skill"
title = "Review"
sandbox = "read_only"
fresh_context = true
provider = "codex"
model = "gpt-6.2-astra"
prompt = "Review"
"#,
    )
    .unwrap();
    assert!(step1_override.validate(Some("gemini")).is_ok());

    let bad_step2 = WorkflowDefinition::parse_toml(
        r#"
id = "bad-step2"
title = "Bad Step 2"

[[steps]]
id = "implement"
kind = "skill"
title = "Implement"
sandbox = "workspace_write"
provider = "opencode"
model = "openai/gpt-5.3-codex"
prompt = "Implement"

[[steps]]
id = "review"
kind = "skill"
title = "Review"
sandbox = "read_only"
provider = "codex"
model = "gpt-6.2-astra"
prompt = "Review"
"#,
    )
    .unwrap();
    assert!(bad_step2.validate(Some("gemini")).is_err());

    // 2. Trigger pre-validation must abort BEFORE spawning trigger script if a step provider is unregistered.
    let script_ran = root.join("script_ran.flag");
    let payload_file = root.join("trigger_out.json");
    let trig_cmd = write_test_script(
        &root,
        "pull_cmd",
        &format!(
            "echo ran>>\"{}\" && type \"{}\"",
            script_ran.display(),
            payload_file.display()
        ),
        &format!(
            "echo ran >> \"{}\" && cat \"{}\"",
            script_ran.display(),
            payload_file.display()
        ),
    );
    let hook_log = root.join("start_fail_hook.log");
    let hook_cmd = write_test_script(
        &root,
        "start_fail_hook",
        &format!(
            "echo %COCKPIT_FAILURE_STATUS%:%COCKPIT_TRIGGER_JSON%>>\"{}\"",
            hook_log.display()
        ),
        &format!(
            "printf '%s:%s\\n' \"$COCKPIT_FAILURE_STATUS\" \"$COCKPIT_TRIGGER_JSON\" >> \"{}\"",
            hook_log.display()
        ),
    );

    // Workflow uses a git worktree on a non-git folder so start_run fails after trigger fires.
    let wf_toml = format!(
        r#"
id = "fail-wt"
title = "Fail Worktree"

[worktree]
enabled = true
base_ref = "main"

[on_failure]
command = {hook_cmd}
timeout_secs = 15

[[steps]]
id = "implement"
kind = "skill"
title = "Implement"
sandbox = "workspace_write"
provider = "opencode"
model = "openai/gpt-5.3-codex"
prompt = "Implement"
"#,
        hook_cmd = serde_json::to_string(&hook_cmd).unwrap(),
    );
    std::fs::write(wf_dir.join("fail-wt.toml"), wf_toml).unwrap();

    let trig_toml = format!(
        r#"
id = "hardened-pull"
title = "Hardened Pull"

[trigger]
kind = "script"
command = {cmd}
every_minutes = 15
workspace_path = {ws}
provider = "gemini"
model = "gemini-4-neon"
allowed_workflows = ["fail-wt"]
max_concurrent_runs = 1
enabled = true
"#,
        cmd = serde_json::to_string(&trig_cmd).unwrap(),
        ws = serde_json::to_string(&repo_dir.display().to_string()).unwrap(),
    );
    std::fs::write(triggers_dir.join("hardened-pull.toml"), trig_toml).unwrap();

    let db = Arc::new(CockpitDb::open(&data_dir.join("cockpit.db")).unwrap());
    let cfg = Arc::new(RwLock::new(Config::default_providers()));
    let sink = RecordingSink::new();
    let turns = Arc::new(TurnExecutor::new(db.clone()));

    // Register ONLY gemini (opencode missing) -> pre-validation must fail without executing trig_cmd.
    let (gem_backend, _) = ScriptedBackend::new("gemini", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });
    let mut reg_missing = BackendRegistry::new();
    reg_missing.register(gem_backend);
    let runner_missing = PipelineRunner::new(
        db.clone(),
        turns.clone(),
        cfg.clone(),
        Arc::new(RwLock::new(reg_missing)),
        root.clone(),
        Some(wf_dir.clone()),
    )
    .with_data_dir(data_dir.clone())
    .with_event_sink(sink.clone());

    let pre_err = runner_missing.tick_trigger("hardened-pull").await.unwrap();
    assert!(
        pre_err
            .error
            .as_deref()
            .is_some_and(|e| e.contains("provider unavailable")),
        "expected step provider preflight error, got {:?}",
        pre_err.error
    );
    assert!(
        !script_ran.exists(),
        "trigger script must NOT run when workflow pre-validation fails"
    );

    // 3. Now register both gemini and opencode; script claims an item, start_run fails on non-git worktree.
    //    Verify on_failure hook runs with COCKPIT_FAILURE_STATUS=start_failed + COCKPIT_TRIGGER_JSON,
    //    and last_error remains visible after a subsequent fire=false poll.
    let (gem_backend2, _) = ScriptedBackend::new("gemini", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });
    let (opencode_backend, _) = ScriptedBackend::new("opencode", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });
    let mut reg_ok = BackendRegistry::new();
    reg_ok.register(gem_backend2);
    reg_ok.register(opencode_backend);
    if let Some(p) = cfg.write().unwrap().providers.get_mut("opencode") {
        p.enabled = true;
    }
    let runner_ok = PipelineRunner::new(
        db.clone(),
        turns,
        cfg,
        Arc::new(RwLock::new(reg_ok)),
        root.clone(),
        Some(wf_dir.clone()),
    )
    .with_data_dir(data_dir.clone())
    .with_event_sink(sink);

    std::fs::write(
        &payload_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "fail-wt",
            "dedupe_key": "queue:item-1",
            "watermark": "run-1",
            "user_goal": "Test start failure",
            "payload": {"run_id": "run-1"}
        })
        .to_string(),
    )
    .unwrap();
    let tick_fail = runner_ok.tick_trigger("hardened-pull").await.unwrap();
    assert!(tick_fail.fired_run_ids.is_empty());
    assert!(
        tick_fail
            .skipped_reasons
            .iter()
            .any(|r| r.starts_with("start_error:")),
        "expected start_error, got tick_fail={tick_fail:?}"
    );

    let hook_out = std::fs::read_to_string(&hook_log).unwrap();
    assert!(
        hook_out.contains("start_failed:") && hook_out.contains("trigger.json"),
        "expected start_failed hook with trigger.json, got: {hook_out}"
    );

    // Subsequent fire=false poll must NOT hide the start_error from list_trigger_summaries().
    std::fs::write(&payload_file, r#"{"fire": false}"#).unwrap();
    let _ = runner_ok.tick_trigger("hardened-pull").await.unwrap();
    let summaries = runner_ok.list_trigger_summaries();
    let summary = summaries
        .iter()
        .find(|s| s.trigger_id == "hardened-pull")
        .unwrap();
    assert!(
        summary.last_error.is_some(),
        "start_error must remain visible after fire=false poll"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn workspace_local_workflows_discovery_precedence_and_no_trigger_autoregister() {
    let root = std::env::temp_dir().join(format!("cockpit-ws-wf-{}", new_id()));
    let global_dir = root.join("global-workflows");
    let ws_a_dir = root.join("ws-a");
    let ws_a_wf_dir = ws_a_dir.join(".cockpit").join("workflows");
    let ws_b_dir = root.join("ws-b");
    std::fs::create_dir_all(&global_dir).unwrap();
    std::fs::create_dir_all(&ws_a_wf_dir).unwrap();
    std::fs::create_dir_all(&ws_b_dir).unwrap();

    std::fs::write(
        global_dir.join("global-only.toml"),
        r#"
id = "global-only"
title = "Global Only"

[[steps]]
kind = "skill"
id = "step1"
title = "Step 1"
sandbox = "read_only"
prompt = "Global step"
"#,
    )
    .unwrap();

    std::fs::write(
        global_dir.join("shared-wf.toml"),
        r#"
id = "shared-wf"
title = "Global Shared"

[[steps]]
kind = "skill"
id = "step1"
title = "Step 1"
sandbox = "read_only"
prompt = "Global shared step"
"#,
    )
    .unwrap();

    // Workspace-local override includes a [trigger] block to verify it is NOT auto-registered.
    std::fs::write(
        ws_a_wf_dir.join("shared-wf.toml"),
        format!(
            r#"
id = "shared-wf"
title = "Workspace A Override"

[trigger]
kind = "script"
command = "echo {{}}"
every_minutes = 5
workspace_path = {ws}
provider = "codex"
model = "gpt-5.3-codex"
enabled = true

[[steps]]
kind = "skill"
id = "step1"
title = "Step 1"
sandbox = "read_only"
prompt = "Workspace A override step"
"#,
            ws = serde_json::to_string(&ws_a_dir.display().to_string()).unwrap()
        ),
    )
    .unwrap();

    std::fs::write(
        ws_a_wf_dir.join("ws-a-only.toml"),
        r#"
id = "ws-a-only"
title = "Workspace A Local"

[[steps]]
kind = "skill"
id = "inspect"
title = "Inspect"
sandbox = "read_only"
prompt = "Inspect workspace A"
"#,
    )
    .unwrap();

    let db = Arc::new(CockpitDb::open_in_memory().unwrap());
    let ws_a = db
        .upsert_workspace("Workspace A", &ws_a_dir.display().to_string(), None, None)
        .unwrap();
    let ws_b = db
        .upsert_workspace("Workspace B", &ws_b_dir.display().to_string(), None, None)
        .unwrap();

    let turns = Arc::new(TurnExecutor::new(db.clone()));
    let (backend, _) = ScriptedBackend::new("codex", move |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: "done".into(),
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
    let sink = RecordingSink::new();
    let cfg = Arc::new(RwLock::new(Config::default_providers()));
    let mut reg = BackendRegistry::new();
    reg.register(backend);
    let runner = PipelineRunner::new(
        db.clone(),
        turns,
        cfg,
        Arc::new(RwLock::new(reg)),
        root.clone(),
        Some(global_dir),
    )
    .with_data_dir(root.join("data"))
    .with_event_sink(sink.clone());

    // Global listing only includes global workflows with scope="global".
    let global_list = runner.list_available();
    assert_eq!(global_list.len(), 2);
    assert!(global_list
        .iter()
        .all(|w| w.scope == "global" && w.workspace_id.is_none()));

    // Workspace-local [trigger] blocks are never auto-registered by load_triggers.
    assert!(runner.list_triggers().is_empty());

    // Workspace A sees global-only + overridden shared-wf + ws-a-only.
    let ws_a_list = runner.list_available_for_workspace(&ws_a.id, &ws_a_dir);
    assert_eq!(ws_a_list.len(), 3);
    let shared_a = ws_a_list.iter().find(|w| w.id == "shared-wf").unwrap();
    assert_eq!(shared_a.title, "Workspace A Override");
    assert_eq!(shared_a.scope, "workspace");
    assert_eq!(shared_a.workspace_id.as_deref(), Some(ws_a.id.as_str()));
    let local_a = ws_a_list.iter().find(|w| w.id == "ws-a-only").unwrap();
    assert_eq!(local_a.scope, "workspace");
    assert_eq!(local_a.workspace_id.as_deref(), Some(ws_a.id.as_str()));
    let global_a = ws_a_list.iter().find(|w| w.id == "global-only").unwrap();
    assert_eq!(global_a.scope, "global");
    assert!(global_a.workspace_id.is_none());

    // Workspace B sees global definitions only, never Workspace A's local workflows.
    let ws_b_list = runner.list_available_for_workspace(&ws_b.id, &ws_b_dir);
    assert_eq!(ws_b_list.len(), 2);
    assert!(ws_b_list.iter().all(|w| w.id != "ws-a-only"));
    let shared_b = ws_b_list.iter().find(|w| w.id == "shared-wf").unwrap();
    assert_eq!(shared_b.title, "Global Shared");
    assert_eq!(shared_b.scope, "global");

    // Starting ws-a-only fails in Workspace B but succeeds in Workspace A.
    let err = runner
        .start_run_idempotent(StartWorkflowRequest {
            workspace_id: Some(ws_b.id.clone()),
            workflow_id: "ws-a-only".into(),
            provider_id: "codex".into(),
            model_id: "gpt-5.3-codex".into(),
            user_goal: "Should fail in B".into(),
            ..Default::default()
        })
        .unwrap_err();
    assert!(matches!(err, WorkflowError::NotFound(_)));

    let started = runner
        .start_run_idempotent(StartWorkflowRequest {
            workspace_id: Some(ws_a.id.clone()),
            workflow_id: "ws-a-only".into(),
            provider_id: "codex".into(),
            model_id: "gpt-5.3-codex".into(),
            user_goal: "Run workspace-local workflow".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(started.run.workflow_id, "ws-a-only");
    assert_eq!(started.run.workflow_title, "Workspace A Local");
    wait_for_run_status(&db, &sink, &started.run.id, "completed").await;

    // A session for A must not silently substitute its project for the requested B.
    let mismatch = runner
        .start_run_idempotent(StartWorkflowRequest {
            session_id: started.run.session_id.clone(),
            workspace_id: Some(ws_b.id.clone()),
            workflow_id: "global-only".into(),
            expected_scope: Some("global".into()),
            provider_id: "codex".into(),
            model_id: "gpt-5.3-codex".into(),
            user_goal: "Wrong project".into(),
            ..Default::default()
        })
        .unwrap_err();
    assert!(matches!(mismatch, WorkflowError::InvalidState(_)));

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn manual_run_writes_run_json_and_exports_run_meta_and_user_goal() {
    let seen_deltas = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_deltas_cb = seen_deltas.clone();
    let (backend, _) = ScriptedBackend::new("codex", move |_idx, req| {
        if let Some(delta) = req.context_delta.clone() {
            seen_deltas_cb.lock().unwrap().push(delta);
        }
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(4);
            let _ = tx
                .send(TurnEvent::TextDelta {
                    text: "done".into(),
                })
                .await;
            let _ = tx
                .send(TurnEvent::TurnComplete {
                    stop_reason: Some("end_turn".into()),
                })
                .await;
            Ok(handle)
        })
    });
    let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

    let capture_cmd = write_test_script(
        &tmp_ws,
        "capture_meta",
        "@echo off\r\necho %COCKPIT_USER_GOAL% > \"%COCKPIT_OUT%\\goal.txt\"\r\ncopy /Y \"%COCKPIT_RUN_META%\" \"%COCKPIT_OUT%\\run-meta.json\" >nul\r\n",
        "printf '%s\\n' \"$COCKPIT_USER_GOAL\" > \"$COCKPIT_OUT/goal.txt\"\ncp \"$COCKPIT_RUN_META\" \"$COCKPIT_OUT/run-meta.json\"\n",
    );
    let def = WorkflowDefinition {
        max_auto_repairs: None,
        review_fallback: None,
        id: "manual-meta".into(),
        title: "Manual Meta".into(),
        description: String::new(),
        trigger: None,
        on_failure: None,
        worktree: None,
        steps: vec![
            WorkflowStepDef::Script {
                id: "capture".into(),
                title: "Capture Run Meta".into(),
                command: capture_cmd,
                timeout_secs: 30,
                side_effecting: false,
                capture_stdout_as: None,
                output: None,
                required_artifacts: vec!["goal.txt".into(), "run-meta.json".into()],
                revise_to: None,
            },
            WorkflowStepDef::Skill {
                id: "inspect".into(),
                title: "Inspect Run Meta".into(),
                skill: None,
                prompt: "Read run.json.".into(),
                instructions: String::new(),
                sandbox: SandboxPolicy::ReadOnly,
                fresh_context: false,
                captures_plan: false,
                include_diff: false,
                provider: None,
                provider_role: None,
                model: None,
                tier: None,
                verify: None,
                network: false,
                inputs: vec!["run.json".into(); 128],
                output: None,
                required_artifacts: Vec::new(),
                timeout_secs: 60,
                side_effecting: false,
            },
        ],
    };

    let goal = "Handle PR https://example.test/pullrequest/4501";
    let run = runner
        .start_custom_definition(
            def,
            StartWorkflowRequest {
                session_id: session_id.clone(),
                workflow_id: "manual-meta".into(),
                provider_id: "codex".into(),
                model_id: "gpt-6.2-astra".into(),
                user_goal: goal.into(),
                approved_plan_md: Some("Plan A".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let done = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    let run_dir = PathBuf::from(done.run_dir.unwrap());

    let goal_txt = std::fs::read_to_string(run_dir.join("steps/capture/latest/goal.txt")).unwrap();
    assert_eq!(goal_txt.trim(), goal);

    let meta_raw =
        std::fs::read_to_string(run_dir.join("steps/capture/latest/run-meta.json")).unwrap();
    let meta: serde_json::Value = serde_json::from_str(&meta_raw).unwrap();
    assert_eq!(meta["run_id"].as_str(), Some(run.id.as_str()));
    assert_eq!(meta["workflow_id"].as_str(), Some("manual-meta"));
    assert_eq!(meta["user_goal"].as_str(), Some(goal));
    assert_eq!(meta["approved_plan_md"].as_str(), Some("Plan A"));

    let deltas = seen_deltas.lock().unwrap();
    assert_eq!(deltas.len(), 1);
    assert!(deltas[0].contains("<cockpit_step_input path=\"run.json\">"));
    assert!(deltas[0].contains("4501"));
    assert_eq!(deltas[0].matches("<cockpit_step_input ").count(), 1);

    let _ = std::fs::remove_dir_all(&tmp_ws);
}

#[test]
fn workflow_pretty_toml_roundtrip_and_validate_all() {
    use super::schema::{
        validate_workflow_id, CountFilter, FailureHookDef, GateForm, GateSkipCondition,
        OutputSchema, OutputSpec, StandaloneTriggerDef, TriggerDef, WorkflowDefinition,
        WorkflowStepDef,
    };
    use crate::worktree::WorktreeSpec;

    assert!(validate_workflow_id("handle-comments_01").is_ok());
    assert!(validate_workflow_id("../escape").is_err());
    assert!(validate_workflow_id("has space").is_err());
    assert!(validate_workflow_id("").is_err());

    let def = WorkflowDefinition {
        max_auto_repairs: None,
        review_fallback: None,
        id: "roundtrip-wf".into(),
        title: "Roundtrip Workflow".into(),
        description: "Multi-line\ndescription with \"quotes\".".into(),
        trigger: None,
        worktree: Some(WorktreeSpec {
            enabled: true,
            base_ref: Some("origin/main".into()),
            fetch_before_create: true,
            branch_prefix: Some("cockpit/wf".into()),
            detached: false,
            cleanup: None,
            ttl_hours: Some(12),
            force_cleanup_dirty: false,
            delete_branch_on_cleanup: true,
        }),
        on_failure: Some(FailureHookDef {
            command: "echo failed".into(),
            timeout_secs: 45,
        }),
        steps: vec![
            WorkflowStepDef::Script {
                id: "fetch".into(),
                title: "Fetch".into(),
                command: "echo '{}'".into(),
                timeout_secs: 60,
                side_effecting: false,
                capture_stdout_as: None,
                output: Some(OutputSpec {
                    file: "items.json".into(),
                    schema: OutputSchema::TriageItems,
                }),
                required_artifacts: vec![],
                revise_to: None,
            },
            WorkflowStepDef::Skill {
                id: "fix".into(),
                title: "Fix".into(),
                skill: Some("code-fix".into()),
                prompt: "Line 1 with C:\\Users\\demo\\path\nLine 2 with \"quotes\"\n".into(),
                instructions: String::new(),
                sandbox: SandboxPolicy::WorkspaceWrite,
                fresh_context: true,
                captures_plan: false,
                include_diff: true,
                provider: Some("opencode".into()),
                provider_role: None,
                tier: Some(super::schema::ModelTier::Light),
                model: Some("openai/gpt-5.3-codex".into()),
                verify: Some("auto".into()),
                network: false,
                inputs: vec!["fetch/items.json".into(), "run.json".into()],
                output: Some(OutputSpec {
                    file: "findings.json".into(),
                    schema: OutputSchema::Findings,
                }),
                required_artifacts: vec![],
                timeout_secs: 900,
                side_effecting: false,
            },
            WorkflowStepDef::Count {
                id: "gate_findings".into(),
                title: "Check critical findings".into(),
                source_step: "fix".into(),
                file: "findings.json".into(),
                items_field: "items".into(),
                filter: Some(CountFilter {
                    field: "severity".into(),
                    in_values: Some(vec!["critical".into(), "high".into()]),
                    equals: None,
                }),
                max_count: 0,
                max_auto_fix_attempts: 2,
                fix_step: "fix".into(),
            },
            WorkflowStepDef::Gate {
                id: "review".into(),
                title: "Triage".into(),
                description: Some("Review items".into()),
                form: GateForm::TriageList,
                items_from: Some("fetch/items.json".into()),
                choices: vec!["fix".into(), "ignore".into()],
                revise_to: Some("fix".into()),
                skip_when: Some(GateSkipCondition {
                    source: "fetch/items.json".into(),
                    field: "empty".into(),
                    equals: serde_json::json!(true),
                }),
            },
        ],
    };

    let toml_out = def.to_pretty_toml().expect("format pretty toml");
    let parsed = WorkflowDefinition::parse_toml_unexpanded(&toml_out).expect("parse roundtrip");
    assert_eq!(parsed, def);
    let issues = parsed.validate_all(None);
    assert!(
        !issues.iter().any(|i| i.severity == "error"),
        "expected valid workflow, got: {issues:?}"
    );

    // Schema mismatch warning + provider switch fix_hint check.
    let bad_def = WorkflowDefinition {
        max_auto_repairs: None,
        review_fallback: None,
        id: "warn-wf".into(),
        title: "Warnings".into(),
        description: String::new(),
        trigger: None,
        worktree: None,
        on_failure: None,
        steps: vec![
            WorkflowStepDef::Skill {
                id: "s1".into(),
                title: "Step 1".into(),
                skill: None,
                prompt: "Hello".into(),
                instructions: String::new(),
                sandbox: SandboxPolicy::ReadOnly,
                fresh_context: false,
                captures_plan: false,
                include_diff: false,
                provider: Some("codex".into()),
                provider_role: None,
                tier: Some(super::schema::ModelTier::Light),
                model: None,
                verify: None,
                network: false,
                inputs: vec![],
                output: Some(OutputSpec {
                    file: "drafts.json".into(),
                    schema: OutputSchema::EditDrafts,
                }),
                required_artifacts: vec![],
                timeout_secs: 600,
                side_effecting: false,
            },
            WorkflowStepDef::Skill {
                id: "s2".into(),
                title: "Step 2".into(),
                skill: None,
                prompt: "Switch provider".into(),
                instructions: String::new(),
                sandbox: SandboxPolicy::ReadOnly,
                fresh_context: false,
                captures_plan: false,
                include_diff: false,
                provider: Some("opencode".into()),
                provider_role: None,
                tier: Some(super::schema::ModelTier::Light),
                model: None,
                verify: None,
                network: false,
                inputs: vec![],
                output: None,
                required_artifacts: vec![],
                timeout_secs: 600,
                side_effecting: false,
            },
            WorkflowStepDef::Gate {
                id: "g1".into(),
                title: "Mismatched gate".into(),
                description: None,
                form: GateForm::TriageList,
                items_from: Some("s1/drafts.json".into()),
                choices: vec!["fix".into()],
                revise_to: None,
                skip_when: None,
            },
        ],
    };
    let bad_issues = bad_def.validate_all(None);
    assert!(bad_issues
        .iter()
        .any(|i| i.severity == "error" && i.fix_hint.as_deref() == Some("enable_fresh_context")));
    assert!(bad_issues
        .iter()
        .any(|i| i.severity == "warning" && i.step_id.as_deref() == Some("g1")));

    // Standalone trigger roundtrip.
    let trig = StandaloneTriggerDef {
        id: "poll-pr".into(),
        title: Some("Poll PRs".into()),
        workflow_id: None,
        trigger: TriggerDef {
            kind: "script".into(),
            command: "echo '{}'".into(),
            every_minutes: 5,
            managed_poll_seconds: None,
            timeout_secs: 45,
            workspace_id: None,
            workspace_path: Some("/tmp/repo".into()),
            provider: "opencode".into(),
            model: "openai/gpt-5.3-codex".into(),
            reasoning_effort: Some("high".into()),
            allowed_workflows: vec!["roundtrip-wf".into()],
            max_concurrent_runs: 1,
            max_runs_per_window: Some(6),
            window_hours: 24,
            enabled: false,
            lock_provider: true,
            on_start_failure: Some(FailureHookDef {
                command: "echo failed".into(),
                timeout_secs: 30,
            }),
        },
    };
    let trig_toml = trig.to_pretty_toml().expect("format trigger");
    let trig_parsed: StandaloneTriggerDef = toml::from_str(&trig_toml).expect("parse trigger");
    assert_eq!(trig_parsed, trig);
}

#[tokio::test]
async fn trigger_filters_missing_workflows_and_runs_fallback_on_start_failure() {
    let root = std::env::temp_dir().join(format!("cockpit-trig-missing-{}", new_id()));
    let repo_dir = root.join("repo");
    let wf_dir = root.join("workflows");
    let triggers_dir = wf_dir.join("triggers");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&triggers_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    // Install ONLY `installed-wf`; `missing-wf` is listed in allowed_workflows but absent on disk.
    std::fs::write(
        wf_dir.join("installed-wf.toml"),
        r#"
id = "installed-wf"
title = "Installed"

[[steps]]
id = "noop"
kind = "script"
title = "Noop"
command = "echo ok"
"#,
    )
    .unwrap();

    let env_log = root.join("env.log");
    let payload_file = root.join("trigger_out.json");
    let trig_cmd = write_test_script(
        &root,
        "pull_missing_cmd",
        &format!(
            "echo avail=%COCKPIT_AVAILABLE_WORKFLOWS%^|missing=%COCKPIT_MISSING_WORKFLOWS%>>\"{}\" && type \"{}\"",
            env_log.display(),
            payload_file.display()
        ),
        &format!(
            "printf 'avail=%s|missing=%s\\n' \"$COCKPIT_AVAILABLE_WORKFLOWS\" \"$COCKPIT_MISSING_WORKFLOWS\" >> \"{}\" && cat \"{}\"",
            env_log.display(),
            payload_file.display()
        ),
    );
    let hook_log = root.join("fallback_hook.log");
    let hook_cmd = write_test_script(
        &root,
        "fallback_hook_cmd",
        &format!(
            "echo %COCKPIT_FAILURE_STATUS%^|%COCKPIT_WORKFLOW_ID%^|%COCKPIT_FAILURE_REASON%^|%COCKPIT_TRIGGER_JSON%>>\"{}\"",
            hook_log.display()
        ),
        &format!(
            "printf '%s|%s|%s|%s\\n' \"$COCKPIT_FAILURE_STATUS\" \"$COCKPIT_WORKFLOW_ID\" \"$COCKPIT_FAILURE_REASON\" \"$COCKPIT_TRIGGER_JSON\" >> \"{}\"",
            hook_log.display()
        ),
    );

    let trig_toml = format!(
        r#"
id = "partial-pull"
title = "Partial Pull"

[trigger]
kind = "script"
command = {cmd}
every_minutes = 15
workspace_path = {ws}
provider = "gemini"
model = "gemini-4-neon"
allowed_workflows = ["installed-wf", "missing-wf"]
max_concurrent_runs = 1
enabled = true

[trigger.on_start_failure]
command = {hook}
timeout_secs = 15
"#,
        cmd = serde_json::to_string(&trig_cmd).unwrap(),
        ws = serde_json::to_string(&repo_dir.display().to_string()).unwrap(),
        hook = serde_json::to_string(&hook_cmd).unwrap(),
    );
    std::fs::write(triggers_dir.join("partial-pull.toml"), trig_toml).unwrap();

    // Reject invalid on_start_failure config.
    let bad_trig: StandaloneTriggerDef = toml::from_str(&format!(
        r#"
id = "bad-hook"
[trigger]
command = "echo ok"
workspace_path = {ws}
provider = "gemini"
model = "gemini-4-neon"
allowed_workflows = ["installed-wf"]
[trigger.on_start_failure]
command = "   "
"#,
        ws = serde_json::to_string(&repo_dir.display().to_string()).unwrap(),
    ))
    .unwrap();
    assert!(bad_trig
        .trigger
        .validate(&bad_trig.id, bad_trig.workflow_id.as_deref())
        .is_err());

    let db = Arc::new(CockpitDb::open(&data_dir.join("cockpit.db")).unwrap());
    let cfg = Arc::new(RwLock::new(Config::default_providers()));
    let sink = RecordingSink::new();
    let turns = Arc::new(TurnExecutor::new(db.clone()));
    let (gem_backend, _) = ScriptedBackend::new("gemini", |_idx, _req| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    });
    let mut reg = BackendRegistry::new();
    reg.register(gem_backend);
    let runner = PipelineRunner::new(
        db.clone(),
        turns,
        cfg,
        Arc::new(RwLock::new(reg)),
        root.clone(),
        Some(wf_dir.clone()),
    )
    .with_data_dir(data_dir.clone())
    .with_event_sink(sink);

    // 1. Emit event targeting uninstalled workflow `missing-wf`:
    //    - COCKPIT_AVAILABLE_WORKFLOWS must exclude `missing-wf`
    //    - COCKPIT_MISSING_WORKFLOWS must list `missing-wf`
    //    - fallback [trigger.on_start_failure] must run even though `missing-wf.toml` does not exist.
    std::fs::write(
        &payload_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "missing-wf",
            "dedupe_key": "example:handoff-1",
            "watermark": "run-1",
            "user_goal": "Run missing workflow",
            "payload": {"run_id": "run-1"}
        })
        .to_string(),
    )
    .unwrap();
    let tick1 = runner.tick_trigger("partial-pull").await.unwrap();
    assert!(tick1.fired_run_ids.is_empty());
    assert!(
        tick1
            .skipped_reasons
            .iter()
            .any(|r| r.contains("Workflow 'missing-wf' not found")),
        "expected missing workflow start_error, got {tick1:?}"
    );

    let env_seen = std::fs::read_to_string(&env_log).unwrap();
    assert!(
        env_seen.contains("avail=installed-wf|missing=missing-wf"),
        "expected filtered available + missing env vars, got: {env_seen}"
    );

    let hook_out = std::fs::read_to_string(&hook_log).unwrap();
    assert!(
        hook_out.contains("start_failed|missing-wf|Workflow 'missing-wf' not found|")
            && hook_out.contains("trigger.json"),
        "expected fallback on_start_failure hook to fire for missing workflow, got: {hook_out}"
    );

    // 2. Emit event targeting a disallowed workflow -> fallback hook must also release the lease.
    std::fs::write(
        &payload_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "disallowed-wf",
            "dedupe_key": "example:handoff-2",
            "watermark": "run-2",
            "user_goal": "Run disallowed workflow",
            "payload": {"run_id": "run-2"}
        })
        .to_string(),
    )
    .unwrap();
    let tick2 = runner.tick_trigger("partial-pull").await.unwrap();
    assert!(tick2.fired_run_ids.is_empty());
    assert!(
        tick2
            .skipped_reasons
            .iter()
            .any(|r| r.contains("disallowed workflow 'disallowed-wf'")),
        "expected disallowed workflow error, got {tick2:?}"
    );
    let hook_out2 = std::fs::read_to_string(&hook_log).unwrap();
    assert!(
        hook_out2.contains("start_failed|disallowed-wf|")
            && hook_out2.contains("disallowed workflow 'disallowed-wf'"),
        "expected fallback on_start_failure hook for disallowed workflow, got: {hook_out2}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn lock_provider_overrides_multi_provider_steps_with_configured_tiers_and_per_event_routing()
{
    let root = std::env::temp_dir().join(format!("cockpit-lock-prov-{}", new_id()));
    let repo_dir = root.join("repo");
    let wf_dir = root.join("workflows");
    let triggers_dir = wf_dir.join("triggers");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&triggers_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    // Default codex tiers are heavy=gpt-6.3-astra, medium=gpt-6.3-astra, light=gpt-6.2-sol.
    let cfg_defaults = Config::default_providers();
    assert_eq!(
        cfg_defaults.providers["codex"].tiers.resolve("heavy"),
        Some("gpt-6.3-astra")
    );
    assert_eq!(
        cfg_defaults.providers["codex"].tiers.resolve("medium"),
        Some("gpt-6.3-astra")
    );
    assert_eq!(
        cfg_defaults.providers["codex"].tiers.resolve("light"),
        Some("gpt-6.2-sol")
    );

    // Multi-provider workflow whose defaults use opencode + gemini, tagged with heavy/medium/light tiers.
    std::fs::write(
        wf_dir.join("tiered-build.toml"),
        r#"
id = "tiered-build"
title = "Tiered Build"

[[steps]]
id = "implement"
kind = "skill"
title = "Implement"
sandbox = "workspace_write"
provider = "opencode"
model = "openai/gpt-5.3-codex"
tier = "heavy"
prompt = "Implement"

[[steps]]
id = "review"
kind = "skill"
title = "Review"
sandbox = "read_only"
provider = "gemini"
model = "gemini-4-neon"
tier = "medium"
fresh_context = true
prompt = "Review"

[[steps]]
id = "summary"
kind = "skill"
title = "Summary"
sandbox = "read_only"
provider = "opencode"
model = "openai/gpt-5.3-codex"
tier = "light"
fresh_context = true
prompt = "Summarize"
"#,
    )
    .unwrap();

    let payload_file = root.join("pull_out.json");
    let trig_cmd = write_test_script(
        &root,
        "pull_locked",
        &format!(
            "if not \"%COCKPIT_CODEX_SPEED_VERSION%\"==\"1\" exit /b 1\r\ntype \"{}\"",
            payload_file.display()
        ),
        &format!(
            "test \"$COCKPIT_CODEX_SPEED_VERSION\" = 1 && cat \"{}\"",
            payload_file.display()
        ),
    );
    std::fs::write(
        triggers_dir.join("locked-pull.toml"),
        format!(
            r#"
id = "locked-pull"
title = "Locked Pull"

[trigger]
kind = "script"
command = {cmd}
every_minutes = 15
workspace_path = {ws}
provider = "codex"
model = "gpt-6.3-astra"
lock_provider = true
allowed_workflows = ["tiered-build"]
max_concurrent_runs = 1
enabled = true
"#,
            cmd = serde_json::to_string(&trig_cmd).unwrap(),
            ws = serde_json::to_string(&repo_dir.display().to_string()).unwrap(),
        ),
    )
    .unwrap();

    // Register ONLY codex (opencode & gemini disabled/unregistered) to prove lock_provider bypasses them!
    let seen_models: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen_models.clone();
    let (codex_backend, _) = ScriptedBackend::new("codex", move |_idx, req| {
        assert!(req.codex_standard_speed);
        assert_eq!(
            serde_json::json!(req.codex_fast_until),
            "2099-01-01T00:00:00Z"
        );
        seen_clone.lock().unwrap().push(req.model_id.clone());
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
    let mut reg = BackendRegistry::new();
    reg.register(codex_backend);
    let mut cfg = Config::default_providers();
    // A workspace cannot supply or override the worker's version marker.
    cfg.workspace_defaults
        .env
        .insert("COCKPIT_CODEX_SPEED_VERSION".into(), "0".into());
    cfg.providers.get_mut("opencode").unwrap().enabled = false;
    cfg.providers.get_mut("gemini").unwrap().enabled = false;

    let db = Arc::new(CockpitDb::open(&data_dir.join("cockpit.db")).unwrap());
    let sink = RecordingSink::new();
    let turns = Arc::new(TurnExecutor::new(db.clone()));
    let runner = PipelineRunner::new(
        db.clone(),
        turns,
        Arc::new(RwLock::new(cfg)),
        Arc::new(RwLock::new(reg)),
        root.clone(),
        Some(wf_dir.clone()),
    )
    .with_data_dir(data_dir.clone())
    .with_event_sink(sink.clone());

    std::fs::write(
        &payload_file,
        serde_json::json!({
            "fire": true,
            "workflow_id": "tiered-build",
            "dedupe_key": "example:burn-1",
            "watermark": "run-burn-1",
            "provider_id": "codex",
            "model_id": "gpt-6.3-astra",
            "lock_provider": true,
            "codex_fast_until": "2099-01-01T00:00:00Z",
            "codex_standard_speed": true,
            "user_goal": "Burn Codex quota before reset"
        })
        .to_string(),
    )
    .unwrap();

    let tick = runner.tick_trigger("locked-pull").await.unwrap();
    assert_eq!(
        tick.fired_run_ids.len(),
        1,
        "expected fired run, got {tick:?}"
    );
    let run_id = &tick.fired_run_ids[0];
    let done = wait_for_run_status(&db, &sink, run_id, "completed").await;
    assert_eq!(done.status, "completed");

    let recorded = seen_models.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            "gpt-6.3-astra".to_string(),
            "gpt-6.3-astra".to_string(),
            "gpt-6.2-sol".to_string(),
        ]
    );

    // Persisted definition_json must already hold the locked provider & tiered models for crash/gate resume.
    let persisted_def: WorkflowDefinition = serde_json::from_str(&done.definition_json).unwrap();
    for (step, expected_model) in
        persisted_def
            .steps
            .iter()
            .zip(["gpt-6.3-astra", "gpt-6.3-astra", "gpt-6.2-sol"])
    {
        match step {
            WorkflowStepDef::Skill {
                provider, model, ..
            } => {
                assert_eq!(provider.as_deref(), Some("codex"));
                assert_eq!(model.as_deref(), Some(expected_model));
            }
            other => panic!("expected Skill step, got {other:?}"),
        }
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test]
async fn review_guard_survives_new_hosts_and_renamed_manual_runs() {
    exercise_review_guard(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn invalid_review_retries_require_fresh_authorization() {
    exercise_review_guard(true).await;
}

#[cfg(unix)]
async fn exercise_review_guard(invalid: bool) {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(new_id());
    std::fs::create_dir_all(&root).unwrap();
    let policy = root.join("policy");
    std::fs::write(
        &policy,
        r#"#!/usr/bin/env python3
import json, sys, pathlib
event = json.load(sys.stdin)
assert sys.argv[1:] == ["review-guard"]
assert event["trigger"]["item"] == "same"
if event["trigger"]["bad_reply"]:
    print(json.dumps(dict(action="allow", attempt_id="wrong")))
    sys.exit()
path = pathlib.Path(__file__).with_name("attempts")
attempts = path.read_text().splitlines() if path.exists() else []
key = event["attempt_id"]
if event["phase"] == "reserve":
    assert key not in attempts
    action = "stop" if len(attempts) >= 2 else "allow"
    with path.open("a") as f: print(key, file=f)
else:
    if event["trigger"]["invalid"]:
        assert event["findings"] is None
    else:
        assert event["findings"]["items"][0]["severity"] == "MAJOR"
    assert key == attempts[-1]
    action = "stop" if len(attempts) == 2 else "continue"
print(json.dumps(dict(action=action, attempt_id=key)))
"#,
    )
    .unwrap();
    std::fs::set_permissions(&policy, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut calls = 0;
    for n in 0..5 {
        let (backend, reqs) = ScriptedBackend::new("codex", move |_, _| {
            Box::pin(async move {
                let (handle, tx, _cancel) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let text = if invalid {
                        "incomplete"
                    } else {
                        r#"{"items":[{"id":"a","severity":"MAJOR","title":"Check parsing"}]}"#
                    };
                    let _ = tx.send(TurnEvent::TextDelta { text: text.into() }).await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });
        let (db, _turns, runner, sink, tmp_ws, session_id) =
            setup_harness_with_guard(backend, Some(&policy), None);
        let workflow_id = format!("manual-{n}");
        let def = WorkflowDefinition::parse_toml(&format!(
            r#"
id = "{workflow_id}"
title = "Manual"
[[steps]]
kind = "skill"
id = "renamed"
title = "Inspect"
sandbox = "read_only"
prompt = "Inspect the change"
output = {{ file = "report.json", schema = "findings" }}
"#
        ))
        .unwrap();
        let run = runner
            .start_custom_definition(
                def,
                StartWorkflowRequest {
                    workflow_id,
                    session_id,
                    provider_id: "codex".into(),
                    model_id: "gpt-5.3-codex".into(),
                    user_goal: "Check parsing".into(),
                    trigger_payload_json: Some(
                        serde_json::json!({
                            "item":"same","invalid":invalid,"bad_reply":n==4
                        })
                        .to_string(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let status = if n == 0 && !invalid {
            "completed"
        } else {
            "aborted"
        };
        let result = wait_for_run_status(&db, &sink, &run.id, status).await;
        assert!(!result.steps.iter().any(|s| s.is_escalation));
        if n == 1 && !invalid {
            let dir = result.steps[0].artifact_dir.as_ref().unwrap();
            assert!(Path::new(dir).join("review-report.json").is_file());
        }
        if n == 4 {
            assert!(result.steps[0]
                .check_output
                .as_deref()
                .unwrap()
                .contains("unavailable"));
        }
        calls += reqs.lock().unwrap().len();
        assert_eq!(calls, if n == 0 && !invalid { 1 } else { 2 });
        let _ = std::fs::remove_dir_all(tmp_ws.parent().unwrap());
    }
    assert_eq!(calls, 2);
    assert_eq!(
        std::fs::read_to_string(root.join("attempts"))
            .unwrap()
            .lines()
            .count(),
        if invalid { 5 } else { 4 }
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn findings_accept_progress_before_one_complete_valid_review_only() {
    let spec = OutputSpec {
        file: "findings.json".into(),
        schema: OutputSchema::Findings,
    };
    let raw = r#"{"items":[{"id":"f","severity":"MAJOR","title":"Guard paths"}]}"#;
    let expected = extract_and_validate_output(raw, &spec).unwrap();
    for prefix in ["I’ll inspect and return JSON.", "Review complete:\n"] {
        assert_eq!(
            extract_and_validate_output(&format!("{prefix}{raw}"), &spec).unwrap(),
            expected
        );
    }
    for prefix in [
        "I’ll inspect the files.All seven records pass.I’ll check tests.",
        "I checked `src/example` and found a problem.",
    ] {
        for lang in ["json", "JSON", ""] {
            let reply = format!("{prefix}```{lang}\n{raw}\n```");
            assert_eq!(
                extract_and_validate_output(&reply, &spec).unwrap(),
                expected
            );
        }
    }
    for bad in [
        format!("Review.```json\n{raw}"),
        format!("Review.```json\n{raw}{raw}\n```"),
        format!("Review.```json\n{}\n```", raw.replace("MAJOR", "INVALID")),
        format!("Review: {{broken {raw}"),
        format!("Review: [{raw}"),
        format!("Review: {raw}{raw}"),
        format!("Review: {raw}\n```json\n{raw}\n```"),
        format!("```json\n{raw}\n```\n```json\n{raw}\n```"),
        format!("Review: {raw} trailing text"),
        format!("Review: {}", raw.replace("MAJOR", "UNKNOWN")),
        format!("Review: {}", raw.replace("items", "wrong")),
    ] {
        assert!(extract_and_validate_output(&bad, &spec).is_err());
    }
    let other = OutputSpec {
        file: "other.json".into(),
        schema: OutputSchema::JsonObject,
    };
    assert!(extract_and_validate_output(&format!("Review: {raw}"), &other).is_err());
}
