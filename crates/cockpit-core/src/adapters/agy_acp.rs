use super::antigravity;
use crate::{
    adapters::{build_command, chat_scratch_dir, resolve_binary, select_cwd},
    store::sha256_hex,
    ApprovalPolicy, Backend, BackendCapabilities, BackendFuture, BackendHealth, Mode, ModelSpec,
    ProviderId, SandboxPolicy, TurnEvent, TurnHandle, TurnRequest, UsageGranularity,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin},
    sync::{mpsc, oneshot, Mutex},
};

#[derive(Clone)]
struct ActiveSessionSink {
    board: std::sync::Weak<crate::role_bridge::Bridge>,
    approvals: Option<crate::store::approvals::ApprovalQueue>,
    approval_scope: String,
    cancel: tokio::sync::watch::Receiver<bool>,
    tx: mpsc::Sender<TurnEvent>,
    mode: Mode,
    approval_policy: ApprovalPolicy,
    sandbox_policy: Option<SandboxPolicy>,
    network_access: bool,
    saw_usage: bool,
}

struct AcpClient {
    _child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>,
    active_turns: Arc<Mutex<HashMap<String, ActiveSessionSink>>>,
    agent_version: Option<String>,
    agent_name: Option<String>,
    alive: Arc<std::sync::atomic::AtomicBool>,
}

impl AcpClient {
    async fn spawn(
        resolved_binary: &PathBuf,
        env: &BTreeMap<String, String>,
    ) -> Result<Arc<Self>, String> {
        let mut cmd = build_command(resolved_binary, &["acp".into()]);
        cmd.envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn agy acp: {e}"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Missing agy acp stdin pipe".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Missing agy acp stdout pipe".to_string())?;

        let stdin_arc = Arc::new(Mutex::new(stdin));
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let active_turns: Arc<Mutex<HashMap<String, ActiveSessionSink>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));

        // Background stdout JSON-RPC router
        {
            let pending_bg = pending.clone();
            let turns_bg = active_turns.clone();
            let stdin_bg = stdin_arc.clone();
            let alive_bg = alive.clone();

            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };

                    let has_id = msg.get("id").is_some();
                    let method = msg.get("method").and_then(Value::as_str);

                    if has_id && method.is_none() {
                        // JSON-RPC Response to our request
                        if let Some(id) = msg.get("id").and_then(Value::as_u64) {
                            let sender = pending_bg.lock().await.remove(&id);
                            if let Some(tx) = sender {
                                if let Some(err) = msg.get("error") {
                                    if antigravity::is_429(err) {
                                        let _ = tx.send(Err(antigravity::LIMIT.hit().into()));
                                        continue;
                                    }
                                    let err_msg = err
                                        .get("message")
                                        .and_then(Value::as_str)
                                        .unwrap_or("ACP error")
                                        .to_string();
                                    let _ = tx.send(Err(err_msg));
                                } else {
                                    let _ = tx.send(Ok(msg
                                        .get("result")
                                        .cloned()
                                        .unwrap_or(Value::Null)));
                                }
                            }
                        }
                    } else if has_id && method.is_some() {
                        // Agent-to-client JSON-RPC request (e.g., session/request_permission)
                        let req_id = msg["id"].clone();
                        let method_name = method.unwrap_or("");
                        let params = msg.get("params").cloned().unwrap_or(Value::Null);
                        // Snapshot the turn before spawning. Waiting for a human must never
                        // block ACP notifications, cancellation, or other pooled sessions.
                        let permission = method_name == "session/request_permission";
                        let sink = if permission {
                            turns_bg
                                .lock()
                                .await
                                .get(params["sessionId"].as_str().unwrap_or(""))
                                .cloned()
                        } else {
                            None
                        };
                        let stdin = stdin_bg.clone();
                        tokio::spawn(async move {
                            let response = if permission {
                                handle_permission(sink, &params).await
                            } else {
                                json!({})
                            };
                            let reply = json!({"jsonrpc":"2.0","id":req_id,"result":response});
                            let mut w = stdin.lock().await;
                            let _ = w.write_all(format!("{reply}\n").as_bytes()).await;
                            let _ = w.flush().await;
                        });
                    } else if method == Some("session/update") {
                        if let Some(params) = msg.get("params") {
                            if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
                                let events = parse_acp_session_update(params);
                                if !events.is_empty() {
                                    let mut map = turns_bg.lock().await;
                                    if let Some(sink) = map.get_mut(sid) {
                                        for ev in events {
                                            if matches!(ev, TurnEvent::UsageReport { .. }) {
                                                sink.saw_usage = true;
                                            }
                                            let _ = sink.tx.send(ev).await;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Process exited — wake all pending waiters cleanly
                alive_bg.store(false, Ordering::SeqCst);
                let mut pend = pending_bg.lock().await;
                for (_, tx) in pend.drain() {
                    let _ = tx.send(Err("agy acp process exited".into()));
                }
            });
        }

        let mut client = AcpClient {
            _child: Mutex::new(child),
            stdin: stdin_arc,
            next_id: AtomicU64::new(1),
            pending,
            active_turns,
            agent_version: None,
            agent_name: None,
            alive,
        };

        // Perform ACP initialize handshake
        let init_result = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false
                    },
                    "clientInfo": { "name": "cockpit", "version": "0.1.0" }
                }),
                Duration::from_secs(12),
            )
            .await?;

        client.agent_name = init_result
            .get("agentInfo")
            .and_then(|a| a.get("name"))
            .and_then(Value::as_str)
            .map(String::from);
        client.agent_version = init_result
            .get("agentInfo")
            .and_then(|a| a.get("version"))
            .and_then(Value::as_str)
            .map(String::from);

        Ok(Arc::new(client))
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        if method != "session/close" {
            antigravity::LIMIT.check()?;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });

        {
            let mut w = self.stdin.lock().await;
            if method != "session/close" && antigravity::LIMIT.check().is_err() {
                self.pending.lock().await.remove(&id);
                return Err(antigravity::PAUSED.into());
            }
            w.write_all(format!("{payload}\n").as_bytes())
                .await
                .map_err(|e| format!("ACP write error: {e}"))?;
            w.flush()
                .await
                .map_err(|e| format!("ACP flush error: {e}"))?;
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("ACP response channel dropped".into()),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(format!("ACP request '{method}' timed out"))
            }
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        });
        let mut w = self.stdin.lock().await;
        w.write_all(format!("{payload}\n").as_bytes())
            .await
            .map_err(|e| format!("ACP notify error: {e}"))?;
        w.flush()
            .await
            .map_err(|e| format!("ACP flush error: {e}"))?;
        Ok(())
    }
}

// Only the opted-in, authenticated relay can expose this tool. Match an exact
// identity, never a mention of "consult_role" in a command or description.
fn board_consult(tc: &Value) -> bool {
    if !matches!(tc["kind"].as_str(), None | Some("other" | "mcp" | "tool")) {
        return false;
    }
    let server = tc
        .get("serverName")
        .or_else(|| tc.get("server"))
        .or_else(|| tc["_meta"].get("serverName"));
    if server.is_some_and(|s| s != "cockpit-board") {
        return false;
    }
    let name = tc
        .get("toolName")
        .or_else(|| tc.get("name"))
        .or_else(|| tc["_meta"].get("toolName"))
        .unwrap_or(&tc["title"])
        .as_str()
        .unwrap_or("")
        .trim();
    let name = name
        .strip_prefix("MCP: ")
        .or_else(|| name.strip_prefix("MCP Tool: "))
        .unwrap_or(name);
    if name == crate::team::TOOL {
        let args = &tc["rawInput"];
        return server.is_some()
            || (args["role"].is_string()
                && args["task"].is_string()
                && args.as_object().is_some_and(|a| a.len() == 2));
    }
    matches!(
        name,
        "mcp__cockpit-board__consult_role"
            | "mcp_cockpit-board_consult_role"
            | "mcp_cockpit_board_consult_role"
            | "cockpit-board.consult_role"
            | "cockpit-board: consult_role"
            | "cockpit-board/consult_role"
            | "consult_role (cockpit-board)"
    )
}

#[derive(Debug, PartialEq)]
enum Permission {
    Allow,
    Ask,
    Reject(Option<String>),
}

fn evaluate_acp_permission(
    mode: Mode,
    approval_policy: ApprovalPolicy,
    sandbox_policy: Option<SandboxPolicy>,
    network_access: bool,
    board_ready: bool,
    params: &Value,
) -> Permission {
    let tc = &params["toolCall"];
    let kind = tc["kind"]
        .as_str()
        .unwrap_or("unknown")
        .trim()
        .to_ascii_lowercase();
    let title = tc["title"].as_str().unwrap_or("tool call");
    if mode == Mode::Chat {
        return Permission::Reject(None);
    }
    match sandbox_policy {
        Some(SandboxPolicy::ReadOnly) if !matches!(kind.as_str(), "read" | "search" | "think") => {
            Permission::Reject(Some(format!(
                "Blocked '{title}' (kind: {kind}) under read_only sandbox policy."
            )))
        }
        Some(SandboxPolicy::WorkspaceWrite) if !network_access && kind == "fetch" => {
            Permission::Reject(Some(format!(
                "Blocked '{title}' (kind: fetch) because network_access is disabled for this step."
            )))
        }
        Some(_) => Permission::Allow,
        None if approval_policy == ApprovalPolicy::Yolo
            || matches!(kind.as_str(), "read" | "search" | "fetch" | "think")
            || (board_ready && board_consult(tc)) =>
        {
            Permission::Allow
        }
        None => Permission::Ask,
    }
}

fn option_id<'a>(params: &'a Value, kind: &str) -> Option<&'a str> {
    params["options"].as_array()?.iter().find_map(|o| {
        if o["kind"] == kind {
            o["optionId"].as_str().filter(|id| !id.is_empty())
        } else {
            None
        }
    })
}

// Never turn a one-time grant into a provider-wide permission, even when
// allow_always comes first. Cockpit owns the narrower saved grants.
fn permission_response(params: &Value, allow: bool) -> Value {
    let kind = if allow { "allow_once" } else { "reject_once" };
    match option_id(params, kind) {
        Some(id) => json!({"outcome":{"outcome":"selected","optionId":id}}),
        None => json!({"outcome":{"outcome":"cancelled"}}),
    }
}

async fn handle_permission(sink: Option<ActiveSessionSink>, params: &Value) -> Value {
    let Some(mut sink) = sink else {
        return permission_response(params, false);
    };
    let board_ready = sink.board.upgrade().is_some_and(|b| b.ready());
    let permission = evaluate_acp_permission(
        sink.mode,
        sink.approval_policy,
        sink.sandbox_policy,
        sink.network_access,
        board_ready,
        params,
    );
    let allowed = match permission {
        Permission::Allow => true,
        Permission::Reject(message) => {
            if let Some(message) = message {
                let _ = sink
                    .tx
                    .send(TurnEvent::Warning {
                        code: "sandbox_permission_denied".into(),
                        message,
                    })
                    .await;
            }
            false
        }
        Permission::Ask => {
            let Some(queue) = sink.approvals else {
                return permission_response(params, false);
            };
            let mut action = params["toolCall"].clone();
            let Some(fields) = action.as_object_mut() else {
                return permission_response(params, false);
            };
            if option_id(params, "allow_once").is_none() {
                let _ = sink
                    .tx
                    .send(TurnEvent::Warning {
                        code: "unsupported_permission".into(),
                        message: "AGY did not offer a one-time permission for this action.".into(),
                    })
                    .await;
                return permission_response(params, false);
            }
            fields.remove("toolCallId");
            fields.remove("status");
            // A generic title alone cannot safely identify repeated commands.
            let can_remember = fields.get("rawInput").is_some_and(|v| match v {
                Value::Object(o) => !o.is_empty(),
                Value::String(s) => !s.trim().is_empty(),
                Value::Array(a) => !a.is_empty(),
                _ => false,
            });
            tokio::select! {
                biased;
                _ = sink.cancel.changed() => false,
                _ = sink.tx.closed() => false,
                choice = queue.ask(&sink.approval_scope, action, can_remember, &sink.tx) => choice,
            }
        }
    };
    permission_response(
        params,
        allowed && !*sink.cancel.borrow() && !sink.tx.is_closed(),
    )
}

/// Normalizes an ACP `session/update` params payload into Cockpit's `TurnEvent` stream.
pub fn parse_acp_session_update(params: &Value) -> Vec<TurnEvent> {
    let mut events = Vec::new();
    let Some(update) = params.get("update") else {
        return events;
    };
    let kind = update
        .get("sessionUpdate")
        .or_else(|| update.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");

    match kind {
        "agent_message_chunk" => {
            if let Some(text) = extract_content_text(update.get("content")) {
                if !text.is_empty() {
                    events.push(TurnEvent::TextDelta { text });
                }
            }
        }
        "agent_thought_chunk" => {
            if let Some(text) = extract_content_text(update.get("content")) {
                if !text.is_empty() {
                    events.push(TurnEvent::ReasoningDelta { text });
                }
            }
        }
        "tool_call" => {
            let call_id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("acp_tool")
                .to_string();
            let title = update
                .get("title")
                .or_else(|| update.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let raw_kind = update.get("kind").and_then(Value::as_str).unwrap_or("");
            let is_subagent =
                raw_kind.contains("subagent") || title.to_ascii_lowercase().contains("subagent");
            let args_json = update
                .get("rawInput")
                .cloned()
                .unwrap_or_else(|| json!({ "title": title, "kind": raw_kind }));
            events.push(TurnEvent::ToolCallStart {
                call_id,
                name: title,
                args_json,
                is_subagent,
            });
        }
        "tool_call_update" => {
            let status = update.get("status").and_then(Value::as_str).unwrap_or("");
            if matches!(status, "completed" | "failed" | "error") {
                let call_id = update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("acp_tool")
                    .to_string();
                let output = update
                    .get("rawOutput")
                    .map(|v| {
                        v.as_str()
                            .map(String::from)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .or_else(|| extract_tool_content_text(update.get("content")))
                    .unwrap_or_default();
                events.push(TurnEvent::ToolCallResult {
                    call_id,
                    output,
                    is_error: status != "completed",
                    duration_ms: None,
                });
            }
        }
        "usage_update" => {
            if let Some(usage) = parse_acp_usage(update) {
                events.push(usage);
            }
        }
        _ => {}
    }

    events
}

fn extract_content_text(content: Option<&Value>) -> Option<String> {
    let c = content?;
    if let Some(s) = c.as_str() {
        return Some(s.to_string());
    }
    c.get("text").and_then(Value::as_str).map(String::from)
}

fn extract_tool_content_text(content: Option<&Value>) -> Option<String> {
    let arr = content?.as_array()?;
    let mut parts = Vec::new();
    for item in arr {
        if let Some(t) = item
            .get("content")
            .and_then(|c| c.get("text"))
            .and_then(Value::as_str)
            .or_else(|| item.get("text").and_then(Value::as_str))
        {
            parts.push(t);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

pub fn parse_acp_usage(obj: &Value) -> Option<TurnEvent> {
    let u = obj.get("usage").unwrap_or(obj);
    let input = u
        .get("inputTokens")
        .or_else(|| u.get("input_tokens"))
        .and_then(Value::as_u64);
    let output = u
        .get("outputTokens")
        .or_else(|| u.get("output_tokens"))
        .and_then(Value::as_u64);
    let cache_read = u
        .get("cachedReadTokens")
        .or_else(|| u.get("cacheReadTokens"))
        .or_else(|| u.get("cache_read_tokens"))
        .and_then(Value::as_u64);
    let cache_write = u
        .get("cachedWriteTokens")
        .or_else(|| u.get("cacheWriteTokens"))
        .or_else(|| u.get("cache_write_tokens"))
        .and_then(Value::as_u64);
    let reasoning = u
        .get("thoughtTokens")
        .or_else(|| u.get("thinking_tokens"))
        .or_else(|| u.get("reasoningTokens"))
        .and_then(Value::as_u64);

    if input.is_some()
        || output.is_some()
        || cache_read.is_some()
        || cache_write.is_some()
        || reasoning.is_some()
    {
        Some(TurnEvent::UsageReport {
            input,
            output,
            cache_read,
            cache_write,
            reasoning,
            raw_json: Some(u.clone()),
        })
    } else {
        None
    }
}

/// Extracts base model ID and effort when given either a base ID (`gemini-4-neon`)
/// or a variant ID (`gemini-4-neon-high`).
fn split_model_and_effort(
    model_id: &str,
    explicit_effort: Option<&str>,
) -> (String, Option<String>) {
    for suffix in ["-xhigh", "-high", "-medium", "-low"] {
        if let Some(base) = model_id.strip_suffix(suffix) {
            let derived = suffix.trim_start_matches('-').to_string();
            return (
                base.to_string(),
                explicit_effort.map(String::from).or(Some(derived)),
            );
        }
    }
    (model_id.to_string(), explicit_effort.map(String::from))
}

/// Parses clean base models from `session/new`'s `configOptions` (or falls back to `models.availableModels`).
pub fn parse_acp_models(provider_id: &ProviderId, session_new_result: &Value) -> Vec<ModelSpec> {
    if let Some(opts) = session_new_result
        .get("configOptions")
        .and_then(Value::as_array)
    {
        if let Some(model_opt) = opts
            .iter()
            .find(|o| o.get("id").and_then(Value::as_str) == Some("model"))
        {
            if let Some(entries) = model_opt.get("options").and_then(Value::as_array) {
                let parsed: Vec<ModelSpec> = entries
                    .iter()
                    .filter_map(|e| {
                        let id = e.get("value").and_then(Value::as_str)?;
                        let name = e.get("name").and_then(Value::as_str).unwrap_or(id);
                        Some(ModelSpec {
                            provider_id: provider_id.clone(),
                            model_id: id.to_string(),
                            display_name: name.to_string(),
                            context_window: Some(1_000_000),
                            supports_reasoning: Some(true),
                        })
                    })
                    .collect();
                if !parsed.is_empty() {
                    return parsed;
                }
            }
        }
    }

    if let Some(avail) = session_new_result
        .get("models")
        .and_then(|m| m.get("availableModels"))
        .and_then(Value::as_array)
    {
        return avail
            .iter()
            .filter_map(|m| {
                let id = m.get("modelId").and_then(Value::as_str)?;
                let name = m.get("name").and_then(Value::as_str).unwrap_or(id);
                Some(ModelSpec {
                    provider_id: provider_id.clone(),
                    model_id: id.to_string(),
                    display_name: name.to_string(),
                    context_window: Some(1_000_000),
                    supports_reasoning: Some(true),
                })
            })
            .collect();
    }

    Vec::new()
}

const MAX_ACP_CLIENT_POOL: usize = 4;

fn env_fingerprint(env: &BTreeMap<String, String>) -> String {
    if env.is_empty() {
        return String::new();
    }
    let mut buf = Vec::new();
    for (k, v) in env {
        buf.extend_from_slice(k.as_bytes());
        buf.push(b'=');
        buf.extend_from_slice(v.as_bytes());
        buf.push(0);
    }
    sha256_hex(&buf)
}

pub struct AgyAcpAdapter {
    provider_id: ProviderId,
    binary: PathBuf,
    default_effort: Option<String>,
    clients: Mutex<Vec<(String, Arc<AcpClient>)>>,
    cached_models: Mutex<Option<Vec<ModelSpec>>>,
}

impl AgyAcpAdapter {
    pub fn new(provider_id: String, binary: PathBuf, default_effort: Option<String>) -> Self {
        Self {
            provider_id: ProviderId(provider_id),
            binary,
            default_effort,
            clients: Mutex::new(Vec::new()),
            cached_models: Mutex::new(None),
        }
    }

    async fn get_client(&self, env: &BTreeMap<String, String>) -> Result<Arc<AcpClient>, String> {
        antigravity::LIMIT.check()?;
        let key = env_fingerprint(env);
        let mut guard = self.clients.lock().await;
        guard.retain(|(_, c)| c.is_alive());
        if let Some(pos) = guard.iter().position(|(k, _)| k == &key) {
            let entry = guard.remove(pos);
            let client = entry.1.clone();
            guard.push(entry);
            return Ok(client);
        }
        let resolved = resolve_binary(&self.binary)
            .ok_or_else(|| format!("agy binary not found at '{}'.", self.binary.display()))?;
        let spawned = AcpClient::spawn(&resolved, env).await?;
        if guard.len() >= MAX_ACP_CLIENT_POOL {
            guard.remove(0);
        }
        guard.push((key, spawned.clone()));
        Ok(spawned)
    }
}

// Only unsupported operations may fall through to another ACP method.
async fn stop_on_limit(result: &Result<Value, String>, tx: &mpsc::Sender<TurnEvent>) -> bool {
    if let Err(message) = result {
        if antigravity::limited(message) {
            let _ = tx.send(antigravity::error(message)).await;
            return true;
        }
    }
    false
}

impl Backend for AgyAcpAdapter {
    fn id(&self) -> ProviderId {
        self.provider_id.clone()
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            supports_resume: true,
            supports_streaming: true,
            supports_native_tools: true,
            supports_mcp_injection: true,
            supports_attachments: true,
            supports_tool_disable: true,
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: Default::default(),
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move {
            match self.get_client(&BTreeMap::new()).await {
                Ok(client) => {
                    let version = match (&client.agent_name, &client.agent_version) {
                        (Some(name), Some(ver)) => Some(format!("{name} {ver}")),
                        (_, Some(ver)) => Some(format!("agy acp {ver}")),
                        _ => Some("agy acp".into()),
                    };
                    Ok(BackendHealth {
                        reachable: true,
                        authenticated: super::login_status(&self.binary, &["login", "--status"])
                            .await,
                        version,
                        message: Some("agy acp (warm)".into()),
                    })
                }
                Err(msg) => Ok(BackendHealth {
                    reachable: false,
                    authenticated: None,
                    version: None,
                    message: Some(msg),
                }),
            }
        })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        Box::pin(async move {
            antigravity::LIMIT.check()?;
            if let Some(cached) = self.cached_models.lock().await.clone() {
                if !cached.is_empty() {
                    return Ok(cached);
                }
            }
            if let Ok(client) = self.get_client(&BTreeMap::new()).await {
                let cwd = chat_scratch_dir().display().to_string();
                if let Ok(res) = client
                    .request(
                        "session/new",
                        json!({ "cwd": cwd, "mcpServers": [] }),
                        Duration::from_secs(12),
                    )
                    .await
                {
                    let models = parse_acp_models(&self.provider_id, &res);
                    if let Some(sid) = res.get("sessionId").and_then(Value::as_str) {
                        let _ = client
                            .request(
                                "session/close",
                                json!({ "sessionId": sid }),
                                Duration::from_secs(5),
                            )
                            .await;
                    }
                    if !models.is_empty() {
                        *self.cached_models.lock().await = Some(models.clone());
                        return Ok(models);
                    }
                }
            }
            antigravity::LIMIT.check()?;
            Ok(Vec::new())
        })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        Box::pin(async move {
            let client = self
                .get_client(&req.env)
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            let default_effort = self.default_effort.clone();
            let provider = self.provider_id.clone();
            let (handle, events_tx, mut cancel_rx) = TurnHandle::channel(128);

            tokio::spawn(async move {
                let cwd = select_cwd(req.mode, req.workspace_root.as_ref())
                    .display()
                    .to_string();

                // Only an opted-in driver gets a turn-scoped tool. Model discovery,
                // consultations and swarm workers never receive this capability.
                let bridge = match req
                    .team
                    .as_ref()
                    .filter(|t| t.swarm.is_none() && !req.env.contains_key("COCKPIT_CONSULT"))
                {
                    Some(team) => match crate::role_bridge::Bridge::start(team.clone()) {
                        Ok(bridge) => Some(Arc::new(bridge)),
                        Err(_) => {
                            let _ = events_tx.send(TurnEvent::Warning {
                                code: "board_bridge_unavailable".into(),
                                message: "Could not open the Board tool. Ask a role from Board instead.".into(),
                            }).await;
                            None
                        }
                    },
                    None => None,
                };
                let servers: Vec<_> = bridge.iter().map(|b| &b.server).collect();

                // 1. Resume existing ACP session or create a new one
                let mut active_sid: Option<String> = None;
                if let Some(existing_sid) = req.provider_session_id.as_deref() {
                    let resumed = client
                        .request(
                            "session/resume",
                            json!({ "sessionId": existing_sid, "cwd": cwd, "mcpServers": servers }),
                            Duration::from_secs(15),
                        )
                        .await;
                    if stop_on_limit(&resumed, &events_tx).await {
                        return;
                    }
                    if resumed.is_ok() {
                        active_sid = Some(existing_sid.to_string());
                    } else {
                        let loaded = client
                            .request(
                                "session/load",
                                json!({ "sessionId": existing_sid, "cwd": cwd, "mcpServers": servers }),
                                Duration::from_secs(15),
                            )
                            .await;
                        if stop_on_limit(&loaded, &events_tx).await {
                            return;
                        }
                        if loaded.is_ok() {
                            active_sid = Some(existing_sid.to_string());
                        } else {
                            let _ = events_tx
                                .send(TurnEvent::Warning {
                                    code: "stale_acp_session".into(),
                                    message:
                                        "Previous ACP session expired; started a fresh binding."
                                            .into(),
                                })
                                .await;
                        }
                    }
                }

                let sid = match active_sid {
                    Some(s) => s,
                    None => match client
                        .request(
                            "session/new",
                            json!({ "cwd": cwd, "mcpServers": servers }),
                            Duration::from_secs(15),
                        )
                        .await
                    {
                        Ok(res) => match res.get("sessionId").and_then(Value::as_str) {
                            Some(s) if !s.is_empty() => {
                                let _ = events_tx
                                    .send(TurnEvent::SessionBound {
                                        provider_session_id: s.to_string(),
                                    })
                                    .await;
                                s.to_string()
                            }
                            _ => {
                                let _ = events_tx
                                    .send(TurnEvent::TurnError {
                                        code: "acp_no_session_id".into(),
                                        message: "ACP session/new returned no sessionId".into(),
                                        retryable: false,
                                    })
                                    .await;
                                return;
                            }
                        },
                        Err(err) => {
                            let _ = events_tx
                                .send(TurnEvent::TurnError {
                                    code: "acp_session_error".into(),
                                    retryable: !antigravity::limited(&err),
                                    message: err,
                                })
                                .await;
                            return;
                        }
                    },
                };

                // 2. Apply selected model & thinking level without touching Antigravity's system prompt/tools
                if !req.model_id.is_empty() {
                    let (base_model, effort) = split_model_and_effort(
                        &req.model_id,
                        req.reasoning_effort
                            .as_deref()
                            .or(default_effort.as_deref()),
                    );
                    let set_model = client
                        .request(
                            "session/set_config_option",
                            json!({ "sessionId": sid, "configId": "model", "value": base_model }),
                            Duration::from_secs(8),
                        )
                        .await;
                    if stop_on_limit(&set_model, &events_tx).await {
                        return;
                    }
                    if set_model.is_err() {
                        let fallback = client
                            .request(
                                "session/set_model",
                                json!({ "sessionId": sid, "modelId": req.model_id }),
                                Duration::from_secs(8),
                            )
                            .await;
                        if stop_on_limit(&fallback, &events_tx).await {
                            return;
                        }
                    }
                    if let Some(lvl) = effort {
                        let set_effort = client
                            .request(
                                "session/set_config_option",
                                json!({ "sessionId": sid, "configId": "thought_level", "value": lvl }),
                                Duration::from_secs(8),
                            )
                            .await;
                        if stop_on_limit(&set_effort, &events_tx).await {
                            return;
                        }
                    }
                }

                // 3. Register streaming sink for session/update notifications
                client.active_turns.lock().await.insert(
                    sid.clone(),
                    ActiveSessionSink {
                        board: bridge.as_ref().map(Arc::downgrade).unwrap_or_default(),
                        approvals: req.approvals.clone(),
                        approval_scope: json!([provider, cwd, env_fingerprint(&req.env)])
                            .to_string(),
                        cancel: cancel_rx.clone(),
                        tx: events_tx.clone(),
                        mode: req.mode,
                        approval_policy: req.approval_policy,
                        sandbox_policy: req.sandbox_policy,
                        network_access: req.network_access,
                        saw_usage: false,
                    },
                );

                // 4. Build prompt content (preserving Antigravity's native prompt & tools)
                let prompt_text = req.cli_prompt();

                let prompt_future = client.request(
                    "session/prompt",
                    json!({
                        "sessionId": sid,
                        "prompt": [{ "type": "text", "text": prompt_text }]
                    }),
                    Duration::from_secs(600),
                );
                tokio::pin!(prompt_future);

                let outcome = tokio::select! {
                    res = &mut prompt_future => Some(res),
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            let _ = client.notify("session/cancel", json!({ "sessionId": sid })).await;
                            None
                        } else {
                            Some(prompt_future.await)
                        }
                    }
                };

                if outcome.is_some() && bridge.as_ref().is_some_and(|b| !b.ready()) {
                    let _ = events_tx.send(TurnEvent::Warning {
                        code: "board_tool_unconfirmed".into(),
                        message: "AGY did not list the Board tool this turn. You can still ask a role directly on Board.".into(),
                    }).await;
                }
                drop(bridge);
                let saw_usage = client
                    .active_turns
                    .lock()
                    .await
                    .remove(&sid)
                    .map(|s| s.saw_usage)
                    .unwrap_or(false);

                match outcome {
                    None => {
                        let _ = events_tx
                            .send(TurnEvent::TurnComplete {
                                stop_reason: Some("cancelled".into()),
                            })
                            .await;
                    }
                    Some(Ok(result)) => {
                        if result.get("error").is_some_and(antigravity::is_429) {
                            let _ = events_tx
                                .send(antigravity::error(antigravity::LIMIT.hit()))
                                .await;
                            return;
                        }
                        if result["stopReason"] != "cancelled" {
                            antigravity::LIMIT.success();
                        }
                        if !saw_usage {
                            if let Some(usage_ev) = parse_acp_usage(&result) {
                                let _ = events_tx.send(usage_ev).await;
                            }
                        }
                        let stop_reason = result
                            .get("stopReason")
                            .and_then(Value::as_str)
                            .map(String::from)
                            .or_else(|| Some("end_turn".into()));
                        let _ = events_tx
                            .send(TurnEvent::TurnComplete { stop_reason })
                            .await;
                    }
                    Some(Err(err)) => {
                        let _ = events_tx
                            .send(TurnEvent::TurnError {
                                code: "acp_prompt_error".into(),
                                message: err,
                                retryable: false,
                            })
                            .await;
                    }
                }
            });

            Ok(handle)
        })
    }

    fn close_session<'a>(&'a self, provider_session_id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            if let Ok(client) = self.get_client(&BTreeMap::new()).await {
                let _ = client
                    .request(
                        "session/close",
                        json!({ "sessionId": provider_session_id }),
                        Duration::from_secs(5),
                    )
                    .await;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_acp_text_thought_tool_and_usage_updates() {
        let msg_events = parse_acp_session_update(&json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Hello ACP" }
            }
        }));
        assert_eq!(
            msg_events,
            vec![TurnEvent::TextDelta {
                text: "Hello ACP".into()
            }]
        );

        let thought_events = parse_acp_session_update(&json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "content": { "type": "text", "text": "Checking files..." }
            }
        }));
        assert_eq!(
            thought_events,
            vec![TurnEvent::ReasoningDelta {
                text: "Checking files...".into()
            }]
        );

        let tool_start = parse_acp_session_update(&json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc_1",
                "title": "Read file",
                "kind": "read",
                "rawInput": { "path": "README.md" }
            }
        }));
        assert!(matches!(
            &tool_start[0],
            TurnEvent::ToolCallStart { call_id, name, is_subagent: false, .. }
                if call_id == "tc_1" && name == "Read file"
        ));

        let tool_done = parse_acp_session_update(&json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc_1",
                "status": "completed",
                "rawOutput": "ok"
            }
        }));
        assert!(matches!(
            &tool_done[0],
            TurnEvent::ToolCallResult { call_id, output, is_error: false, .. }
                if call_id == "tc_1" && output == "ok"
        ));

        let usage = parse_acp_usage(&json!({
            "usage": {
                "inputTokens": 4200,
                "outputTokens": 180,
                "cachedReadTokens": 3100,
                "thoughtTokens": 240
            }
        }));
        assert!(matches!(
            usage,
            Some(TurnEvent::UsageReport {
                input: Some(4200),
                output: Some(180),
                cache_read: Some(3100),
                cache_write: None,
                reasoning: Some(240),
                ..
            })
        ));
    }

    #[test]
    fn parses_base_models_from_acp_config_options() {
        let res = json!({
            "sessionId": "abc",
            "configOptions": [
                {
                    "id": "model",
                    "options": [
                        { "value": "gemini-4-neon", "name": "Gemini 4 Neon" },
                        { "value": "claude-opus-5-5", "name": "Claude Opus 5.5" }
                    ]
                }
            ]
        });
        let models = parse_acp_models(&ProviderId("gemini".into()), &res);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].model_id, "gemini-4-neon");
        assert_eq!(models[1].display_name, "Claude Opus 5.5");
    }

    #[test]
    fn splits_variant_suffix_into_base_model_and_effort() {
        assert_eq!(
            split_model_and_effort("gemini-4-neon-high", None),
            ("gemini-4-neon".into(), Some("high".into()))
        );
        assert_eq!(
            split_model_and_effort("gemini-4-neon", Some("xhigh")),
            ("gemini-4-neon".into(), Some("xhigh".into()))
        );
    }

    #[test]
    fn manual_board_exception_requires_ready_relay_and_exact_tool() {
        let action = |tc: Value, ready| {
            evaluate_acp_permission(
                Mode::Work,
                ApprovalPolicy::Manual,
                None,
                false,
                ready,
                &json!({"toolCall":tc}),
            )
        };
        let role =
            json!({"kind":"other","title":"consult_role","rawInput":{"role":"QA","task":"review"}});
        assert_eq!(action(role.clone(), true), Permission::Allow);
        assert_eq!(action(role.clone(), false), Permission::Ask);
        for tc in [
            json!({"kind":"other","title":"mcp__external__consult_role"}),
            json!({"kind":"execute","title":"mcp__cockpit-board__consult_role"}),
            json!({"title":"mcp__cockpit-board__consult_role","serverName":"other"}),
            json!({"title":"mcp__cockpit-board__consult_role_extra"}),
            json!({"title":"unrelated","rawInput":{"serverName":"cockpit-board","toolName":"consult_role"}}),
            json!({"title":"consult_role"}),
            json!({"kind":"delete"}),
            json!({}),
        ] {
            assert_eq!(action(tc, true), Permission::Ask);
        }
        let params = json!({"toolCall":role});
        for (mode, sandbox) in [
            (Mode::Chat, None),
            (Mode::Work, Some(SandboxPolicy::ReadOnly)),
        ] {
            assert!(matches!(
                evaluate_acp_permission(
                    mode,
                    ApprovalPolicy::Manual,
                    sandbox,
                    false,
                    true,
                    &params
                ),
                Permission::Reject(_)
            ));
        }
    }

    #[test]
    fn permissions_never_fall_back_to_a_permanent_or_unrelated_option() {
        let opts = json!({"options":[{"kind":"allow_always","optionId":"global"},{"kind":"reject_always","optionId":"block"}]});
        for allow in [false, true] {
            assert_eq!(
                permission_response(&opts, allow)["outcome"]["outcome"],
                "cancelled"
            );
        }
    }

    #[test]
    fn enforces_readonly_and_network_sandbox_on_acp_permissions() {
        fn evaluate_acp_permission(
            mode: Mode,
            policy: ApprovalPolicy,
            sandbox: Option<SandboxPolicy>,
            network: bool,
            params: &Value,
        ) -> (Value, Option<String>) {
            let result =
                super::evaluate_acp_permission(mode, policy, sandbox, network, false, params);
            let response = permission_response(params, result == Permission::Allow);
            let warning = match result {
                Permission::Reject(message) => message,
                _ => None,
            };
            (response, warning)
        }
        let make_params = |kind: Option<&str>| {
            let mut tc = json!({ "title": "Test tool" });
            if let Some(k) = kind {
                tc["kind"] = json!(k);
            }
            json!({
                "sessionId": "s1",
                "toolCall": tc,
                "options": [
                    { "optionId": "allow", "kind": "allow_once" },
                    { "optionId": "reject", "kind": "reject_once" }
                ]
            })
        };

        // Chat mode rejects everything including read.
        let (resp, warn) = evaluate_acp_permission(
            Mode::Chat,
            ApprovalPolicy::Yolo,
            None,
            false,
            &make_params(Some("read")),
        );
        assert_eq!(resp["outcome"]["optionId"], "reject");
        assert!(warn.is_none());

        // Work + ReadOnly allows read/search/think.
        for allowed in ["read", "search", "think"] {
            let (resp, warn) = evaluate_acp_permission(
                Mode::Work,
                ApprovalPolicy::Yolo,
                Some(SandboxPolicy::ReadOnly),
                false,
                &make_params(Some(allowed)),
            );
            assert_eq!(
                resp["outcome"]["optionId"], "allow",
                "expected {allowed} allowed"
            );
            assert!(warn.is_none());
        }

        // Work + ReadOnly fails closed on write/shell/fetch/other/missing.
        for blocked in [
            Some("edit"),
            Some("delete"),
            Some("move"),
            Some("execute"),
            Some("fetch"),
            Some("other"),
            None,
        ] {
            let (resp, warn) = evaluate_acp_permission(
                Mode::Work,
                ApprovalPolicy::Yolo,
                Some(SandboxPolicy::ReadOnly),
                false,
                &make_params(blocked),
            );
            assert_eq!(
                resp["outcome"]["optionId"], "reject",
                "expected {blocked:?} rejected"
            );
            assert!(warn.is_some());
        }

        // Work + WorkspaceWrite blocks fetch when network_access = false, allows when true.
        let (resp_no_net, warn_no_net) = evaluate_acp_permission(
            Mode::Work,
            ApprovalPolicy::Yolo,
            Some(SandboxPolicy::WorkspaceWrite),
            false,
            &make_params(Some("fetch")),
        );
        assert_eq!(resp_no_net["outcome"]["optionId"], "reject");
        assert!(warn_no_net.is_some());

        let (resp_net, warn_net) = evaluate_acp_permission(
            Mode::Work,
            ApprovalPolicy::Yolo,
            Some(SandboxPolicy::WorkspaceWrite),
            true,
            &make_params(Some("fetch")),
        );
        assert_eq!(resp_net["outcome"]["optionId"], "allow");
        assert!(warn_net.is_none());

        let (resp_edit, warn_edit) = evaluate_acp_permission(
            Mode::Work,
            ApprovalPolicy::Yolo,
            Some(SandboxPolicy::WorkspaceWrite),
            false,
            &make_params(Some("edit")),
        );
        assert_eq!(resp_edit["outcome"]["optionId"], "allow");
        assert!(warn_edit.is_none());

        // Work + Manual (with no explicit sandbox) allows reads and asks for edits.
        let (resp_man_read, warn_man_read) = evaluate_acp_permission(
            Mode::Work,
            ApprovalPolicy::Manual,
            None,
            false,
            &make_params(Some("read")),
        );
        assert_eq!(resp_man_read["outcome"]["optionId"], "allow");
        assert!(warn_man_read.is_none());

        assert_eq!(
            super::evaluate_acp_permission(
                Mode::Work,
                ApprovalPolicy::Manual,
                None,
                false,
                false,
                &make_params(Some("edit"))
            ),
            Permission::Ask
        );
    }
}
