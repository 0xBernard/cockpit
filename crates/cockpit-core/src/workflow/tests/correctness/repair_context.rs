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
