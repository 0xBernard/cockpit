use super::*;
use crate::workflow::diagnostics::{interruption, sanitize};

fn failure(code: &str) -> TurnEvent {
    TurnEvent::TurnError {
        code: code.into(),
        message: "private stderr from the provider".into(),
        retryable: false,
    }
}

#[test]
fn workflow_errors_allow_only_known_codes_and_canonical_exit_statuses() {
    for (code, expected) in [
        ("process_signal_15", "The model process ended on signal 15."),
        ("turn.failed", "The provider reported a failed turn."),
        ("rate_limited", "The provider reported a rate limit."),
        (
            "stream_closed",
            "The provider connection closed before the turn finished.",
        ),
    ] {
        let mut event = failure(code);
        assert_eq!(sanitize(&mut event).as_deref(), Some(expected));
        assert!(
            matches!(event, TurnEvent::TurnError { code: c, message, .. }
            if c == code && message == expected)
        );
    }
    for code in [
        "private code",
        "process_exit_17 private",
        "process_exit_001",
        "process_exit_0",
        "process_signal_255",
    ] {
        let mut event = failure(code);
        let detail = sanitize(&mut event).unwrap();
        assert!(matches!(event, TurnEvent::TurnError { code, message, .. }
            if code == "model_error" && !message.contains("private") && message == detail));
    }
    let mut other = TurnEvent::TextDelta {
        text: "unchanged".into(),
    };
    assert!(sanitize(&mut other).is_none());
    assert!(matches!(other, TurnEvent::TextDelta { text } if text == "unchanged"));
}

#[tokio::test]
async fn failed_review_keeps_the_same_safe_reason_live_and_in_history() {
    let (backend, seen) = ScriptedBackend::new("codex", |_, _| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(4);
            tx.send(TurnEvent::SessionBound {
                provider_session_id: "review-thread".into(),
            })
            .await
            .unwrap();
            tx.send(failure("process_exit_17")).await.unwrap();
            Ok(handle)
        })
    });
    let (db, _turns, runner, sink, ws, sid) = setup_harness(backend);
    let def = WorkflowDefinition::parse_toml(
        r#"
id = "review-only"
title = "Review changes"
[[steps]]
kind = "skill"
id = "review"
title = "Review"
model = "reviewer"
sandbox = "read_only"
prompt = "Review the changes."
"#,
    )
    .unwrap();
    let run = runner
        .start_custom_definition(
            def,
            StartWorkflowRequest {
                session_id: sid,
                workflow_id: "review-only".into(),
                provider_id: "codex".into(),
                model_id: "launch-model".into(),
                user_goal: "Check this change".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let mut run = wait_for_run_status(&db, &sink, &run.id, "interrupted").await;
    let step = &run.steps[0];
    let detail = "The model process exited with code 17.";
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(step.status, "failed");
    assert_eq!(step.assistant_model_id.as_deref(), Some("reviewer"));
    assert_eq!(step.provider_session_id.as_deref(), Some("review-thread"));
    assert_eq!(step.check_output.as_deref(), Some(detail));
    assert!(sink.turn_events.lock().unwrap().iter().any(|e| matches!(&e.event,
        TurnEvent::TurnError { code, message, .. } if code == "process_exit_17" && message == detail)));
    assert_eq!(
        interruption(&run).unwrap(),
        format!("Review stopped on attempt 1. {detail} Inspect the workflow before trying again.")
    );

    // Late errors cannot overwrite a finished attempt. Stale or arbitrary
    // step output must never be promoted to a stack-level notice.
    db.fail_workflow_skill(&step.id, None, "late").unwrap();
    assert_eq!(
        db.get_workflow_run(&run.id).unwrap().unwrap().steps[0],
        *step
    );
    use crate::workflow::runner::count_failed_steps_since_last_gate;
    assert_eq!(
        count_failed_steps_since_last_gate(&run, "skill", "review"),
        1
    );
    run.steps[0].assistant_message_id = None;
    assert_eq!(
        count_failed_steps_since_last_gate(&run, "skill", "review"),
        0
    );
    run.steps[0].check_output = Some(diagnostics::timeout(120));
    assert!(interruption(&run)
        .unwrap()
        .contains("timed out after 120s."));
    run.current_step_idx += 1;
    assert!(interruption(&run).is_none());
    run.current_step_idx -= 1;
    run.steps[0].check_output = Some(format!("{detail} private command output"));
    assert!(interruption(&run).is_none());
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn codex_error_categories_come_from_codes_never_from_provider_text() {
    use crate::parsers::{parse_jsonl, Cli};
    for (code, category) in [
        ("rate_limit_exceeded", "rate_limited"),
        ("invalid_api_key", "auth"),
        ("insufficient_quota", "quota"),
        ("private error code", "turn.failed"),
    ] {
        let response = serde_json::json!({
            "type":"turn.failed", "error":{"code":code, "message":"private: rate_limit_exceeded"}
        });
        let mut events = parse_jsonl(Cli::Codex, &response.to_string()).unwrap();
        let event = events.last_mut().unwrap();
        let diagnostic = sanitize(event).unwrap();
        assert!(matches!(event, TurnEvent::TurnError {code,..} if code == category));
        assert!(!diagnostic.contains("private"));
    }
}
