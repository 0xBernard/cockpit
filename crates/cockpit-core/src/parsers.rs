//! Incremental and batch JSONL wire-format normalizers for agy, Codex, OpenCode, and Claude CLIs.
//! Unknown provider events are ignored; malformed JSON is returned as an error.
use crate::TurnEvent;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cli {
    Agy,
    Codex,
    OpenCode,
    Claude,
}

#[cfg(test)]
mod structured_tests;

// "codex exec --json" reports its own in-flight reconnects as errors.
// Recognize only the protocol flag or the exact legacy progress counter.
// Never match arbitrary provider text, echo it, or start a second request.
fn codex_reconnecting(value: &Value) -> bool {
    if !value["status"].is_null()
        || !value["code"].is_null()
        || !value["error"]["code"].is_null()
        || !value["error"]["status"].is_null()
    {
        return false;
    }
    if let Some(flag) = value.get("willRetry") {
        return flag == true;
    }
    if !value["error"].is_null() {
        return false;
    }
    let Some((attempt, limit)) = value["message"]
        .as_str()
        .and_then(|s| s.strip_prefix("Reconnecting... "))
        .and_then(|s| s.split_once('/'))
    else {
        return false;
    };
    let count = |s: &str| {
        s.parse::<u32>()
            .ok()
            .filter(|n| *n != 0 && n.to_string() == s)
    };
    matches!((count(attempt), count(limit)), (Some(i), Some(n)) if i <= n)
}

#[derive(Default)]
enum CodexReconnect {
    #[default]
    None,
    AwaitingAnswer,
    AwaitingCompletion,
}

// A Codex final answer may attach its opening JSON fence to a preamble.
// Accept exactly one terminal document. Never search for an object in prose,
// recover an earlier example, or turn invalid output into an empty finding list.
// Schema and finding validation still belong to the workflow.
fn codex_json_reply(text: &str) -> Option<&str> {
    let text = text.trim();
    let body = if text.starts_with('{') {
        text
    } else {
        let (prefix, fenced) = text.split_once("```")?;
        let (language, rest) = fenced.split_once('\n')?;
        let (body, close) = rest.rsplit_once('\n')?;
        let tagged = language.trim().eq_ignore_ascii_case("json");
        if close.trim() != "```"
            || !(tagged || (prefix.is_empty() && language.trim().is_empty()))
            || prefix.contains(['`', '{', '}', '[', ']'])
        {
            return None;
        }
        body.trim()
    };
    serde_json::from_str::<Value>(body)
        .ok()?
        .is_object()
        .then_some(body)
}

/// Stateful incremental JSONL line parser used by live CLI adapters and fixture tests.
pub struct StreamParser {
    cli: Cli,
    bound: bool,
    has_text: bool,
    codex_streamed_items: HashSet<String>,
    codex_json_only: bool,
    codex_last_message: Option<String>,
    codex_reconnect: CodexReconnect,
    claude_msg_streamed_text: bool,
    claude_msg_streamed_thinking: bool,
    claude_emitted_tool_ids: HashSet<String>,
}

impl StreamParser {
    pub(crate) fn is_agy(&self) -> bool { self.cli == Cli::Agy }

    pub fn new(cli: Cli) -> Self {
        Self {
            cli,
            bound: false,
            has_text: false,
            codex_streamed_items: HashSet::new(),
            codex_json_only: false,
            codex_last_message: None,
            codex_reconnect: CodexReconnect::None,
            claude_msg_streamed_text: false,
            claude_msg_streamed_thinking: false,
            claude_emitted_tool_ids: HashSet::new(),
        }
    }

    pub fn codex(structured_output: bool) -> Self {
        Self {
            codex_json_only: structured_output,
            ..Self::new(Cli::Codex)
        }
    }

    pub(crate) fn requires_explicit_completion(&self) -> bool {
        self.codex_json_only
    }

    pub(crate) fn codex_retry_pending(&self) -> bool {
        !matches!(self.codex_reconnect, CodexReconnect::None)
    }

    pub fn feed_line(&mut self, line: &str) -> Result<Vec<TurnEvent>, serde_json::Error> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        // Only the immediately preceding complete item can be a structured
        // answer. Later work, a malformed event, or a truncated turn invalidates it.
        let candidate = self.codex_last_message.take();
        let value: Value = serde_json::from_str(trimmed)?;
        let mut events = Vec::new();
        match self.cli {
            Cli::Agy => self.handle_agy(&value, &mut events),
            Cli::Codex => self.handle_codex(&value, candidate, &mut events),
            Cli::OpenCode => self.handle_opencode(&value, &mut events),
            Cli::Claude => self.handle_claude(&value, &mut events),
        }
        Ok(events)
    }

    fn handle_agy(&mut self, value: &Value, events: &mut Vec<TurnEvent>) {
        let payload = value.get("result").unwrap_or(value);
        let failed = matches!(payload["status"].as_str(), Some("ERROR" | "FAILED" | "FAILURE"));
        if payload["status"] != "SUCCESS"
            && (crate::adapters::antigravity::is_429(&payload["error"])
                || crate::adapters::antigravity::is_429(&payload["code"])
                || crate::adapters::antigravity::is_429(&payload["status"])
                || ((failed || payload["type"] == "error")
                    && (crate::adapters::antigravity::is_429(payload)
                        || crate::adapters::antigravity::is_429(&payload["response"]))))
        {
            events.push(TurnEvent::TurnError {
                code: "agy_http_429".into(),
                message: "Antigravity returned HTTP 429 (Too Many Requests).".into(),
                retryable: false,
            });
            return;
        }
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

    pub(crate) fn feed_codex_event(&mut self, event: &Value) -> Vec<TurnEvent> {
        let candidate = self.codex_last_message.take();
        let mut events = Vec::new();
        self.handle_codex(event, candidate, &mut events);
        events
    }

    fn handle_codex(
        &mut self,
        value: &Value,
        candidate: Option<String>,
        events: &mut Vec<TurnEvent>,
    ) {
        let mut ev_type = value.get("type").and_then(Value::as_str).unwrap_or("");
        if ev_type == "turn.completed" {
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
        }
        // A failed final message or turn is a provider failure, not a format
        // error. A failed tool call, on the other hand, can still be recovered.
        let item = &value["item"];
        let final_message = ev_type == "item.completed"
            && item["type"] == "agent_message"
            && (item["phase"].is_null() || item["phase"] == "final_answer");
        let outcome = if final_message { item } else { value };
        if self.codex_json_only || self.codex_retry_pending() {
            let terminal = final_message || ev_type == "turn.completed";
            if matches!(ev_type, "turn.cancelled" | "turn.canceled")
                || (terminal
                    && matches!(outcome["status"].as_str(), Some("cancelled" | "canceled")))
            {
                self.codex_reconnect = CodexReconnect::None;
                events.push(TurnEvent::TurnComplete {
                    stop_reason: Some("cancelled".into()),
                });
                return;
            }
            if terminal
                && (!outcome["error"].is_null()
                    || (!outcome["status"].is_null() && outcome["status"] != "completed"))
            {
                ev_type = "turn.failed";
            }
            if self.codex_retry_pending()
                && final_message
                && item["text"].as_str().is_some_and(|s| !s.trim().is_empty())
            {
                self.codex_reconnect = CodexReconnect::AwaitingCompletion;
            }
        }
        match ev_type {
            "error" if codex_reconnecting(value) => {
                self.codex_reconnect = CodexReconnect::AwaitingAnswer;
                events.push(TurnEvent::Warning {
                    code: "codex_reconnecting".into(),
                    message: "Codex is reconnecting during this turn.".into(),
                });
            }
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
                        } else if !self.codex_json_only {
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
                        "agent_message" if self.codex_json_only => {
                            if final_message {
                                self.codex_last_message = item["text"].as_str().map(str::to_owned);
                            }
                        }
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
                if matches!(
                    std::mem::take(&mut self.codex_reconnect),
                    CodexReconnect::AwaitingAnswer
                ) {
                    events.push(TurnEvent::TurnError {
                        code: "stream_closed".into(),
                        message: "Codex reconnected without a final answer".into(),
                        retryable: false,
                    });
                    return;
                }
                if let Some(text) = candidate.as_deref().and_then(codex_json_reply) {
                    events.push(TurnEvent::TextDelta { text: text.into() });
                    self.has_text = true;
                }
                events.push(TurnEvent::TurnComplete {
                    stop_reason: Some("completed".into()),
                });
            }
            "turn.failed" | "error" => {
                self.codex_reconnect = CodexReconnect::None;
                let value = outcome;
                let msg = value
                    .get("error")
                    .and_then(|e| e.get("message").or(Some(e)))
                    .or_else(|| value.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Codex turn failed")
                    .to_string();
                // Normalize only explicit codes. An error message may contain
                // quoted prompts or unrelated model output.
                let code = match value["error"]["code"]
                    .as_str()
                    .or_else(|| value["code"].as_str())
                {
                    Some("invalid_api_key" | "authentication_error") => "auth",
                    Some("rate_limit_exceeded" | "rate_limited") => "rate_limited",
                    Some("insufficient_quota" | "usage_limit_reached") => "quota",
                    Some("model_not_found") => "model_not_found",
                    Some("context_length_exceeded") => "context_length_exceeded",
                    Some("server_error") => "upstream",
                    _ => ev_type,
                };
                events.push(TurnEvent::TurnError {
                    code: code.into(),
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

    fn handle_claude(&mut self, value: &Value, events: &mut Vec<TurnEvent>) {
        if !self.bound {
            if let Some(sid) = value
                .get("session_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                events.push(TurnEvent::SessionBound {
                    provider_session_id: sid.into(),
                });
                self.bound = true;
            }
        }

        let ev_type = value.get("type").and_then(Value::as_str).unwrap_or("");
        match ev_type {
            "stream_event" => {
                let Some(ev) = value.get("event") else {
                    return;
                };
                match ev.get("type").and_then(Value::as_str).unwrap_or("") {
                    "message_start" => {
                        self.claude_msg_streamed_text = false;
                        self.claude_msg_streamed_thinking = false;
                    }
                    "content_block_delta" => {
                        let Some(delta) = ev.get("delta") else {
                            return;
                        };
                        match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                            "text_delta" => {
                                if let Some(text) = delta
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    events.push(TurnEvent::TextDelta { text: text.into() });
                                    self.has_text = true;
                                    self.claude_msg_streamed_text = true;
                                }
                            }
                            "thinking_delta" => {
                                if let Some(thinking) = delta
                                    .get("thinking")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    events.push(TurnEvent::ReasoningDelta {
                                        text: thinking.into(),
                                    });
                                    self.claude_msg_streamed_thinking = true;
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            "assistant" => {
                let Some(blocks) = value
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                else {
                    return;
                };
                for block in blocks {
                    match block.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" if !self.claude_msg_streamed_text => {
                            if let Some(text) = block
                                .get("text")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                events.push(TurnEvent::TextDelta { text: text.into() });
                                self.has_text = true;
                            }
                        }
                        "thinking" if !self.claude_msg_streamed_thinking => {
                            if let Some(thinking) = block
                                .get("thinking")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                events.push(TurnEvent::ReasoningDelta {
                                    text: thinking.into(),
                                });
                            }
                        }
                        "tool_use" => {
                            let call_id = block
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            if !call_id.is_empty() && !self.claude_emitted_tool_ids.insert(call_id.clone()) {
                                continue;
                            }
                            let name = block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("tool")
                                .to_string();
                            let is_subagent =
                                matches!(name.as_str(), "delegate_subagent" | "Agent" | "Task");
                            let args_json = block
                                .get("input")
                                .cloned()
                                .unwrap_or_else(|| Value::Object(Default::default()));
                            events.push(TurnEvent::ToolCallStart {
                                call_id,
                                name,
                                args_json,
                                is_subagent,
                            });
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                self.claude_msg_streamed_text = false;
                self.claude_msg_streamed_thinking = false;
                let Some(blocks) = value
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                else {
                    return;
                };
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                        continue;
                    }
                    let call_id = block
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let output = extract_claude_tool_result(block.get("content"));
                    let is_error = block
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    events.push(TurnEvent::ToolCallResult {
                        call_id,
                        output,
                        is_error,
                        duration_ms: None,
                    });
                }
            }
            "system" => {
                if value.get("subtype").and_then(Value::as_str) == Some("permission_denied") {
                    let tool = value
                        .get("tool_name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool");
                    let reason = value
                        .get("message")
                        .or_else(|| value.get("decision_reason"))
                        .and_then(Value::as_str)
                        .unwrap_or("Permission denied");
                    events.push(TurnEvent::Warning {
                        code: "permission_denied".into(),
                        message: format!("{tool}: {reason}"),
                    });
                }
            }
            "result" => {
                let is_error = value
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let subtype = value.get("subtype").and_then(Value::as_str);
                let is_err_subtype = subtype.is_some_and(|s| s.starts_with("error"));

                if !is_error && !is_err_subtype && !self.has_text {
                    if let Some(text) = value
                        .get("result")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        events.push(TurnEvent::TextDelta { text: text.into() });
                        self.has_text = true;
                    }
                }

                if let Some(usage) = value.get("usage").filter(|u| u.is_object()) {
                    events.push(TurnEvent::UsageReport {
                        input: usage.get("input_tokens").and_then(Value::as_u64),
                        output: usage.get("output_tokens").and_then(Value::as_u64),
                        cache_read: usage
                            .get("cache_read_input_tokens")
                            .and_then(Value::as_u64),
                        cache_write: usage
                            .get("cache_creation_input_tokens")
                            .and_then(Value::as_u64),
                        reasoning: usage
                            .get("output_tokens_details")
                            .and_then(|d| d.get("thinking_tokens"))
                            .and_then(Value::as_u64),
                        raw_json: Some(usage.clone()),
                    });
                }

                if is_error || is_err_subtype {
                    let code = subtype.unwrap_or("claude_error").to_string();
                    let message = value
                        .get("result")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .or_else(|| {
                            value.get("errors").and_then(Value::as_array).map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join("; ")
                            })
                        })
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| code.clone());
                    events.push(TurnEvent::TurnError {
                        code,
                        message,
                        retryable: false,
                    });
                } else {
                    let stop_reason = value
                        .get("stop_reason")
                        .and_then(Value::as_str)
                        .or(subtype)
                        .map(String::from);
                    events.push(TurnEvent::TurnComplete { stop_reason });
                }
            }
            _ => {}
        }
    }
}

fn extract_claude_tool_result(content: Option<&Value>) -> String {
    let Some(val) = content else {
        return String::new();
    };
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    if let Some(arr) = val.as_array() {
        let joined: Vec<&str> = arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return joined.join("\n");
        }
    }
    val.to_string()
}

/// Normalize a complete captured stdout stream. Agy's final response repeats its
/// deltas, so it is used only if no incremental text was observed.
pub fn parse_jsonl(cli: Cli, stdout: &str) -> Result<Vec<TurnEvent>, serde_json::Error> {
    parse_capture(cli, stdout, "", 0, false)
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
    let mut parser = StreamParser::new(cli);
    let mut events = Vec::new();
    for line in stdout.lines() {
        events.extend(parser.feed_line(line)?);
    }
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
    } else if parser.codex_retry_pending() {
        events.push(TurnEvent::TurnError {
            code: "stream_closed".into(),
            message: "Codex exited before reporting turn completion".into(),
            retryable: false,
        });
    }
    Ok(events)
}
