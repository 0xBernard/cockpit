//! Incremental and batch JSONL wire-format normalizers for agy, Codex, and OpenCode CLIs.
//! Unknown provider events are ignored; malformed JSON is returned as an error.
use crate::TurnEvent;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cli {
    Agy,
    Codex,
    OpenCode,
}

/// Stateful incremental JSONL line parser used by live CLI adapters and fixture tests.
pub struct StreamParser {
    cli: Cli,
    bound: bool,
    has_text: bool,
    codex_streamed_items: HashSet<String>,
}

impl StreamParser {
    pub fn new(cli: Cli) -> Self {
        Self {
            cli,
            bound: false,
            has_text: false,
            codex_streamed_items: HashSet::new(),
        }
    }

    pub fn feed_line(&mut self, line: &str) -> Result<Vec<TurnEvent>, serde_json::Error> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let value: Value = serde_json::from_str(trimmed)?;
        let mut events = Vec::new();
        match self.cli {
            Cli::Agy => self.handle_agy(&value, &mut events),
            Cli::Codex => self.handle_codex(&value, &mut events),
            Cli::OpenCode => self.handle_opencode(&value, &mut events),
        }
        Ok(events)
    }

    fn handle_agy(&mut self, value: &Value, events: &mut Vec<TurnEvent>) {
        let payload = value.get("result").unwrap_or(value);
        let id = value
            .get("conversation_id")
            .or_else(|| payload.get("conversation_id"));
        if !self.bound {
            if let Some(id) = id.and_then(Value::as_str).filter(|id| !id.is_empty()) {
                events.push(TurnEvent::SessionBound {
                    provider_session_id: id.into(),
                });
                self.bound = true;
            }
        }
        if let Some(step) = value.get("step_update") {
            let step_type = step.get("step_type").and_then(Value::as_str);
            if step_type == Some("subagent") {
                let call_id = format!(
                    "{}:step:{}",
                    step["conversation_id"].as_str().unwrap_or(""),
                    step["step_index"]
                );
                match step["state"].as_str() {
                    Some("ACTIVE") => events.push(TurnEvent::ToolCallStart {
                        call_id,
                        name: step["tool_name"].as_str().unwrap_or("subagent").into(),
                        args_json: step["subagent_info"].clone(),
                        is_subagent: true,
                    }),
                    Some("DONE" | "ERROR") => events.push(TurnEvent::ToolCallResult {
                        call_id,
                        output: step["subagent_info"].to_string(),
                        is_error: step["state"] == "ERROR",
                        duration_ms: step["duration_seconds"]
                            .as_f64()
                            .map(|s| (s * 1000.0).round() as u64),
                    }),
                    _ => {}
                }
            } else if step_type == Some("tool_call") {
                let call_id = format!(
                    "{}:step:{}",
                    step["conversation_id"].as_str().unwrap_or(""),
                    step["step_index"]
                );
                match step["state"].as_str() {
                    Some("ACTIVE") => events.push(TurnEvent::ToolCallStart {
                        call_id,
                        name: step["tool_name"].as_str().unwrap_or("tool").into(),
                        args_json: step
                            .get("tool_args")
                            .cloned()
                            .unwrap_or_else(|| Value::Object(Default::default())),
                        is_subagent: false,
                    }),
                    Some("DONE" | "ERROR") => events.push(TurnEvent::ToolCallResult {
                        call_id,
                        output: step
                            .get("tool_output")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .into(),
                        is_error: step["state"] == "ERROR",
                        duration_ms: step["duration_seconds"]
                            .as_f64()
                            .map(|s| (s * 1000.0).round() as u64),
                    }),
                    _ => {}
                }
            }
            if let Some(thinking) = step
                .get("thinking_delta")
                .or_else(|| step.get("reasoning_delta"))
                .and_then(Value::as_str)
            {
                if !thinking.is_empty() {
                    events.push(TurnEvent::ReasoningDelta {
                        text: thinking.into(),
                    });
                }
            }
            if let Some(text) = step.get("text_delta").and_then(Value::as_str) {
                events.push(TurnEvent::TextDelta { text: text.into() });
                self.has_text = true;
            }
        }
        if let Some(status) = payload.get("status").and_then(Value::as_str) {
            if !self.has_text {
                if let Some(text) = payload.get("response").and_then(Value::as_str) {
                    events.push(TurnEvent::TextDelta { text: text.into() });
                    self.has_text = true;
                }
            }
            if let Some(usage) = payload.get("usage") {
                events.push(agy_usage(usage));
            }
            if status == "SUCCESS" {
                events.push(TurnEvent::TurnComplete {
                    stop_reason: Some(status.into()),
                });
            } else {
                events.push(TurnEvent::TurnError {
                    code: status.into(),
                    message: payload.to_string(),
                    retryable: false,
                });
            }
        }
    }

    fn handle_codex(&mut self, value: &Value, events: &mut Vec<TurnEvent>) {
        let ev_type = value.get("type").and_then(Value::as_str).unwrap_or("");
        match ev_type {
            "thread.started" => {
                if !self.bound {
                    if let Some(id) = value
                        .get("thread_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        events.push(TurnEvent::SessionBound {
                            provider_session_id: id.into(),
                        });
                        self.bound = true;
                    }
                }
            }
            "item.delta" | "item.updated" => {
                let item = value.get("item").unwrap_or(value);
                let item_id = item
                    .get("id")
                    .or_else(|| value.get("item_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                if let Some(delta) = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .or_else(|| item.get("delta").and_then(Value::as_str))
                {
                    if !delta.is_empty() {
                        if item_type == "reasoning" {
                            events.push(TurnEvent::ReasoningDelta { text: delta.into() });
                        } else {
                            events.push(TurnEvent::TextDelta { text: delta.into() });
                            self.has_text = true;
                            if !item_id.is_empty() {
                                self.codex_streamed_items.insert(item_id);
                            }
                        }
                    }
                }
            }
            "item.started" => {
                if let Some(item) = value.get("item") {
                    let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                    if matches!(item_type, "command_execution" | "mcp_tool_call" | "file_change") {
                        let call_id = item
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("codex_tool")
                            .to_string();
                        let name = item
                            .get("tool")
                            .or_else(|| item.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or(item_type)
                            .to_string();
                        let is_subagent = name == "delegate_subagent";
                        events.push(TurnEvent::ToolCallStart {
                            call_id,
                            name,
                            args_json: item.clone(),
                            is_subagent,
                        });
                    }
                }
            }
            "item.completed" => {
                if let Some(item) = value.get("item") {
                    let item_id = item.get("id").and_then(Value::as_str).unwrap_or("");
                    let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                    match item_type {
                        "agent_message" => {
                            if !self.codex_streamed_items.contains(item_id) {
                                if let Some(text) = item.get("text").and_then(Value::as_str) {
                                    events.push(TurnEvent::TextDelta { text: text.into() });
                                    self.has_text = true;
                                }
                            }
                        }
                        "reasoning" => {
                            if let Some(text) = item.get("text").and_then(Value::as_str) {
                                if !text.is_empty() {
                                    events.push(TurnEvent::ReasoningDelta { text: text.into() });
                                }
                            }
                        }
                        "command_execution" | "mcp_tool_call" | "file_change" => {
                            let output = item
                                .get("aggregated_output")
                                .or_else(|| item.get("output"))
                                .or_else(|| item.get("result"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let is_error = item
                                .get("exit_code")
                                .and_then(Value::as_i64)
                                .is_some_and(|c| c != 0)
                                || item.get("status").and_then(Value::as_str) == Some("failed");
                            events.push(TurnEvent::ToolCallResult {
                                call_id: item_id.into(),
                                output,
                                is_error,
                                duration_ms: item.get("duration_ms").and_then(Value::as_u64),
                            });
                        }
                        _ => {}
                    }
                }
            }
            "turn.completed" => {
                if let Some(usage) = value.get("usage") {
                    events.push(TurnEvent::UsageReport {
                        input: usage["input_tokens"].as_u64(),
                        output: usage["output_tokens"].as_u64(),
                        cache_read: usage["cached_input_tokens"].as_u64(),
                        cache_write: usage["cache_write_input_tokens"].as_u64(),
                        reasoning: usage["reasoning_output_tokens"].as_u64(),
                        raw_json: Some(usage.clone()),
                    });
                }
                events.push(TurnEvent::TurnComplete {
                    stop_reason: Some("completed".into()),
                });
            }
            "turn.failed" | "error" => {
                let msg = value
                    .get("error")
                    .and_then(|e| e.get("message").or(Some(e)))
                    .or_else(|| value.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Codex turn failed")
                    .to_string();
                events.push(TurnEvent::TurnError {
                    code: ev_type.into(),
                    message: msg,
                    retryable: false,
                });
            }
            _ => {}
        }
    }

    fn handle_opencode(&mut self, value: &Value, events: &mut Vec<TurnEvent>) {
        if !self.bound {
            if let Some(id) = value
                .get("sessionID")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                events.push(TurnEvent::SessionBound {
                    provider_session_id: id.into(),
                });
                self.bound = true;
            }
        }

        match value.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(text) = value
                    .get("part")
                    .and_then(|p| p.get("text"))
                    .and_then(Value::as_str)
                {
                    events.push(TurnEvent::TextDelta { text: text.into() });
                    self.has_text = true;
                }
            }
            "reasoning" => {
                if let Some(text) = value
                    .get("part")
                    .and_then(|p| p.get("text"))
                    .and_then(Value::as_str)
                {
                    if !text.is_empty() {
                        events.push(TurnEvent::ReasoningDelta { text: text.into() });
                    }
                }
            }
            "tool_use" => {
                if let Some(part) = value.get("part") {
                    let call_id = part
                        .get("callID")
                        .or_else(|| part.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("opencode_tool")
                        .to_string();
                    let name = part
                        .get("tool")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let state = part.get("state");
                    let status = state
                        .and_then(|s| s.get("status"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if status == "running" || status == "pending" {
                        events.push(TurnEvent::ToolCallStart {
                            call_id,
                            is_subagent: name == "delegate_subagent",
                            name,
                            args_json: state
                                .and_then(|s| s.get("input"))
                                .cloned()
                                .unwrap_or_else(|| Value::Object(Default::default())),
                        });
                    } else if status == "completed" || status == "error" {
                        events.push(TurnEvent::ToolCallResult {
                            call_id,
                            output: state
                                .and_then(|s| s.get("output").or_else(|| s.get("error")))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .into(),
                            is_error: status == "error",
                            duration_ms: None,
                        });
                    }
                }
            }
            "step_finish" => {
                if let Some(part) = value.get("part") {
                    if let Some(tokens) = part.get("tokens") {
                        let cache = tokens.get("cache");
                        events.push(TurnEvent::UsageReport {
                            input: tokens["input"].as_u64(),
                            output: tokens["output"].as_u64(),
                            cache_read: cache.and_then(|c| c["read"].as_u64()),
                            cache_write: cache.and_then(|c| c["write"].as_u64()),
                            reasoning: tokens["reasoning"].as_u64(),
                            raw_json: Some(tokens.clone()),
                        });
                    }
                    let reason = part
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(String::from);
                    if reason.as_deref() != Some("tool-calls") {
                        events.push(TurnEvent::TurnComplete {
                            stop_reason: reason,
                        });
                    }
                }
            }
            "error" => {
                let error = &value["error"];
                events.push(TurnEvent::TurnError {
                    code: error["type"].as_str().unwrap_or("unknown").into(),
                    message: error["message"]
                        .as_str()
                        .unwrap_or("OpenCode error")
                        .into(),
                    retryable: false,
                });
            }
            _ => {}
        }
    }
}

/// Normalize a complete captured stdout stream. Agy's final response repeats its
/// deltas, so it is used only if no incremental text was observed.
pub fn parse_jsonl(cli: Cli, stdout: &str) -> Result<Vec<TurnEvent>, serde_json::Error> {
    let mut parser = StreamParser::new(cli);
    let mut events = Vec::new();
    for line in stdout.lines() {
        events.extend(parser.feed_line(line)?);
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
pub fn parse_capture(
    cli: Cli,
    stdout: &str,
    stderr: &str,
    exit_code: i32,
    timed_out: bool,
) -> Result<Vec<TurnEvent>, serde_json::Error> {
    let mut events = parse_jsonl(cli, stdout)?;
    if (exit_code != 0 || timed_out)
        && !events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnError { .. }))
    {
        events.push(TurnEvent::TurnError {
            code: if timed_out {
                "process_timeout".into()
            } else {
                format!("process_exit_{exit_code}")
            },
            message: stderr.trim().into(),
            retryable: false,
        });
    }
    Ok(events)
}
