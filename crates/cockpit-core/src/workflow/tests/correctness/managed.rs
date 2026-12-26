use super::*;
use crate::store::{format_unix_rfc3339, now_unix_secs};

const FLOW: &str = r#"
id = "owned"
title = "Managed fixture"
[worktree]
enabled = true
cleanup = "keep"
[on_failure]
command = 'echo returned >> "$COCKPIT_RUN_DIR/returns"'
"#;

fn payload(end: u64) -> String {
    serde_json::json!({"cockpit_deadline_v1":format_unix_rfc3339(end)}).to_string()
}

struct Fixture {
    db: Arc<CockpitDb>,
    turns: Arc<TurnExecutor>,
    ws: PathBuf,
    req: StartWorkflowRequest,
    sink: Arc<RecordingSink>,
}

impl Fixture {
    fn new(steps: &str) -> Self {
        let (backend, _calls) = recording_backend(&[]);
        let (db, turns, _, sink, ws, sid) = setup_harness(backend);
        init_temp_git_repo(&ws);
        std::fs::write(
            ws.parent().unwrap().join("workflows/owned.toml"),
            format!("{FLOW}\n{steps}"),
        )
        .unwrap();
        let req = StartWorkflowRequest {
            workspace_id: db.get_session_meta(&sid).unwrap().unwrap().workspace_id,
            expected_scope: Some("global".into()),
            trigger_dedupe_key: Some("lease".into()),
            trigger_payload_json: Some(payload(now_unix_secs() + 60)),
            ..request("", "owned")
        };
        Self {
            db,
            turns,
            ws,
            req,
            sink,
        }
    }

    fn runner(&self, check: Option<&str>) -> PipelineRunner {
        let root = self.ws.parent().unwrap();
        let mut cfg = Config::default_providers();
        if let Some(check) = check {
            cfg.trigger_resume_checks
                .insert("owned".into(), check.into());
        }
        PipelineRunner::new(
            self.db.clone(),
            self.turns.clone(),
            Arc::new(RwLock::new(cfg)),
            Arc::new(RwLock::new(BackendRegistry::new())),
            root.to_owned(),
            Some(root.join("workflows")),
        )
        .with_event_sink(self.sink.clone())
    }

    async fn wait(&self, id: &str, status: &str) -> WorkflowRunRecord {
        wait_for_run_status(&self.db, &self.sink, id, status).await
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.ws.parent().unwrap());
    }
}

const GATE: &str = r#"
[[steps]]
kind = "gate"
id = "owner"
title = "Explicit decision"
"#;

#[tokio::test]
async fn managed_admission_requires_real_deadline_authority_and_global_isolation() {
    let mut f = Fixture::new(GATE);
    let runner = f.runner(Some("true"));
    for check in [None, Some(" ")] {
        assert!(f.runner(check).start_run(f.req.clone()).is_err());
    }
    for bad in [
        "null",
        "false",
        "\"2099-02-30T00:00:00Z\"",
        "\"2000-01-01T00:00:00Z\"",
    ] {
        let mut req = f.req.clone();
        req.trigger_payload_json = Some(format!("{{\"cockpit_deadline_v1\":{bad}}}"));
        assert!(runner.start_run(req).is_err());
    }
    let mut req = f.req.clone();
    req.worktree = Some(Default::default());
    assert!(runner.start_run(req).is_err());
    let mut req = f.req.clone();
    req.codex_standard_speed = true;
    assert!(runner.start_run(req).is_err());
    let mut req = f.req.clone();
    req.codex_fast_until =
        serde_json::from_value(serde_json::json!("2099-01-01T00:00:00Z")).unwrap();
    assert!(runner.start_run(req).is_err());
    f.req.expected_scope = None;
    assert!(runner.start_run(f.req.clone()).is_err());
    assert!(!f.ws.parent().unwrap().join("worktrees").exists());
}

#[tokio::test]
async fn managed_deadline_alone_does_not_close_a_repair_decision() {
    for stop in [None, Some(false), Some(true)] {
        let mut f = Fixture::new(
            r#"
[[steps]]
kind = "check"
id = "verify"
title = "Verify"
command = "exit 1"
max_auto_fix_attempts = 0
"#,
        );
        let runner = f.runner(Some("true"));
        let mut data: serde_json::Value =
            serde_json::from_str(&payload(now_unix_secs() + 300)).unwrap();
        if let Some(stop) = stop {
            data["cockpit_stop_on_escalation"] = stop.into();
        }
        f.req.trigger_payload_json = Some(data.to_string());
        let run = runner.start_run(f.req.clone()).unwrap();
        let gate = f.wait(&run.id, "awaiting_decision").await;
        assert!(gate.steps.last().unwrap().is_escalation);
        runner.close_managed_gates().unwrap();
        let current = f.db.get_workflow_run(&run.id).unwrap().unwrap();
        if stop == Some(true) {
            assert_eq!(current.status, "aborted");
        } else {
            assert_eq!(current.status, "awaiting_decision");
            runner.abort_run(&run.id, None).unwrap();
        }
    }
}

#[tokio::test]
async fn managed_explicit_gate_survives_until_restart_after_cutoff() {
    let mut f = Fixture::new(GATE);
    let runner = f.runner(Some("true"));
    let end = now_unix_secs() + 3;
    f.req.trigger_payload_json = Some(payload(end));
    let run = runner.start_run(f.req.clone()).unwrap();
    f.wait(&run.id, "awaiting_decision").await;
    runner.close_managed_gates().unwrap();
    f.wait(&run.id, "awaiting_decision").await;
    drop(runner);
    while now_unix_secs() < end {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let restarted = f.runner(None);
    restarted.close_managed_gates().unwrap();
    restarted.close_managed_gates().unwrap();
    let closed = f.wait(&run.id, "aborted").await;
    assert_eq!(
        closed.steps[0].decision_note.as_deref(),
        Some("window_ended")
    );
    let returns = Path::new(closed.run_dir.as_ref().unwrap()).join("returns");
    assert_eq!(std::fs::read_to_string(returns).unwrap(), "returned\n");
}

#[tokio::test]
async fn managed_cutoff_cancels_process_group_and_fences_partial_output() {
    let mut f = Fixture::new(
        r#"
[[steps]]
kind="script"
id="write"
title="Never finish"
command='touch started; (sleep 4; touch late) & wait'
timeout_secs=30
[[steps]]
kind="script"
id="next"
title="Must not run"
command="touch next"
"#,
    );
    let runner = f.runner(Some("true"));
    f.req.trigger_payload_json = Some(payload(now_unix_secs() + 3));
    let run = runner.start_run(f.req.clone()).unwrap();
    let checkout = Path::new(run.worktree_path.as_ref().unwrap());
    let stopped = f.wait(&run.id, "unknown").await;
    assert_eq!(stopped.steps.len(), 1);
    assert!(checkout.join("started").exists());
    assert!(runner.resume_run(&run.id, true).is_err());
    tokio::time::sleep(Duration::from_millis(2300)).await;
    assert!(!checkout.join("late").exists());
    assert!(!checkout.join("next").exists());
    assert!(!f.ws.join("started").exists());
}
