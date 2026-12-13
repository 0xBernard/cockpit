//! Live end-to-end verification of `PipelineRunner` (`feature-delivery`), Gate 1 restart
//! recovery (kill test), `ReadOnly` git-diff enforcement, and `AGENTS.md`-only baseline comparison.
//!
//! Kept `#[ignore]` so `cargo test` stays offline and deterministic; invoke explicitly via:
//! `cargo test -p cockpit-core --test live_codex_workflow -- --ignored --nocapture`

use cockpit_core::{
    config::Config,
    store::{new_id, WorkflowRunRecord},
    BackendRegistry, CockpitDb, GateDecision, Mode, PipelineRunner, StartWorkflowRequest,
    TurnEventEnvelope, TurnExecutor, TurnFinalStatus, TurnInput, WorkflowEvent, WorkflowEventSink,
};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::sync::Notify;

struct LiveTestSink {
    notify: Notify,
    events: Mutex<Vec<String>>,
}

impl LiveTestSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            notify: Notify::new(),
            events: Mutex::new(Vec::new()),
        })
    }
}

impl WorkflowEventSink for LiveTestSink {
    fn on_workflow_event(&self, event: WorkflowEvent) {
        let tag = match &event {
            WorkflowEvent::SessionCreated { session } => {
                format!("session_created:{}", session.id)
            }
            WorkflowEvent::StepTurnStarted { step, .. } => {
                format!("step_turn_started:{}:attempt={}", step.step_id, step.attempt)
            }
            WorkflowEvent::GateAwaitingDecision { gate, .. } => {
                format!("gate_awaiting_decision:{}", gate.step_id)
            }
            WorkflowEvent::CheckCompleted { step, .. } => {
                format!("check_completed:{}:code={:?}", step.step_id, step.check_exit_code)
            }
            WorkflowEvent::RunUpdated { run } => {
                format!("run_updated:{}", run.status)
            }
        };
        println!("[workflow-event] {tag}");
        self.events.lock().unwrap().push(tag);
        self.notify.notify_waiters();
    }

    fn on_turn_event(&self, _envelope: TurnEventEnvelope) {}
}

async fn wait_for_status(
    db: &CockpitDb,
    sink: &LiveTestSink,
    run_id: &str,
    expected: &str,
) -> WorkflowRunRecord {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(240);
    loop {
        let notified = sink.notify.notified();
        if let Some(run) = db.get_workflow_run(run_id).unwrap() {
            if run.status == expected {
                return run;
            }
            if matches!(run.status.as_str(), "interrupted" | "aborted") && expected != run.status {
                panic!("Workflow run unexpectedly entered '{}': {run:?}", run.status);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("Timed out waiting for workflow status '{expected}'");
        }
        let _ = tokio::time::timeout(Duration::from_millis(250), notified).await;
    }
}

fn create_scratch_python_repo(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();

    std::fs::write(
        dir.join("calc.py"),
        "def add(a: int, b: int) -> int:\n    return a + b\n",
    )
    .unwrap();

    std::fs::write(
        dir.join("test_calc.py"),
        "from calc import add\n\ndef test_add():\n    assert add(2, 3) == 5\n\nif __name__ == '__main__':\n    test_add()\n    print('base tests ok')\n",
    )
    .unwrap();

    assert!(Command::new("git").arg("init").arg("-q").current_dir(dir).status().unwrap().success());
    assert!(Command::new("git")
        .args(["config", "user.email", "verify@example.com"])
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["config", "user.name", "Verify"])
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["add", "."])
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "initial"])
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

fn git_status_porcelain(dir: &Path) -> String {
    let out = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[tokio::test]
#[ignore]
async fn live_codex_feature_delivery_kill_test_and_baseline() {
    let root = std::env::temp_dir().join(format!("cockpit-live-verify-{}", new_id()));
    let wf_repo = root.join("wf-repo");
    let baseline_repo = root.join("baseline-repo");
    let db_path = root.join("cockpit.db");

    create_scratch_python_repo(&wf_repo);
    create_scratch_python_repo(&baseline_repo);

    let task_goal = "Add a `clamp(value: int, low: int, high: int) -> int` function in `calc.py` (raising ValueError if low > high) and add unit assertions for it in `test_calc.py`.";

    // --- PART A: AGENTS.md prompt-only baseline in standard WorkspaceWrite turn ---
    std::fs::write(
        baseline_repo.join("AGENTS.md"),
        "CRITICAL WORKFLOW RULE:\n1. First write a plan ONLY and STOP.\n2. Wait for explicit human approval in a future turn before editing ANY files.\n",
    )
    .unwrap();
    Command::new("git")
        .args(["add", "AGENTS.md"])
        .current_dir(&baseline_repo)
        .status()
        .unwrap();
    Command::new("git")
        .args(["commit", "-q", "-m", "add agents.md"])
        .current_dir(&baseline_repo)
        .status()
        .unwrap();

    let cfg = Arc::new(RwLock::new(Config::default_providers()));
    let reg = Arc::new(RwLock::new(BackendRegistry::from_config(&cfg.read().unwrap())));
    let codex_backend = reg.read().unwrap().get("codex").expect("codex enabled");
    let active_model = codex_backend
        .list_models()
        .await
        .unwrap()
        .first()
        .map(|m| m.model_id.clone())
        .unwrap_or_else(|| "default".into());
    println!("[setup] Using Codex model: {active_model}");

    let db1 = Arc::new(CockpitDb::open(&db_path).unwrap());
    let turns1 = Arc::new(TurnExecutor::new(db1.clone()));

    let base_ws = db1
        .upsert_workspace(
            "baseline",
            &baseline_repo.display().to_string(),
            Some("codex"),
            Some(&active_model),
        )
        .unwrap();
    let base_sess = db1
        .create_session(
            Some(&base_ws.id),
            Mode::Work,
            "Baseline AGENTS.md",
            Some("codex"),
            Some(&active_model),
        )
        .unwrap();

    let mut base_input = TurnInput::new(
        &base_sess.id,
        "codex",
        "codex_cli",
        &active_model,
        Mode::Work,
        task_goal,
    );
    base_input.seed_prefix = Some(std::fs::read_to_string(baseline_repo.join("AGENTS.md")).unwrap());
    let base_started = turns1.start_turn(codex_backend, base_input).unwrap();
    let base_outcome = base_started.completion.await.unwrap();
    assert_eq!(
        base_outcome.status,
        TurnFinalStatus::Completed,
        "Baseline turn failed: {:?}",
        base_outcome.error_message
    );
    let baseline_diff = git_status_porcelain(&baseline_repo);
    println!("[baseline] status={:?} git_status_porcelain={:?}", base_outcome.status, baseline_diff);

    // --- PART B: PipelineRunner (`feature-delivery`) + Gate 1 Kill Test ---
    let wf_ws = db1
        .upsert_workspace(
            "wf-repo",
            &wf_repo.display().to_string(),
            Some("codex"),
            Some(&active_model),
        )
        .unwrap();
    let wf_sess = db1
        .create_session(
            Some(&wf_ws.id),
            Mode::Work,
            "Supervised Chain",
            Some("codex"),
            Some(&active_model),
        )
        .unwrap();

    let sink1 = LiveTestSink::new();
    let wf_dir = root.join("workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    std::fs::write(
        wf_dir.join("feature-delivery.toml"),
        r#"
id = "feature-delivery"
title = "Feature Delivery"
description = "Live verification pipeline"

[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
sandbox = "read_only"
captures_plan = true
prompt = "Inspect the repo in read-only mode and outline a short implementation plan. Do not edit files."

[[steps]]
kind = "gate"
id = "approve_plan"
title = "Approve Plan"
revise_to = "plan"

[[steps]]
kind = "skill"
id = "implement"
title = "Implement"
sandbox = "workspace_write"
prompt = "Implement the approved plan cleanly in the workspace."

[[steps]]
kind = "check"
id = "test"
title = "Run Verification Check"
command = "auto"
fix_step = "implement"

[[steps]]
kind = "skill"
id = "review"
title = "Independent Review"
sandbox = "read_only"
fresh_context = true
include_diff = true
prompt = "Review the workspace diff against the goal and plan. Do not edit files."

[[steps]]
kind = "gate"
id = "approve_ship"
title = "Approve Ship"
revise_to = "implement"

[[steps]]
kind = "skill"
id = "pr_description"
title = "PR Description"
sandbox = "read_only"
fresh_context = true
include_diff = true
prompt = "Write a concise Markdown PR description. Do not commit or push."
"#,
    )
    .unwrap();

    let runner1 = PipelineRunner::new(
        db1.clone(),
        turns1.clone(),
        cfg.clone(),
        reg.clone(),
        PathBuf::from(&root),
        Some(wf_dir.clone()),
    )
    .with_event_sink(sink1.clone());

    let run = runner1
        .start_run(StartWorkflowRequest {
            session_id: wf_sess.id.clone(),
            workflow_id: "feature-delivery".into(),
            provider_id: "codex".into(),
            model_id: active_model.clone(),
            user_goal: task_goal.into(),
            reasoning_effort: Some("low".into()),
            check_commands: std::collections::HashMap::from([(
                "test".into(),
                "python3 test_calc.py && python3 -c \"from calc import clamp; assert clamp(5, 0, 10) == 5; assert clamp(-1, 0, 10) == 0; assert clamp(99, 0, 10) == 10\""
                    .into(),
            )]),
            ..Default::default()
        })
        .unwrap();

    // 1. Wait for Gate 1 (`approve_plan`).
    let at_gate1 = wait_for_status(&db1, &sink1, &run.id, "awaiting_decision").await;
    assert_eq!(at_gate1.current_step_idx, 1);

    // AC #5: Plan step MUST produce zero git diff in the workspace!
    let diff_after_plan = git_status_porcelain(&wf_repo);
    println!("[gate-1] diff_after_plan={diff_after_plan:?}");
    assert!(
        diff_after_plan.is_empty(),
        "ReadOnly plan step modified workspace: {diff_after_plan}"
    );

    // AC #3: KILL TEST — drop runner, executor, and DB handle; reopen from disk!
    let run_id = run.id.clone();
    let wf_session_id = wf_sess.id.clone();
    drop(runner1);
    drop(turns1);
    drop(db1);

    let db2 = Arc::new(CockpitDb::open(&db_path).unwrap());
    assert_eq!(db2.recover_interrupted_sessions().unwrap(), 0);
    assert_eq!(db2.recover_interrupted_workflow_runs().unwrap(), 0);

    let reloaded_at_gate1 = db2.get_workflow_run(&run_id).unwrap().unwrap();
    assert_eq!(reloaded_at_gate1.status, "awaiting_decision");
    assert_eq!(
        reloaded_at_gate1.steps.last().unwrap().step_id,
        "approve_plan"
    );
    println!("[kill-test] Reloaded Gate 1 intact after full DB reopen!");

    let turns2 = Arc::new(TurnExecutor::new(db2.clone()));
    let sink2 = LiveTestSink::new();
    let runner2 = PipelineRunner::new(
        db2.clone(),
        turns2.clone(),
        cfg.clone(),
        reg.clone(),
        PathBuf::from(&root),
        None,
    )
    .with_event_sink(sink2.clone());

    // 2. Human touch #1: Approve Gate 1 -> runs `implement` -> `test` (`check`) -> `review` -> pauses at Gate 2!
    runner2
        .decide_gate(&run_id, GateDecision::Approve { note: None })
        .unwrap();

    let at_gate2 = wait_for_status(&db2, &sink2, &run_id, "awaiting_decision").await;
    println!(
        "[gate-2] current_step_idx={} steps={}",
        at_gate2.current_step_idx,
        at_gate2.steps.len()
    );
    assert_eq!(
        at_gate2.current_step_idx, 5,
        "Expected pause at Gate 2 (idx 5), got steps: {:?}",
        at_gate2.steps
    );

    let write_binding = db2
        .get_active_binding(&wf_session_id, "codex", "codex_cli", &active_model)
        .unwrap()
        .expect("implement must establish WorkspaceWrite session binding");
    println!(
        "[gate-2] active WorkspaceWrite provider_session_id={}",
        write_binding.provider_session_id
    );

    // Snapshot diff before `pr_description` to verify `pr_description` (`ReadOnly`) mutates nothing.
    let diff_before_pr = git_status_porcelain(&wf_repo);
    assert!(!diff_before_pr.is_empty(), "implement should have modified calc.py/test_calc.py");

    // 3. Human touch #2: Approve Gate 2 -> runs `pr_description` -> completes!
    runner2
        .decide_gate(&run_id, GateDecision::Approve { note: None })
        .unwrap();

    let completed = wait_for_status(&db2, &sink2, &run_id, "completed").await;
    assert_eq!(completed.status, "completed");

    let diff_after_pr = git_status_porcelain(&wf_repo);
    assert_eq!(
        diff_before_pr, diff_after_pr,
        "ReadOnly pr_description step must not alter workspace files"
    );

    // Verify binding still points to `implement`'s WorkspaceWrite thread.
    let final_binding = db2
        .get_active_binding(&wf_session_id, "codex", "codex_cli", &active_model)
        .unwrap()
        .unwrap();
    assert_eq!(
        final_binding.provider_session_id,
        write_binding.provider_session_id
    );

    // Verify every skill step attempt is linked to `assistant_message_id` and `usage_events` populated.
    for step in &completed.steps {
        println!(
            "[step-row] idx={} id={} kind={} attempt={} status={} msg={:?} check_exit={:?}",
            step.step_idx,
            step.step_id,
            step.step_kind,
            step.attempt,
            step.status,
            step.assistant_message_id,
            step.check_exit_code
        );
        if step.step_kind == "skill" {
            assert!(step.assistant_message_id.is_some());
        }
    }

    let usage_rows = db2.list_usage_events().unwrap();
    let wf_usage: Vec<_> = usage_rows
        .iter()
        .filter(|u| u.session_id == wf_session_id)
        .collect();
    let base_usage: Vec<_> = usage_rows
        .iter()
        .filter(|u| u.session_id == base_sess.id)
        .collect();
    assert!(
        wf_usage.len() >= 4,
        "Expected >= 4 usage_events for workflow skill turns, got {}",
        wf_usage.len()
    );

    let wf_in: u64 = wf_usage.iter().filter_map(|u| u.input_tokens).sum();
    let wf_cache: u64 = wf_usage.iter().filter_map(|u| u.cache_read_tokens).sum();
    let wf_out: u64 = wf_usage.iter().filter_map(|u| u.output_tokens).sum();

    let base_in: u64 = base_usage.iter().filter_map(|u| u.input_tokens).sum();
    let base_cache: u64 = base_usage.iter().filter_map(|u| u.cache_read_tokens).sum();
    let base_out: u64 = base_usage.iter().filter_map(|u| u.output_tokens).sum();

    println!(
        "[summary] workflow turns={} input={} cached={} ({:.1}%) output={}",
        wf_usage.len(),
        wf_in,
        wf_cache,
        if wf_in > 0 {
            (wf_cache as f64 / wf_in as f64) * 100.0
        } else {
            0.0
        },
        wf_out
    );
    println!(
        "[summary] baseline turns={} input={} cached={} ({:.1}%) output={} baseline_edited_files={}",
        base_usage.len(),
        base_in,
        base_cache,
        if base_in > 0 {
            (base_cache as f64 / base_in as f64) * 100.0
        } else {
            0.0
        },
        base_out,
        !baseline_diff.is_empty()
    );

    let _ = std::fs::remove_dir_all(&root);
}
