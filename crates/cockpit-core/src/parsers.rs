//! Fixture-oriented normalization only. These functions do not launch backends.
//! Unknown provider events are ignored; malformed JSON is returned as an error.
use crate::TurnEvent;
use serde_json::Value;

#[derive(Clone, Copy, Debug)]
pub enum Cli { Agy, Codex, OpenCode }

/// Normalize a complete captured stdout stream. Agy's final response repeats its
/// deltas, so it is used only if no incremental text was observed.
pub fn parse_jsonl(cli: Cli, stdout: &str) -> Result<Vec<TurnEvent>, serde_json::Error> {
    let mut events = Vec::new();
    let mut bound = false;
    let mut has_text = false;
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        let value: Value = serde_json::from_str(line)?;
        match cli {
            Cli::Agy => {
                let payload = value.get("result").unwrap_or(&value);
                let id = value.get("conversation_id").or_else(|| payload.get("conversation_id"));
                if !bound {
                    if let Some(id) = id.and_then(Value::as_str).filter(|id| !id.is_empty()) {
                        events.push(TurnEvent::SessionBound { provider_session_id: id.into() });
                        bound = true;
                    }
                }
                if let Some(step) = value.get("step_update") {
                    if step.get("step_type").and_then(Value::as_str) == Some("subagent") {
                        // Agy supplies a step index, not a tool call UUID. Scope it
                        // to the conversation so tool cards have stable identity.
                        let call_id = format!("{}:step:{}", step["conversation_id"].as_str().unwrap_or(""), step["step_index"]);
                        match step["state"].as_str() {
                            Some("ACTIVE") => events.push(TurnEvent::ToolCallStart {
                                call_id,
                                name: step["tool_name"].as_str().unwrap_or("subagent").into(),
                                args_json: step["subagent_info"].clone(),
                                is_subagent: true,
                            }),
                            Some("DONE" | "ERROR") => events.push(TurnEvent::ToolCallResult {
                                call_id,
                                // Observed failed subagent step contains no result
                                // text. Preserve its structured info, without
                                // mistaking the driver's final response for it.
                                output: step["subagent_info"].to_string(),
                                is_error: step["state"] == "ERROR",
                                duration_ms: step["duration_seconds"].as_f64().map(|s| (s * 1000.0).round() as u64),
                            }),
                            _ => {}
                        }
                    }
                    if let Some(text) = step.get("text_delta").and_then(Value::as_str) {
                        events.push(TurnEvent::TextDelta { text: text.into() });
                        has_text = true;
                    }
                }
                if let Some(status) = payload.get("status").and_then(Value::as_str) {
                    if !has_text {
                        if let Some(text) = payload.get("response").and_then(Value::as_str) {
                            events.push(TurnEvent::TextDelta { text: text.into() });
                            has_text = true;
                        }
                    }
                    if let Some(usage) = payload.get("usage") { events.push(agy_usage(usage)); }
                    if status == "SUCCESS" {
                        events.push(TurnEvent::TurnComplete { stop_reason: Some(status.into()) });
                    } else {
                        events.push(TurnEvent::TurnError { code: status.into(), message: payload.to_string(), retryable: false });
                    }
                }
            }
            Cli::OpenCode => {
                if value.get("type").and_then(Value::as_str) == Some("error") {
                    // Empty sessionID on startup errors is not a resumable session.
                    if let Some(id) = value.get("sessionID").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                        events.push(TurnEvent::SessionBound { provider_session_id: id.into() });
                    }
                    let error = &value["error"];
                    events.push(TurnEvent::TurnError {
                        code: error["type"].as_str().unwrap_or("unknown").into(),
                        message: error["message"].as_str().unwrap_or("OpenCode error").into(),
                        retryable: false,
                    });
                }
            }
            // No successful Codex JSONL has been observed yet. Do not invent it.
            Cli::Codex => {}
        }
    }
    Ok(events)
}

fn agy_usage(usage: &Value) -> TurnEvent {
    TurnEvent::UsageReport {
        input: usage["input_tokens"].as_u64(),
        output: usage["output_tokens"].as_u64(),
        cache_read: usage["cache_read_tokens"].as_u64(),
        cache_write: usage["cache_write_tokens"].as_u64(),
        reasoning: usage["thinking_tokens"].as_u64(),
        raw_json: Some(usage.clone()),
    }
}

/// Process failure is distinct from a provider protocol error. This lets empty
/// stdout failures remain testable without fabricating successful wire events.
pub fn parse_capture(cli: Cli, stdout: &str, stderr: &str, exit_code: i32, timed_out: bool) -> Result<Vec<TurnEvent>, serde_json::Error> {
    let mut events = parse_jsonl(cli, stdout)?;
    if (exit_code != 0 || timed_out) && !events.iter().any(|event| matches!(event, TurnEvent::TurnError { .. })) {
        events.push(TurnEvent::TurnError {
            code: if timed_out { "process_timeout".into() } else { format!("process_exit_{exit_code}") },
            message: stderr.trim().into(),
            retryable: false,
        });
    }
    Ok(events)
}
