use super::*;
use serde_json::{json, Value};

fn context(run: &WorkflowRunRecord, attempt: u32) -> Value {
    let path = Path::new(run.run_dir.as_deref().unwrap())
        .join(format!("steps/package/attempt-{attempt}/context.txt"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[tokio::test]
async fn repair_context_distinguishes_automatic_retries_from_gate_revisions() {
    let (backend, _) = recording_backend(&[]);
    let (db, _, runner, sink, ws, sid) = setup_harness(backend);
    let check = write_test_script(
        &ws,
        "validate",
        "if %COCKPIT_ATTEMPT% LSS 3 exit /b 2\r\nexit /b 0",
        "test \"$COCKPIT_ATTEMPT\" -ge 3",
    );
    let package = write_test_script(
        &ws,
        "pack",
        "echo %COCKPIT_REPAIR_CONTEXT%",
        "echo \"$COCKPIT_REPAIR_CONTEXT\"",
    );
    let def = WorkflowDefinition::parse_toml(&format!(
        r#"
id = "release"
title = "Package"
[[steps]]
kind = "skill"
id = "edit"
title = "Edit"
prompt = "Edit"
sandbox = "workspace_write"
[[steps]]
kind = "script"
id = "package"
title = "Package"
capture_stdout_as = "context.txt"
command = {}
[[steps]]
kind = "check"
id = "validate"
title = "Validate"
command = {}
max_auto_fix_attempts = 1
fix_step = "edit"
"#,
        json!(package),
        json!(check)
    ))
    .unwrap();
    let run = runner
        .start_custom_definition(def, request(&sid, "release"))
        .unwrap();
    let paused = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    assert_eq!(context(&paused, 1), Value::Null);
    assert_eq!(
        context(&paused, 2),
        json!({
            "repair_step":"edit","failed_step":"validate","failed_kind":"check",
            "failed_attempt":1,"previous_attempt":1
        })
    );
    runner
        .decide_gate(
            &run.id,
            GateDecision::Revise {
                note: "Try again manually".into(),
            },
        )
        .unwrap();
    let done = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    assert_eq!(context(&done, 3), Value::Null);
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn repair_context_records_the_exact_snapshot_before_each_count_failure() {
    const REJECTED: &str = r#"{"items":[{"id":"a","severity":"MAJOR","title":"Missing limit"}]}"#;
    let (backend, _) = recording_backend(&["A", REJECTED, "B", REJECTED, "C", r#"{"items":[]}"#]);
    let (db, _, runner, sink, ws, sid) = setup_harness(backend);
    let package = write_test_script(
        &ws,
        "pack",
        "echo %COCKPIT_REPAIR_CONTEXT%",
        "echo \"$COCKPIT_REPAIR_CONTEXT\"",
    );
    let def = WorkflowDefinition::parse_toml(&format!(
        r#"
id = "audit"
title = "Audit"
[[steps]]
kind = "skill"
id = "edit"
title = "Edit"
prompt = "Edit"
sandbox = "workspace_write"
[[steps]]
kind = "script"
id = "package"
title = "Package"
capture_stdout_as = "context.txt"
command = {}
[[steps]]
kind = "skill"
id = "inspect"
title = "Inspect"
prompt = "Inspect"
sandbox = "read_only"
output = {{file="issues.json",schema="findings"}}
[[steps]]
kind = "count"
id = "issues"
title = "Issues"
source_step = "inspect"
file = "issues.json"
max_auto_fix_attempts = 2
fix_step = "edit"
"#,
        json!(package)
    ))
    .unwrap();
    let run = runner
        .start_custom_definition(def, request(&sid, "audit"))
        .unwrap();
    let done = wait_for_run_status(&db, &sink, &run.id, "completed").await;
    for i in [1, 2] {
        assert_eq!(
            context(&done, i + 1),
            json!({
                "repair_step":"edit","failed_step":"issues","failed_kind":"count",
                "failed_attempt":i,"previous_attempt":i
            })
        );
    }
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

async fn check_progress_escalation(review: bool, same_writer: bool) {
    const REJECTED: &str = r#"{"items":[{"id":"one","severity":"MAJOR","title":"Missing limit"}]}"#;
    let (backend, seen) = if review {
        recording_backend(&["First", REJECTED, "Repair", "Revision", r#"{"items":[]}"#])
    } else {
        recording_backend(&["First", "Repair", "Revision"])
    };
    let (db, _, runner, sink, ws, sid) = setup_harness(backend);
    let package = write_test_script(
        &ws,
        "pack",
        "echo %COCKPIT_REPAIR_CONTEXT%",
        "echo \"$COCKPIT_REPAIR_CONTEXT\"",
    );
    let progress = write_test_script(
        &ws,
        "progress",
        "if not %COCKPIT_ATTEMPT%==2 exit /b 0\r\necho Unchanged files\r\nexit /b 3",
        "if test \"$COCKPIT_ATTEMPT\" = 2; then echo 'Unchanged files'; exit 3; fi",
    );
    let (failure, reason) = if review {
        (
            r#"
[[steps]]
kind = "skill"
id = "inspect"
title = "Inspect"
prompt = "Inspect"
sandbox = "read_only"
output = {file="issues.json",schema="findings"}
[[steps]]
kind = "count"
id = "validate"
title = "Validate"
source_step = "inspect"
file = "issues.json"
"#
            .to_owned(),
            "Missing limit",
        )
    } else {
        let validate = write_test_script(
            &ws,
            "validate",
            "if not %COCKPIT_ATTEMPT%==1 exit /b 0\r\necho Invalid format\r\nexit /b 17",
            "if test \"$COCKPIT_ATTEMPT\" = 1; then echo 'Invalid format'; exit 17; fi",
        );
        (
            format!(
                r#"
[[steps]]
kind = "check"
id = "validate"
title = "Validate"
command = {}
"#,
                json!(validate)
            ),
            "Invalid format",
        )
    };
    let def = WorkflowDefinition::parse_toml(&format!(
        r#"
id = "publication"
title = "Publication"
[[steps]]
kind = "skill"
id = "edit"
title = "Edit"
prompt = "Edit"
sandbox = "workspace_write"
fresh_context = true
[[steps]]
kind = "script"
id = "package"
title = "Package"
capture_stdout_as = "context.txt"
command = {}
[[steps]]
kind = "check"
id = "progress"
title = "Check progress"
command = {}
max_auto_fix_attempts = 0
fix_step = "{}"
{failure}
max_auto_fix_attempts = 1
fix_step = "edit"
"#,
        json!(package),
        json!(progress),
        if same_writer { "edit" } else { "" },
    ))
    .unwrap();
    let run = runner
        .start_custom_definition(def, request(&sid, "publication"))
        .unwrap();
    let paused = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    let original = paused
        .steps
        .iter()
        .find(|s| s.step_id == "validate")
        .unwrap();
    let progress = paused
        .steps
        .iter()
        .rev()
        .find(|s| s.step_id == "progress")
        .unwrap();
    let gate = paused.steps.last().unwrap();
    assert_eq!(gate.step_id, "progress_escalation");
    assert_eq!(progress.check_exit_code, Some(3));
    assert_eq!(
        progress.check_output.as_deref().unwrap().trim(),
        "Unchanged files"
    );
    assert_eq!(context(&paused, 2)["failed_step"], "validate");
    assert!(!context(&paused, 2).to_string().contains(reason));
    let detail = gate.check_output.as_deref().unwrap();
    assert!(detail.contains("Unchanged files"));
    if same_writer {
        assert_eq!(gate.check_command, original.check_command);
        assert_eq!(gate.check_exit_code, original.check_exit_code);
        assert!(detail.contains(reason));
        runner
            .decide_gate(
                &run.id,
                GateDecision::Revise {
                    note: "Fix it now".into(),
                },
            )
            .unwrap();
        wait_for_run_status(&db, &sink, &run.id, "completed").await;
        let calls = seen.lock().unwrap();
        let revision = &calls[if review { 3 } else { 2 }];
        assert!(revision.provider_session_id.is_none());
        let delta = revision.context_delta.as_deref().unwrap();
        assert!(delta.contains("Fix it now"));
        assert!(delta.contains("Unchanged files"));
        assert!(delta.contains(reason));
    } else {
        assert_eq!(gate.check_command, progress.check_command);
        assert_eq!(gate.check_exit_code, progress.check_exit_code);
        assert!(!detail.contains(reason));
        runner
            .decide_gate(&run.id, GateDecision::Abort { note: None })
            .unwrap();
    }
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn paused_repair_preserves_the_failed_check_for_a_fresh_revision() {
    check_progress_escalation(false, true).await;
}

#[tokio::test]
async fn paused_repair_preserves_the_count_findings_for_a_fresh_revision() {
    check_progress_escalation(true, true).await;
}

#[tokio::test]
async fn unrelated_escalation_keeps_only_its_own_output() {
    check_progress_escalation(false, false).await;
}
