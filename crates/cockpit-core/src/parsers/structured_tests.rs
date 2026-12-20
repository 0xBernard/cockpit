use super::*;

const RESULT: &str = r#"{"items":[]}"#;
const DONE: &str = r#"{"type":"turn.completed","usage":{"input_tokens":7,"output_tokens":4}}"#;
const TOOL: &str = r#"{"type":"item.started","item":{"id":"t","type":"command_execution"}}"#;
const DELTA: &str =
    r#"{"type":"item.delta","item":{"id":"b","type":"agent_message"},"delta":"{\"items\":[]}"}"#;

fn message(id: &str, text: &str) -> String {
    serde_json::json!({
        "type": "item.completed",
        "item": {"id": id, "type": "agent_message", "text": text}
    })
    .to_string()
}

fn text(events: &[TurnEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn structured_review_keeps_non_text_events_and_emits_only_the_final_answer() {
    let mut parser = StreamParser::codex(true);
    let mut events = Vec::new();
    for line in [
        message("a", "I'll read both files.").as_str(),
        r#"{"type":"item.completed","item":{"id":"r","type":"reasoning","text":"Inspect tests"}}"#,
        TOOL,
        r#"{"type":"item.completed","item":{"id":"t","type":"command_execution","exit_code":0}}"#,
        DELTA,
        message("b", RESULT).as_str(),
    ] {
        events.extend(parser.feed_line(line).unwrap());
    }
    assert!(text(&events).is_empty());
    assert!(events
        .iter()
        .any(|e| matches!(e, TurnEvent::ReasoningDelta { .. })));
    assert!(events
        .iter()
        .any(|e| matches!(e, TurnEvent::ToolCallStart { .. })));
    assert!(events
        .iter()
        .any(|e| matches!(e, TurnEvent::ToolCallResult { .. })));
    let completed = parser.feed_line(DONE).unwrap();
    assert_eq!(text(&completed), [RESULT]);
    assert!(completed.iter().any(|e| matches!(
        e,
        TurnEvent::UsageReport {
            input: Some(7),
            output: Some(4),
            ..
        }
    )));
    assert!(matches!(
        completed.last(),
        Some(TurnEvent::TurnComplete { .. })
    ));
}

#[test]
fn a_superseded_or_interrupted_result_cannot_clear_review() {
    for later in [
        message("b", "Review incomplete").as_str(),
        message("b", "```json\n{\"items\":[]}\n```\nStill checking").as_str(),
        message("b", "[]").as_str(),
        r#"{"type":"item.completed","item":{"type":"agent_message","phase":"commentary","text":"{}"}}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","status":"failed","text":"{}"}}"#,
        r#"{"type":"turn.completed","status":"cancelled"}"#,
        r#"{"type":"turn.completed","error":"incomplete"}"#,
        TOOL,
        DELTA,
        r#"{"type":"item.completed","item":{"id":"b","type":"agent_message"}}"#,
        r#"{"type":"item.completed","item":"#,
    ] {
        let mut parser = StreamParser::codex(true);
        assert!(text(&parser.feed_line(&message("a", RESULT)).unwrap()).is_empty());
        if let Ok(events) = parser.feed_line(later) {
            assert!(text(&events).is_empty(), "{later}");
        }
        assert!(text(&parser.feed_line(DONE).unwrap()).is_empty(), "{later}");
    }
}

#[test]
fn failed_turn_never_publishes_pending_text() {
    let mut parser = StreamParser::codex(true);
    let mut events = parser.feed_line(&message("a", RESULT)).unwrap();
    events.extend(
        parser
            .feed_line(r#"{"type":"turn.failed","error":"interrupted"}"#)
            .unwrap(),
    );
    assert!(text(&events).is_empty());
    assert!(events
        .iter()
        .any(|e| matches!(e, TurnEvent::TurnError { .. })));
}

#[test]
fn a_whole_json_or_untyped_fence_requires_explicit_turn_completion() {
    for lang in ["json", ""] {
        let mut parser = StreamParser::codex(true);
        let reply = format!("```{lang}\n{RESULT}\n```");
        assert!(text(&parser.feed_line(&message("a", &reply)).unwrap()).is_empty());
        assert_eq!(text(&parser.feed_line(DONE).unwrap()).len(), 1);
    }
}

#[test]
fn ordinary_chat_still_streams_progress_and_deduplicates_completed_text() {
    let mut parser = StreamParser::codex(false);
    assert_eq!(
        text(&parser.feed_line(&message("a", "Reading")).unwrap()),
        ["Reading"]
    );
    assert_eq!(text(&parser.feed_line(DELTA).unwrap()), [RESULT]);
    assert!(text(&parser.feed_line(&message("b", RESULT)).unwrap()).is_empty());
    assert!(text(&parser.feed_line(DONE).unwrap()).is_empty());
}

#[test]
fn one_terminal_json_fence_can_touch_a_preamble_but_never_hide_findings() {
    let major =
        r#"{"items":[{"id":"parser","severity":"MAJOR","title":"Import bypasses parser"}]}"#;
    for body in [RESULT, major] {
        let mut parser = StreamParser::codex(true);
        let reply = format!("I'll read both files and check acceptance.```json\r\n{body}\r\n```");
        assert!(text(&parser.feed_line(&message("final", &reply)).unwrap()).is_empty());
        assert_eq!(text(&parser.feed_line(DONE).unwrap()), [body]);
    }
    for reply in [
        format!("Example.```json\n{RESULT}\n```\nFurther issues remain."),
        format!("```json\n{major}\n```\n```json\n{RESULT}\n```"),
        format!("{major}\nAnother take.```json\n{RESULT}\n```"),
        format!("First take.```json\n{major}\n```\nAnd.```json\n{RESULT}\n```"),
        format!("Prose and raw JSON {RESULT}"),
        format!("Reading.```\n{RESULT}\n```"),
        format!("Reading.```json\n{RESULT}"),
    ] {
        let mut parser = StreamParser::codex(true);
        parser.feed_line(&message("final", &reply)).unwrap();
        assert!(text(&parser.feed_line(DONE).unwrap()).is_empty(), "{reply}");
    }
}

#[test]
fn structured_failure_preserves_usage_and_the_reason_for_stopping() {
    for (line, expected) in [
        (
            r#"{"type":"turn.completed","status":"failed","usage":{"input_tokens":9}}"#,
            "turn.failed",
        ),
        (
            r#"{"type":"turn.completed","status":"canceled","usage":{"input_tokens":9}}"#,
            "cancelled",
        ),
        (
            r#"{"type":"item.completed","item":{"type":"agent_message","status":"incomplete","text":"{}"}}"#,
            "turn.failed",
        ),
        (
            r#"{"type":"item.completed","item":{"type":"agent_message","phase":"final_answer","error":{"code":"rate_limit_exceeded"}}}"#,
            "rate_limited",
        ),
        (
            r#"{"type":"item.completed","item":{"type":"agent_message","status":"cancelled"}}"#,
            "cancelled",
        ),
    ] {
        let mut parser = StreamParser::codex(true);
        parser.feed_line(&message("a", RESULT)).unwrap();
        let events = parser.feed_line(line).unwrap();
        assert!(text(&events).is_empty());
        if line.contains("usage") {
            assert!(matches!(
                events.first(),
                Some(TurnEvent::UsageReport { input: Some(9), .. })
            ));
        }
        match events.last() {
            Some(TurnEvent::TurnComplete { stop_reason }) => {
                assert_eq!(expected, "cancelled");
                assert_eq!(stop_reason.as_deref(), Some("cancelled"));
            }
            Some(TurnEvent::TurnError { code, .. }) => assert_eq!(code, expected),
            _ => panic!("missing terminal event for {line}"),
        }
    }
}

#[test]
fn a_recoverable_tool_error_does_not_end_a_structured_review() {
    let mut parser = StreamParser::codex(true);
    let events = parser.feed_line(
        r#"{"type":"item.completed","item":{"id":"t","type":"command_execution","status":"failed"}}"#,
    ).unwrap();
    assert!(matches!(
        events.as_slice(),
        [TurnEvent::ToolCallResult { is_error: true, .. }]
    ));
    parser.feed_line(&message("b", RESULT)).unwrap();
    assert_eq!(text(&parser.feed_line(DONE).unwrap()), [RESULT]);
}

const RECONNECT: &str = r#"{"type":"error","message":"Reconnecting... 1/5"}"#;

#[test]
fn codex_reconnect_keeps_the_current_turn_and_requires_a_new_answer() {
    for structured in [false, true] {
        let mut parser = StreamParser::codex(structured);
        parser.feed_line(&message("old", "old")).unwrap();
        for notice in [
            RECONNECT,
            r#"{"type":"error","willRetry":true,"message":"sensitive server detail"}"#,
        ] {
            let events = parser.feed_line(notice).unwrap();
            assert!(matches!(
                events.as_slice(),
                [TurnEvent::Warning { code, message }]
                if code == "codex_reconnecting" && !message.contains("sensitive")
            ));
            assert!(parser.codex_retry_pending());
        }
        let mut events = parser.feed_line(&message("new", RESULT)).unwrap();
        assert!(parser.codex_retry_pending());
        events.extend(parser.feed_line(DONE).unwrap());
        assert_eq!(text(&events), [RESULT]);
        assert!(matches!(
            events.last(),
            Some(TurnEvent::TurnComplete { .. })
        ));
        assert!(!parser.codex_retry_pending());
    }
}

#[test]
fn codex_reconnect_never_promotes_a_stale_response_or_truncated_stream() {
    for structured in [false, true] {
        let mut parser = StreamParser::codex(structured);
        parser.feed_line(&message("stale", RESULT)).unwrap();
        parser.feed_line(RECONNECT).unwrap();
        let events = parser.feed_line(DONE).unwrap();
        assert!(text(&events).is_empty());
        assert!(matches!(events.last(), Some(TurnEvent::TurnError { .. })));
    }
    for tail in ["", &message("partial", RESULT)] {
        let stream = format!("{RECONNECT}\n{tail}");
        let events = parse_jsonl(Cli::Codex, &stream).unwrap();
        assert!(matches!(
            events.last(),
            Some(TurnEvent::TurnError { code, .. }) if code == "stream_closed"
        ));
        let events = parse_capture(Cli::Codex, &stream, "", 0, true).unwrap();
        assert!(matches!(
            events.last(),
            Some(TurnEvent::TurnError { code, .. }) if code == "process_timeout"
        ));
    }
}

#[test]
fn codex_reconnect_never_masks_terminal_or_ambiguous_errors() {
    for line in [
        r#"{"type":"turn.failed","willRetry":true,"message":"Reconnecting... 1/5"}"#,
        r#"{"type":"turn.completed","status":"failed"}"#,
        r#"{"type":"error","willRetry":false,"message":"Reconnecting... 1/5"}"#,
        r#"{"type":"error","willRetry":"true"}"#,
        r#"{"type":"error","message":"Reconnecting... 1/5","code":"invalid_api_key"}"#,
        r#"{"type":"error","willRetry":true,"error":{"code":"insufficient_quota"}}"#,
        r#"{"type":"error","message":"Reconnecting... 0/5"}"#,
        r#"{"type":"error","message":"Reconnecting... 6/5"}"#,
        r#"{"type":"error","message":"Reconnecting... 1/5 failed"}"#,
        r#"{"type":"error","message":"Quoted: Reconnecting... 1/5"}"#,
        r#"{"type":"error","error":{"message":"Reconnecting... 1/5"}}"#,
    ] {
        let mut parser = StreamParser::codex(false);
        parser.feed_line(RECONNECT).unwrap();
        let events = parser.feed_line(line).unwrap();
        assert!(
            matches!(events.last(), Some(TurnEvent::TurnError { .. })),
            "{line}"
        );
        assert!(!parser.codex_retry_pending());
    }
}
