use cockpit_core::{parsers::{parse_capture, parse_jsonl, Cli}, TurnEvent};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures");
fn fixture(path: &str) -> String { std::fs::read_to_string(format!("{FIXTURES}/{path}")).unwrap() }
fn text(events: &[TurnEvent]) -> String {
    events.iter().filter_map(|event| match event { TurnEvent::TextDelta { text } => Some(text.as_str()), _ => None }).collect()
}

#[test]
fn agy_final_json_normalizes_session_text_and_nullable_usage() {
    let events = parse_jsonl(Cli::Agy, &fixture("agy/json.stdout.jsonl")).unwrap();
    assert!(matches!(&events[0], TurnEvent::SessionBound { provider_session_id } if !provider_session_id.is_empty()));
    assert_eq!(text(&events), "OK\n");
    assert!(events.iter().any(|event| matches!(event, TurnEvent::UsageReport { input: Some(_), output: Some(_), reasoning: Some(_), cache_read: Some(_), cache_write: None, .. })));
    assert!(matches!(events.last(), Some(TurnEvent::TurnComplete { .. })));
}

#[test]
fn agy_incremental_text_does_not_duplicate_final_response_or_usage() {
    let events = parse_jsonl(Cli::Agy, &fixture("agy/stream-json.stdout.jsonl")).unwrap();
    assert_eq!(text(&events), "OK\n");
    assert!(events.iter().filter(|e| matches!(e, TurnEvent::TextDelta { .. })).count() > 1);
    assert_eq!(events.iter().filter(|e| matches!(e, TurnEvent::UsageReport { .. })).count(), 1);
    assert_eq!(events.iter().filter(|e| matches!(e, TurnEvent::SessionBound { .. })).count(), 1);
}

#[test]
fn agy_observed_failed_subagent_has_matching_start_and_error_result() {
    let events = parse_jsonl(Cli::Agy, &fixture("agy/subagent.stdout.jsonl")).unwrap();
    let (call_id, args) = events.iter().find_map(|event| match event {
        TurnEvent::ToolCallStart { call_id, name, args_json, is_subagent: true } if name == "invoke_subagent" => Some((call_id, args_json)), _ => None
    }).unwrap();
    assert_eq!(args["subagents"][0]["role"], "Echo");
    assert!(events.iter().any(|event| matches!(event, TurnEvent::ToolCallResult {call_id: result_id, is_error: true, duration_ms: Some(_), ..} if result_id == call_id)));
    // Tool failure does not make the otherwise completed driver turn fail.
    assert!(matches!(events.last(), Some(TurnEvent::TurnComplete { .. })));
}

#[test]
fn opencode_actual_startup_error_does_not_bind_empty_session() {
    let events = parse_jsonl(Cli::OpenCode, &fixture("opencode/turn.stdout.jsonl")).unwrap();
    assert!(!events.iter().any(|event| matches!(event, TurnEvent::SessionBound { .. })));
    assert!(events.iter().any(|event| matches!(event, TurnEvent::TurnError { code, message, retryable: false } if code == "unknown" && message.contains("PermissionDenied"))));
}

#[test]
fn codex_actual_failed_capture_reports_process_failure() {
    let meta: serde_json::Value = serde_json::from_str(&fixture("codex/turn.meta.json")).unwrap();
    let exit_code = meta["exit_code"].as_i64().unwrap() as i32;
    assert_ne!(exit_code, 0, "If the probe succeeds, replace this failure-only assertion with observed schema assertions");
    let events = parse_capture(Cli::Codex, &fixture("codex/turn.stdout.jsonl"), &fixture("codex/turn.stderr.txt"), exit_code, false).unwrap();
    assert!(matches!(events.last(), Some(TurnEvent::TurnError { code, message, .. }) if code.starts_with("process_exit_") && !message.is_empty()));
}

#[test]
fn codex_timeout_is_terminal_even_if_process_reports_exit_zero() {
    let meta: serde_json::Value = serde_json::from_str(&fixture("codex/ephemeral-turn.meta.json")).unwrap();
    assert_eq!(meta["timed_out"], true);
    let events = parse_capture(Cli::Codex, &fixture("codex/ephemeral-turn.stdout.jsonl"), &fixture("codex/ephemeral-turn.stderr.txt"), meta["exit_code"].as_i64().unwrap() as i32, true).unwrap();
    assert!(matches!(events.last(), Some(TurnEvent::TurnError { code, .. }) if code == "process_timeout"));
    assert!(!events.iter().any(|event| matches!(event, TurnEvent::TurnComplete { .. })));
}

#[test]
fn agy_config_response_has_no_resumable_session_and_preserves_reported_zero_usage() {
    let events = parse_jsonl(Cli::Agy, &fixture("agy/config.stdout.txt")).unwrap();
    assert!(!events.iter().any(|event| matches!(event, TurnEvent::SessionBound { .. })));
    assert!(text(&events).contains("disableSlashCommands"));
    assert!(events.iter().any(|event| matches!(event, TurnEvent::UsageReport { input: Some(0), output: Some(0), .. })));
    assert!(matches!(events.last(), Some(TurnEvent::TurnComplete { .. })));
}

#[test]
fn opencode_standalone_retry_also_normalizes_observed_startup_error() {
    let events = parse_jsonl(Cli::OpenCode, &fixture("opencode/standalone-turn.stdout.jsonl")).unwrap();
    assert!(matches!(&events[..], [TurnEvent::TurnError { message, .. }] if message.contains("PermissionDenied")));
}
