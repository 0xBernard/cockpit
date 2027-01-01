use cockpit_core::{
    parsers::{parse_capture, parse_jsonl, Cli},
    TurnEvent,
};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures");
fn fixture(path: &str) -> String {
    std::fs::read_to_string(format!("{FIXTURES}/{path}")).unwrap()
}
fn text(events: &[TurnEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn agy_final_json_normalizes_session_text_and_nullable_usage() {
    let events = parse_jsonl(Cli::Agy, &fixture("agy/json.stdout.jsonl")).unwrap();
    assert!(matches!(
        &events[0],
        TurnEvent::SessionBound { provider_session_id } if !provider_session_id.is_empty()
    ));
    assert_eq!(text(&events), "OK\n");
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::UsageReport {
            input: Some(_),
            output: Some(_),
            reasoning: Some(_),
            cache_read: Some(_),
            cache_write: None,
            ..
        }
    )));
    assert!(matches!(events.last(), Some(TurnEvent::TurnComplete { .. })));
}

#[test]
fn agy_incremental_text_does_not_duplicate_final_response_or_usage() {
    let events = parse_jsonl(Cli::Agy, &fixture("agy/stream-json.stdout.jsonl")).unwrap();
    assert_eq!(text(&events), "OK\n");
    assert!(
        events
            .iter()
            .filter(|e| matches!(e, TurnEvent::TextDelta { .. }))
            .count()
            > 1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, TurnEvent::UsageReport { .. }))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, TurnEvent::SessionBound { .. }))
            .count(),
        1
    );
}

#[test]
fn agy_observed_failed_subagent_has_matching_start_and_error_result() {
    let events = parse_jsonl(Cli::Agy, &fixture("agy/subagent.stdout.jsonl")).unwrap();
    let (call_id, args) = events
        .iter()
        .find_map(|event| match event {
            TurnEvent::ToolCallStart {
                call_id,
                name,
                args_json,
                is_subagent: true,
            } if name == "invoke_subagent" => Some((call_id, args_json)),
            _ => None,
        })
        .unwrap();
    assert_eq!(args["subagents"][0]["role"], "Echo");
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolCallResult {
            call_id: result_id,
            is_error: true,
            duration_ms: Some(_),
            ..
        } if result_id == call_id
    )));
    assert!(matches!(events.last(), Some(TurnEvent::TurnComplete { .. })));
}

#[test]
fn agy_config_response_has_no_resumable_session_and_preserves_reported_zero_usage() {
    let events = parse_jsonl(Cli::Agy, &fixture("agy/config.stdout.txt")).unwrap();
    assert!(!events
        .iter()
        .any(|event| matches!(event, TurnEvent::SessionBound { .. })));
    assert!(text(&events).contains("disableSlashCommands"));
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::UsageReport {
            input: Some(0),
            output: Some(0),
            ..
        }
    )));
    assert!(matches!(events.last(), Some(TurnEvent::TurnComplete { .. })));
}

#[test]
fn codex_observed_success_jsonl_normalizes_thread_text_and_cached_usage() {
    let events = parse_jsonl(Cli::Codex, &fixture("codex/supplemental-turn.jsonl")).unwrap();
    assert!(matches!(
        &events[0],
        TurnEvent::SessionBound { provider_session_id } if provider_session_id == "01a21415-d2ae-78f2-a933-3b34ba4860fc"
    ));
    assert_eq!(text(&events), "OK");
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::UsageReport {
            input: Some(16974),
            output: Some(5),
            cache_read: Some(12288),
            cache_write: Some(0),
            reasoning: Some(0),
            ..
        }
    )));
    assert!(matches!(events.last(), Some(TurnEvent::TurnComplete { .. })));
}

#[test]
fn codex_timeout_is_terminal_even_if_process_reports_exit_zero() {
    let events = parse_capture(Cli::Codex, "", "timed out", 0, true).unwrap();
    assert!(matches!(
        events.last(),
        Some(TurnEvent::TurnError { code, .. }) if code == "process_timeout"
    ));
    assert!(!events
        .iter()
        .any(|event| matches!(event, TurnEvent::TurnComplete { .. })));
}

#[test]
fn opencode_observed_success_jsonl_normalizes_session_text_and_usage() {
    let events = parse_jsonl(Cli::OpenCode, &fixture("opencode/supplemental-turn.jsonl")).unwrap();
    assert!(matches!(
        &events[0],
        TurnEvent::SessionBound { provider_session_id } if provider_session_id == "ses_debea173affeGwMYPpFqD36Tuo"
    ));
    assert_eq!(text(&events), "OK");
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::UsageReport {
            input: Some(8569),
            output: Some(3),
            cache_read: Some(0),
            cache_write: Some(0),
            reasoning: Some(0),
            ..
        }
    )));
    assert!(matches!(
        events.last(),
        Some(TurnEvent::TurnComplete { stop_reason: Some(r) }) if r == "stop"
    ));
}

#[test]
fn opencode_startup_error_does_not_bind_empty_session() {
    let err_line = r#"{"type":"error","timestamp":1,"sessionID":"","error":{"type":"unknown","message":"PermissionDenied"}}"#;
    let events = parse_jsonl(Cli::OpenCode, err_line).unwrap();
    assert!(!events
        .iter()
        .any(|event| matches!(event, TurnEvent::SessionBound { .. })));
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::TurnError { code, message, retryable: false }
            if code == "unknown" && message.contains("PermissionDenied")
    )));
}
