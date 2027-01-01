use super::{
    agy_acp::{
        env_fingerprint, evaluate_acp_permission_with_policy, is_meaningful_acp_update, option_id,
        parse_acp_session_update, parse_acp_usage, permission_response, resolve_git_common_dir,
        wait_cancelled, Permission,
    },
    build_command, chat_scratch_dir, check_profile_enforcement, resolve_binary, select_cwd,
};
use crate::{
    model_policy::RetiredAliases,
    permissions::{PermissionOverride, PermissionProfile, SandboxCapabilities},
    store::approvals::ApprovalQueue,
    timeouts::{
        ActivityWatchdog, DeadlineConfig, TimeoutKind, TimeoutSource, GROK_ACP_PROMPT_DEADLINE,
    },
    ApprovalPolicy, Backend, BackendCapabilities, BackendFuture, BackendHealth, Mode, ModelSpec,
    ProviderId, SandboxPolicy, TurnEvent, TurnHandle, TurnRequest, UsageGranularity,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::{
    collections::{hash_map::Entry, BTreeMap, HashMap, HashSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex as StdMutex, Weak,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout},
    sync::{mpsc, oneshot, watch, Mutex},
};

const PROCESS_EXITED: &str = "grok acp process exited";
const BINARY_MISSING: &str =
    "grok binary not found in PATH or ~/.grok/bin. Install Grok Build CLI and run `grok login`.";
const AUTH_HINT: &str =
    "Grok CLI found; run `grok login` (or `grok login --device-auth`) to sign in, then click Check";
const AUTH_REQUIRED: &str =
    "Grok is not authenticated. Run `grok login` in a terminal (then retry).";
const MAX_ACP_CLIENT_POOL: usize = 4;

#[derive(Clone)]
struct ActiveSessionSink {
    tx: mpsc::Sender<TurnEvent>,
    cancel: watch::Receiver<bool>,
    mode: Mode,
    approval_policy: ApprovalPolicy,
    approvals: Option<ApprovalQueue>,
    approval_scope: String,
    sandbox_policy: Option<SandboxPolicy>,
    network_access: bool,
    permission_profile: Option<PermissionProfile>,
    permission_overrides: Option<PermissionOverride>,
    workspace_root: Option<PathBuf>,
    git_common_dir: Option<PathBuf>,
    watchdog: Arc<ActivityWatchdog>,
    saw_usage: Arc<AtomicBool>,
}

type RpcResult = Result<Value, String>;
type PendingRequests = StdMutex<HashMap<u64, oneshot::Sender<RpcResult>>>;
type ActiveTurns = Mutex<HashMap<String, ActiveSessionSink>>;
type SessionClients = Mutex<HashMap<String, Weak<GrokAcpClient>>>;

struct PendingRequest<'a> {
    id: u64,
    pending: &'a PendingRequests,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        self.pending.lock().unwrap().remove(&self.id);
    }
}

struct GrokAcpClient {
    _child: Child,
    outgoing: mpsc::UnboundedSender<Value>,
    next_id: AtomicU64,
    pending: Arc<PendingRequests>,
    active_turns: Arc<ActiveTurns>,
    alive: Arc<AtomicBool>,
    agent_version: Option<String>,
    auth_methods: Vec<String>,
    prefer_api_key: bool,
    auth: Mutex<AuthState>,
    init_model_state: Option<Value>,
}

#[derive(Default)]
struct AuthState {
    authenticated: bool,
    generation: u64,
}

impl GrokAcpClient {
    async fn spawn(
        resolved_binary: &Path,
        env: &BTreeMap<String, String>,
        api_key_env: Option<&str>,
    ) -> Result<Arc<Self>, String> {
        let mut cmd = build_command(
            resolved_binary,
            &["--no-auto-update".into(), "agent".into(), "stdio".into()],
        );
        cmd.envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let api_key = api_key_env
            .and_then(|name| env.get(name).cloned().or_else(|| std::env::var(name).ok()))
            .filter(|value| !value.trim().is_empty());
        let prefer_api_key = api_key.is_some();
        // Only explicit configuration may pass a metered API key to Grok.
        cmd.env_remove("XAI_API_KEY");
        if let Some(value) = &api_key {
            cmd.env("XAI_API_KEY", value);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("Failed to spawn grok agent stdio: {err}"))?;
        let mut stdin = child.stdin.take().ok_or("Missing Grok ACP stdin pipe")?;
        let stdout = child.stdout.take().ok_or("Missing Grok ACP stdout pipe")?;
        let (outgoing, mut messages) = mpsc::unbounded_channel::<Value>();
        let pending = Arc::new(PendingRequests::default());
        let active_turns = Arc::new(ActiveTurns::default());
        let alive = Arc::new(AtomicBool::new(true));

        {
            let outgoing = outgoing.clone();
            let pending = pending.clone();
            let active_turns = active_turns.clone();
            let alive = alive.clone();
            tokio::spawn(async move {
                // A single writer finishes each line even if its request is cancelled.
                let write_messages = async {
                    while let Some(payload) = messages.recv().await {
                        stdin.write_all(format!("{payload}\n").as_bytes()).await?;
                        stdin.flush().await?;
                    }
                    Ok::<(), std::io::Error>(())
                };
                tokio::select! {
                    _ = write_messages => {}
                    _ = read_messages(stdout, &outgoing, &pending, &active_turns, api_key.as_deref()) => {}
                }
                alive.store(false, Ordering::Release);
                for (_, tx) in pending.lock().unwrap().drain() {
                    let _ = tx.send(Err(PROCESS_EXITED.into()));
                }
            });
        }

        let mut client = Self {
            _child: child,
            outgoing,
            next_id: AtomicU64::new(1),
            pending,
            active_turns,
            alive,
            agent_version: None,
            auth_methods: Vec::new(),
            prefer_api_key,
            auth: Mutex::new(AuthState::default()),
            init_model_state: None,
        };
        let result = client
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
                12,
            )
            .await
            .map_err(|error| {
                if error.starts_with("ACP error ") {
                    let code = error.split(':').next().unwrap_or("ACP error");
                    format!("Grok ACP initialization failed ({code})")
                } else {
                    error
                }
            })?;

        client.agent_version = result["agentInfo"]["version"]
            .as_str()
            .or_else(|| result["_meta"]["agentVersion"].as_str())
            .map(String::from);
        client.auth_methods = result["authMethods"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|method| method["id"].as_str().map(String::from))
            .collect();
        client.init_model_state = result["_meta"].get("modelState").cloned();
        client.authentication(true).await;
        if !client.is_alive() {
            return Err(PROCESS_EXITED.into());
        }

        Ok(Arc::new(client))
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    async fn authentication(&self, retry: bool) -> Option<u64> {
        let mut auth = self.auth.lock().await;
        if retry && !auth.authenticated {
            self.authenticate(&mut auth).await;
        }
        auth.authenticated.then_some(auth.generation)
    }

    async fn authenticate(&self, auth: &mut AuthState) {
        let method_id = choose_auth_method(&self.auth_methods, self.prefer_api_key);
        auth.authenticated = self
            .request(
                "authenticate",
                json!({ "methodId": method_id, "_meta": { "headless": true } }),
                20,
            )
            .await
            .is_ok();
        auth.generation += 1;
    }

    async fn invalidate_auth(&self, generation: u64) {
        let mut auth = self.auth.lock().await;
        if auth.generation == generation {
            auth.authenticated = false;
        }
    }

    async fn request(&self, method: &str, params: Value, timeout_secs: u64) -> RpcResult {
        let (_request, rx) = self.send_request(method, params)?;
        match tokio::time::timeout(Duration::from_secs(timeout_secs), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(PROCESS_EXITED.into()),
            Err(_) => Err(format!("ACP request '{method}' timed out")),
        }
    }

    async fn session_request(&self, method: &str, params: Value, timeout_secs: u64) -> RpcResult {
        let generation = self.authentication(false).await.ok_or(AUTH_REQUIRED)?;
        let result = self.request(method, params.clone(), timeout_secs).await;
        if !result.as_ref().is_err_and(|err| is_auth_required(err)) {
            return result;
        }

        // Refresh an expired login once before retrying a session operation. A concurrent
        // request may already have performed the refresh, even if its attempt failed.
        let mut auth = self.auth.lock().await;
        if auth.generation == generation {
            self.authenticate(&mut auth).await;
        }
        let refreshed = auth.authenticated.then_some(auth.generation);
        drop(auth);
        let refreshed = refreshed.ok_or(AUTH_REQUIRED)?;
        let result = self.request(method, params, timeout_secs).await;
        if result.as_ref().is_err_and(|err| is_auth_required(err)) {
            self.invalidate_auth(refreshed).await;
        }
        result
    }

    fn send_request(
        &self,
        method: &str,
        params: Value,
    ) -> Result<(PendingRequest<'_>, oneshot::Receiver<RpcResult>), String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap();
            if !self.is_alive() {
                return Err(PROCESS_EXITED.into());
            }
            pending.insert(id, tx);
        }
        let request = PendingRequest {
            id,
            pending: &self.pending,
        };
        self.outgoing
            .send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .map_err(|_| PROCESS_EXITED)?;
        Ok((request, rx))
    }

    fn notify(&self, method: &str, params: Value) {
        let _ = self
            .outgoing
            .send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    async fn close_session(&self, sid: &str) {
        let _ = self
            .request("session/close", json!({ "sessionId": sid }), 5)
            .await;
    }
}

async fn read_messages(
    stdout: ChildStdout,
    outgoing: &mpsc::UnboundedSender<Value>,
    pending: &PendingRequests,
    active_turns: &ActiveTurns,
    api_key: Option<&str>,
) {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let params = &message["params"];
        let method = message["method"].as_str();
        match (message.get("id"), method) {
            (Some(id), None) => {
                let Some(id) = id.as_u64() else { continue };
                if let Some(tx) = pending.lock().unwrap().remove(&id) {
                    let result = match message.get("error") {
                        Some(error) => {
                            let message = error["message"].as_str().unwrap_or("Unknown error");
                            let message = api_key.map_or_else(
                                || message.to_owned(),
                                |key| message.replace(key, "[redacted]"),
                            );
                            Err(format!("ACP error {}: {message}", error["code"]))
                        }
                        None => Ok(message["result"].clone()),
                    };
                    let _ = tx.send(result);
                }
            }
            (Some(id), Some("session/request_permission")) => {
                let sink = session_sink(active_turns, params).await;
                let (params, id, outgoing) = (params.clone(), id.clone(), outgoing.clone());
                // A human approval can wait while other sessions continue to stream.
                tokio::spawn(async move {
                    let result = handle_permission(sink, &params).await;
                    let _ = outgoing.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                });
            }
            (Some(id), Some(_)) => {
                let _ = outgoing.send(json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32601, "message": "Method not found" }
                }));
            }
            (None, Some("session/update")) => {
                if let Some(mut sink) = session_sink(active_turns, params).await {
                    if is_meaningful_acp_update(params) {
                        sink.watchdog.record_progress();
                    }
                    for event in parse_acp_session_update(params) {
                        let is_usage = matches!(event, TurnEvent::UsageReport { .. });
                        tokio::select! {
                            biased;
                            _ = wait_cancelled(&mut sink.cancel) => break,
                            sent = sink.tx.send(event) => {
                                if sent.is_ok() && is_usage {
                                    sink.saw_usage.store(true, Ordering::Release);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

async fn session_sink(active_turns: &ActiveTurns, params: &Value) -> Option<ActiveSessionSink> {
    let sid = params["sessionId"].as_str()?;
    active_turns.lock().await.get(sid).cloned()
}

async fn handle_permission(sink: Option<ActiveSessionSink>, params: &Value) -> Value {
    let Some(mut sink) = sink else {
        return permission_response(params, false);
    };
    if *sink.cancel.borrow() || sink.tx.is_closed() {
        return permission_response(params, false);
    }
    sink.watchdog.record_progress();
    let decision = evaluate_acp_permission_with_policy(
        sink.mode,
        sink.approval_policy,
        sink.sandbox_policy,
        sink.network_access,
        false,
        sink.permission_profile.as_ref(),
        sink.permission_overrides.as_ref(),
        sink.workspace_root.as_deref(),
        sink.git_common_dir.as_deref(),
        params,
    );
    let allowed = match decision {
        Permission::Allow => true,
        Permission::Reject(message) => {
            sink.tx
                .send(TurnEvent::Warning {
                    code: "sandbox_permission_denied".into(),
                    message: message
                        .unwrap_or_else(|| "Grok tools are disabled in Chat mode.".into()),
                })
                .await
                .ok();
            false
        }
        Permission::Ask => {
            let mut action = params["toolCall"].clone();
            if let (Some(queue), Some(fields), Some(_)) = (
                sink.approvals,
                action.as_object_mut(),
                option_id(params, "allow_once"),
            ) {
                fields.remove("toolCallId");
                fields.remove("status");
                let can_remember = fields.get("rawInput").is_some_and(|value| match value {
                    Value::Object(value) => !value.is_empty(),
                    Value::String(value) => !value.trim().is_empty(),
                    Value::Array(value) => !value.is_empty(),
                    _ => false,
                });
                tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut sink.cancel) => false,
                    _ = sink.tx.closed() => false,
                    choice = queue.ask_with_watchdog(
                        &sink.approval_scope,
                        action,
                        can_remember,
                        &sink.tx,
                        Some(&sink.watchdog),
                    ) => choice,
                }
            } else {
                let _ = sink
                    .tx
                    .send(TurnEvent::Warning {
                        code: "sandbox_permission_denied".into(),
                        message: "Grok could not obtain a one-time approval for this tool.".into(),
                    })
                    .await;
                false
            }
        }
    };
    permission_response(
        params,
        allowed && !*sink.cancel.borrow() && !sink.tx.is_closed(),
    )
}

fn choose_auth_method(auth_methods: &[String], prefer_api_key: bool) -> &str {
    ["xai.api_key", "cached_token", "grok.com"]
        .iter()
        .filter(|method| prefer_api_key || **method != "xai.api_key")
        .find_map(|preferred| auth_methods.iter().find(|id| id == preferred))
        .or_else(|| {
            auth_methods
                .iter()
                .find(|method| method.as_str() != "xai.api_key")
        })
        .map_or("cached_token", String::as_str)
}

fn is_auth_required(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("authentication required") || error.contains("not authenticated")
}

fn split_model_and_effort<'a>(
    model_id: &'a str,
    explicit_effort: Option<&'a str>,
) -> (&'a str, Option<&'a str>) {
    for effort in ["xhigh", "max", "high", "medium", "low"] {
        if let Some(base) = model_id
            .strip_suffix(effort)
            .and_then(|prefix| prefix.strip_suffix('-'))
            .filter(|base| !base.is_empty())
        {
            return (base, explicit_effort.or(Some(effort)));
        }
    }
    (model_id, explicit_effort)
}

fn map_grok_effort<'a>(model_id: &str, effort: &'a str) -> &'a str {
    match effort {
        "xhigh" | "max" if model_id.starts_with("grok-5") => "max",
        "xhigh" | "max" if model_id == "grok-4.5" => "high",
        "xhigh" | "max" => "xhigh",
        level => level,
    }
}

const FALLBACK_MODELS: [(&str, &str); 4] = [
    ("grok-5-beta", "Grok 5 (Beta)"),
    ("grok-4.7", "Grok 4.7"),
    ("grok-4.6", "Grok 4.6"),
    ("grok-4.5", "Grok 4.5"),
];

fn model_spec(provider_id: &str, id: &str, name: Option<&str>) -> ModelSpec {
    let context_window = match id {
        id if id.starts_with("grok-5") => Some(256_000),
        "grok-4.7" | "grok-4.6" | "grok-4.5" => Some(500_000),
        _ => None,
    };
    let display_name = name.unwrap_or_else(|| {
        FALLBACK_MODELS
            .iter()
            .find(|(known_id, _)| *known_id == id)
            .map_or(id, |(_, name)| *name)
    });
    ModelSpec {
        provider_id: ProviderId(provider_id.into()),
        model_id: id.into(),
        display_name: display_name.into(),
        context_window,
        supports_reasoning: Some(true),
    }
}

fn fallback_models(provider_id: &str) -> Vec<ModelSpec> {
    FALLBACK_MODELS
        .iter()
        .map(|(id, name)| model_spec(provider_id, id, Some(name)))
        .collect()
}

fn parse_grok_models(
    provider_id: &str,
    session_new_result: &Value,
    init_model_state: Option<&Value>,
) -> Vec<ModelSpec> {
    let model_option = session_new_result["configOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|option| option["id"] == "model")
        .map(|option| &option["options"]);
    let sources = [
        (model_option, "value"),
        (
            session_new_result["models"].get("availableModels"),
            "modelId",
        ),
        (
            init_model_state.and_then(|models| models.get("availableModels")),
            "modelId",
        ),
    ];

    for (entries, id_key) in sources {
        let mut seen = HashSet::new();
        let models: Vec<_> = entries
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let id = entry[id_key].as_str().filter(|id| {
                    !id.is_empty()
                        && !matches!(id.to_ascii_lowercase().as_str(), "default" | "auto")
                })?;
                seen.insert(id)
                    .then(|| model_spec(provider_id, id, entry["name"].as_str()))
            })
            .collect();
        if !models.is_empty() {
            return models;
        }
    }
    Vec::new()
}

fn build_grok_prompt(req: &TurnRequest) -> (Vec<Value>, Vec<TurnEvent>) {
    let mut blocks = vec![json!({ "type": "text", "text": req.cli_prompt() })];
    let mut warnings = Vec::new();
    for attachment in &req.attachments {
        let path = &attachment.path;
        let extension_mime = match path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("png") => Some("image/png"),
            Some("jpg" | "jpeg") => Some("image/jpeg"),
            Some("webp") => Some("image/webp"),
            Some("gif") => Some("image/gif"),
            _ => None,
        };
        let mime = attachment
            .media_type
            .as_deref()
            .filter(|mime| mime.starts_with("image/"))
            .or(extension_mime);

        let block = if let Some(mime) = mime {
            std::fs::read(path).ok().map(|bytes| {
                json!({ "type": "image", "data": STANDARD.encode(bytes), "mimeType": mime })
            })
        } else {
            read_embedded_text(path).map(|text| {
                json!({
                    "type": "resource",
                    "resource": { "uri": path.to_string_lossy(), "text": text }
                })
            })
        };

        if let Some(block) = block {
            blocks.push(block);
        } else {
            let name = attachment
                .display_name
                .as_deref()
                .or_else(|| path.file_name().and_then(|name| name.to_str()))
                .unwrap_or("attachment");
            warnings.push(TurnEvent::Warning {
                code: "attachment_skipped".into(),
                message: format!(
                    "Could not attach '{name}'. Use a readable image or UTF-8 file up to 256 KiB."
                ),
            });
        }
    }

    (blocks, warnings)
}

fn read_embedded_text(path: &Path) -> Option<String> {
    const MAX_TEXT_BYTES: u64 = 256 * 1024;
    let metadata = path.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_TEXT_BYTES {
        return None;
    }
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(MAX_TEXT_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= MAX_TEXT_BYTES).then_some(text)
}

pub struct GrokAcpAdapter {
    pub(crate) aliases: RetiredAliases,
    provider_id: ProviderId,
    binary: PathBuf,
    default_effort: Option<String>,
    api_key_env: Option<String>,
    model_catalog: Vec<String>,
    deadline: DeadlineConfig,
    clients: Mutex<Vec<(String, Arc<GrokAcpClient>)>>,
    session_clients: Arc<SessionClients>,
    cached_models: Mutex<Option<Vec<ModelSpec>>>,
}

impl GrokAcpAdapter {
    pub fn new(
        provider_id: String,
        binary: PathBuf,
        default_effort: Option<String>,
        api_key_env: Option<String>,
        model_catalog: Vec<String>,
        timeouts: Option<DeadlineConfig>,
    ) -> Self {
        Self {
            aliases: Default::default(),
            provider_id: ProviderId(provider_id),
            binary,
            default_effort,
            api_key_env,
            model_catalog,
            deadline: timeouts
                .unwrap_or_default()
                .merge_with_fallback(&GROK_ACP_PROMPT_DEADLINE),
            clients: Mutex::new(Vec::new()),
            session_clients: Arc::new(SessionClients::default()),
            cached_models: Mutex::new(None),
        }
    }

    async fn get_client(
        &self,
        env: &BTreeMap<String, String>,
    ) -> Result<(Arc<GrokAcpClient>, bool), String> {
        let key = env_fingerprint(env);
        let mut clients = self.clients.lock().await;
        clients.retain(|(_, client)| client.is_alive());
        if let Some(pos) = clients.iter().position(|(candidate, _)| candidate == &key) {
            let entry = clients.remove(pos);
            let client = entry.1.clone();
            clients.push(entry);
            return Ok((client, false));
        }
        let binary = resolve_binary(&self.binary).ok_or(BINARY_MISSING)?;
        let client = GrokAcpClient::spawn(&binary, env, self.api_key_env.as_deref()).await?;
        if key.is_empty() {
            *self.cached_models.lock().await = None;
        }
        if clients.len() >= MAX_ACP_CLIENT_POOL {
            clients.remove(0);
        }
        self.session_clients
            .lock()
            .await
            .retain(|_, client| client.upgrade().is_some_and(|client| client.is_alive()));
        clients.push((key, client.clone()));
        Ok((client, true))
    }

    fn merge_models(&self, mut live_models: Vec<ModelSpec>) -> Vec<ModelSpec> {
        let provider = &self.provider_id.0;
        for fallback in fallback_models(provider) {
            if !live_models
                .iter()
                .any(|model| model.model_id == fallback.model_id)
            {
                live_models.push(fallback);
            }
        }

        let mut seen = HashSet::new();
        let mut models = Vec::new();
        for id in &self.model_catalog {
            if seen.insert(id.clone()) {
                let model = live_models
                    .iter()
                    .find(|model| model.model_id == *id)
                    .cloned()
                    .unwrap_or_else(|| model_spec(provider, id, None));
                models.push(model);
            }
        }
        models.extend(
            live_models
                .into_iter()
                .filter(|model| seen.insert(model.model_id.clone())),
        );
        self.aliases.filter(models)
    }
}

impl Backend for GrokAcpAdapter {
    fn id(&self) -> ProviderId {
        self.provider_id.clone()
    }

    fn validate_model(&self, id: &str) -> Result<(), String> {
        self.aliases.validate(&self.provider_id.0, id)?;
        let (base, _) = split_model_and_effort(id, None);
        self.aliases.validate(&self.provider_id.0, base)
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            supports_resume: true,
            supports_streaming: true,
            supports_native_tools: true,
            supports_mcp_injection: false,
            supports_attachments: true,
            supports_tool_disable: true,
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities {
                limitations: vec![
                    "ACP permission enforcement depends on Grok reporting accurate tool calls, inputs, and locations.".into(),
                ],
                ..SandboxCapabilities::full()
            },
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move {
            let (client, spawned) = match self.get_client(&BTreeMap::new()).await {
                Ok(client) => client,
                Err(message) => {
                    return Ok(BackendHealth {
                        reachable: false,
                        authenticated: None,
                        version: None,
                        message: Some(message),
                    });
                }
            };
            let authenticated = client.authentication(!spawned).await.is_some();
            let version = client.agent_version.as_ref().map_or_else(
                || "grok acp".to_string(),
                |version| format!("grok acp {version}"),
            );
            Ok(BackendHealth {
                reachable: true,
                authenticated: Some(authenticated),
                version: Some(version),
                message: Some(if authenticated {
                    "grok agent stdio (ACP)".into()
                } else {
                    AUTH_HINT.into()
                }),
            })
        })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        Box::pin(async move {
            let Ok((client, spawned)) = self.get_client(&BTreeMap::new()).await else {
                return Ok(self.merge_models(Vec::new()));
            };
            if client.authentication(!spawned).await.is_none() {
                return Ok(self.merge_models(Vec::new()));
            }

            let mut cache = self.cached_models.lock().await;
            if !client.is_alive() {
                return Ok(self.merge_models(Vec::new()));
            }
            if let Some(models) = cache.as_ref() {
                return Ok(self.aliases.filter(models.clone()));
            }

            let probe = client
                .session_request(
                    "session/new",
                    json!({ "cwd": chat_scratch_dir().to_string_lossy(), "mcpServers": [] }),
                    12,
                )
                .await;
            let session = probe.as_ref().unwrap_or(&Value::Null);
            let models = parse_grok_models(
                &self.provider_id.0,
                session,
                client.init_model_state.as_ref(),
            );
            if let Some(sid) = session["sessionId"].as_str() {
                client.close_session(sid).await;
            }
            let cacheable = probe.is_ok() && !models.is_empty();
            let models = self.merge_models(models);
            if cacheable {
                *cache = Some(models.clone());
            }
            Ok(models)
        })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        Box::pin(async move {
            self.validate_model(&req.model_id)?;
            let capabilities = self.capabilities().sandbox;
            check_profile_enforcement(
                req.permission_profile.as_ref(),
                req.permission_overrides.as_ref(),
                &capabilities,
            )?;

            let (client, spawned) = self.get_client(&req.env).await?;
            let default_effort = self.default_effort.clone();
            let provider_id = self.provider_id.clone();
            let session_clients = self.session_clients.clone();
            let deadline = req
                .timeouts
                .unwrap_or_default()
                .merge_with_fallback(&self.deadline);
            let (handle, tx, mut cancel_rx) = TurnHandle::channel(128);
            tokio::spawn(async move {
                let terminal = if client.authentication(!spawned).await.is_none() {
                    turn_error("grok_auth_required", AUTH_REQUIRED, false)
                } else {
                    let cwd = select_cwd(req.mode, req.workspace_root.as_ref());
                    match open_session(&client, &req, &cwd, &tx).await {
                        Err(event) => event,
                        Ok(session) => {
                            session_clients
                                .lock()
                                .await
                                .insert(session.id.clone(), Arc::downgrade(&client));
                            if let Err(event) = set_model_and_effort(
                                &client,
                                &session,
                                &req,
                                default_effort.as_deref(),
                                &tx,
                            )
                            .await
                            {
                                if session.fresh {
                                    session_clients.lock().await.remove(&session.id);
                                    client.close_session(&session.id).await;
                                }
                                let _ = tx.send(event).await;
                                return;
                            }
                            if session.fresh {
                                let _ = tx
                                    .send(TurnEvent::SessionBound {
                                        provider_session_id: session.id.clone(),
                                    })
                                    .await;
                            }
                            prompt_session(
                                &client,
                                &session.id,
                                &req,
                                provider_id,
                                &cwd,
                                deadline,
                                &tx,
                                &mut cancel_rx,
                            )
                            .await
                        }
                    }
                };
                let _ = tx.send(terminal).await;
            });
            Ok(handle)
        })
    }

    fn close_session<'a>(&'a self, provider_session_id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let client = self
                .session_clients
                .lock()
                .await
                .remove(provider_session_id)
                .and_then(|client| client.upgrade())
                .filter(|client| client.is_alive());
            if let Some(client) = client {
                client.close_session(provider_session_id).await;
            }
            Ok(())
        })
    }
}

fn turn_error(code: &str, message: impl Into<String>, retryable: bool) -> TurnEvent {
    TurnEvent::TurnError {
        code: code.into(),
        message: message.into(),
        retryable,
    }
}

struct OpenSession {
    id: String,
    fresh: bool,
    details: Value,
}

async fn open_session(
    client: &GrokAcpClient,
    req: &TurnRequest,
    cwd: &Path,
    tx: &mpsc::Sender<TurnEvent>,
) -> Result<OpenSession, TurnEvent> {
    let cwd = cwd.to_string_lossy();
    if let Some(sid) = &req.provider_session_id {
        if client.active_turns.lock().await.contains_key(sid) {
            return Err(session_busy());
        }
        for method in ["session/resume", "session/load"] {
            match client
                .session_request(
                    method,
                    json!({ "sessionId": sid, "cwd": cwd, "mcpServers": [] }),
                    15,
                )
                .await
            {
                Ok(details) => {
                    return Ok(OpenSession {
                        id: sid.clone(),
                        fresh: false,
                        details,
                    })
                }
                Err(err) if is_auth_required(&err) => {
                    return Err(turn_error("grok_auth_required", AUTH_REQUIRED, false));
                }
                Err(_) => {}
            }
        }
        let _ = tx
            .send(TurnEvent::Warning {
                code: "stale_acp_session".into(),
                message: "Previous Grok ACP session expired; started a fresh binding.".into(),
            })
            .await;
    }

    let details = client
        .session_request("session/new", json!({ "cwd": cwd, "mcpServers": [] }), 15)
        .await
        .map_err(|err| {
            if is_auth_required(&err) {
                turn_error("grok_auth_required", AUTH_REQUIRED, false)
            } else {
                turn_error("acp_session_error", err, true)
            }
        })?;
    let id = details["sessionId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            turn_error(
                "acp_no_session_id",
                "ACP session/new returned no sessionId",
                false,
            )
        })?
        .to_owned();
    Ok(OpenSession {
        id,
        fresh: true,
        details,
    })
}

fn setter_acknowledged(response: &Value, config_id: &str, expected: &str) -> bool {
    (response.is_object() || response.is_null())
        && response["success"] != false
        && response["error"].is_null()
        && (config_id != "model"
            || [
                response.get("modelId"),
                response["models"].get("currentModelId"),
            ]
            .into_iter()
            .flatten()
            .all(|current| current == expected))
        && response["configOptions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|option| option["id"] == config_id)
            .filter_map(|option| option.get("currentValue"))
            .all(|current| current == expected)
}

async fn set_model_and_effort(
    client: &GrokAcpClient,
    session: &OpenSession,
    req: &TurnRequest,
    default_effort: Option<&str>,
    tx: &mpsc::Sender<TurnEvent>,
) -> Result<(), TurnEvent> {
    let (base_model, effort) =
        split_model_and_effort(&req.model_id, req.reasoning_effort.as_deref());
    let sid = &session.id;
    let model_result = client
        .session_request(
            "session/set_config_option",
            json!({ "sessionId": sid, "configId": "model", "value": base_model }),
            8,
        )
        .await;
    if !model_result.is_ok_and(|response| setter_acknowledged(&response, "model", base_model)) {
        let fallback = client
            .session_request(
                "session/set_model",
                json!({ "sessionId": sid, "modelId": base_model }),
                8,
            )
            .await;
        if fallback.as_ref().is_err_and(|err| is_auth_required(err)) {
            return Err(turn_error("grok_auth_required", AUTH_REQUIRED, false));
        }
        if !fallback.is_ok_and(|response| setter_acknowledged(&response, "model", base_model)) {
            return Err(turn_error(
                "grok_model_unavailable",
                format!("Grok could not select model '{base_model}'. Check model availability and beta access."),
                false,
            ));
        }
    }

    if let Some(effort) = effort.or(default_effort) {
        let level = map_grok_effort(base_model, effort);
        let advertised_id = session.details["configOptions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| option["id"].as_str())
            .find(|id| matches!(*id, "thought_level" | "reasoning_effort" | "effort"));
        let mut attempts = HashSet::new();
        for id in ["thought_level", "reasoning_effort"]
            .into_iter()
            .chain(advertised_id)
        {
            if !attempts.insert(id) {
                continue;
            }
            let result = client
                .session_request(
                    "session/set_config_option",
                    json!({ "sessionId": sid, "configId": id, "value": level }),
                    8,
                )
                .await;
            if result.as_ref().is_err_and(|err| is_auth_required(err)) {
                return Err(turn_error("grok_auth_required", AUTH_REQUIRED, false));
            }
            if result.is_ok_and(|response| setter_acknowledged(&response, id, level)) {
                return Ok(());
            }
        }
        let _ = tx
            .send(TurnEvent::Warning {
                code: "grok_effort_unset".into(),
                message: format!("Grok could not set reasoning effort to '{level}'. The model's default effort applies."),
            })
            .await;
    }
    Ok(())
}

fn session_busy() -> TurnEvent {
    turn_error(
        "acp_session_busy",
        "This Grok session already has an active turn.",
        true,
    )
}

#[allow(clippy::too_many_arguments)]
async fn prompt_session(
    client: &GrokAcpClient,
    sid: &str,
    req: &TurnRequest,
    provider_id: ProviderId,
    cwd: &Path,
    deadline: DeadlineConfig,
    tx: &mpsc::Sender<TurnEvent>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> TurnEvent {
    let Some(generation) = client.authentication(false).await else {
        return turn_error("grok_auth_required", AUTH_REQUIRED, false);
    };
    let (prompt, warnings) = build_grok_prompt(req);
    for warning in warnings {
        let _ = tx.send(warning).await;
    }
    let watchdog = Arc::new(ActivityWatchdog::from_deadline(&deadline));
    let saw_usage = Arc::new(AtomicBool::new(false));
    let workspace_root = req
        .workspace_root
        .clone()
        .or_else(|| (req.mode == Mode::Work).then(|| cwd.to_path_buf()));
    let git_common_dir = workspace_root.as_deref().and_then(resolve_git_common_dir);
    let (sink_cancel, sink_cancel_rx) = watch::channel(false);
    {
        let mut turns = client.active_turns.lock().await;
        match turns.entry(sid.into()) {
            Entry::Occupied(_) => return session_busy(),
            Entry::Vacant(entry) => entry.insert(ActiveSessionSink {
                tx: tx.clone(),
                cancel: sink_cancel_rx,
                mode: req.mode,
                approval_policy: req.approval_policy,
                approvals: req.approvals.clone(),
                approval_scope: json!([provider_id, cwd, env_fingerprint(&req.env)]).to_string(),
                sandbox_policy: req.sandbox_policy,
                network_access: req.network_access,
                permission_profile: req.permission_profile.clone(),
                permission_overrides: req.permission_overrides.clone(),
                workspace_root,
                git_common_dir,
                watchdog: watchdog.clone(),
                saw_usage: saw_usage.clone(),
            }),
        };
    }

    enum PromptOutcome {
        Response(RpcResult),
        Cancelled,
        TimedOut(TimeoutKind),
    }

    let outcome = if *cancel_rx.borrow() || tx.is_closed() {
        PromptOutcome::Cancelled
    } else {
        match client.send_request(
            "session/prompt",
            json!({ "sessionId": sid, "prompt": prompt }),
        ) {
            Err(err) => PromptOutcome::Response(Err(err)),
            Ok((pending, response)) => {
                let outcome = tokio::select! {
                    biased;
                    _ = wait_cancelled(cancel_rx) => PromptOutcome::Cancelled,
                    _ = tx.closed() => PromptOutcome::Cancelled,
                    result = response => {
                        PromptOutcome::Response(result.unwrap_or_else(|_| Err(PROCESS_EXITED.into())))
                    }
                    kind = watchdog.wait_expired() => PromptOutcome::TimedOut(kind),
                };
                if matches!(
                    outcome,
                    PromptOutcome::Cancelled | PromptOutcome::TimedOut(_)
                ) {
                    client.notify("session/cancel", json!({ "sessionId": sid }));
                }
                // Dropping the registration removes a cancelled or timed out pending request.
                drop(pending);
                outcome
            }
        }
    };
    let _ = sink_cancel.send(true);
    client.active_turns.lock().await.remove(sid);

    match outcome {
        PromptOutcome::Cancelled => TurnEvent::TurnComplete {
            stop_reason: Some("cancelled".into()),
        },
        PromptOutcome::TimedOut(kind) => {
            let error = watchdog.to_error(kind, TimeoutSource::Provider(provider_id.0));
            let code = if kind == TimeoutKind::Inactivity {
                "acp_inactivity_timeout"
            } else {
                "acp_total_timeout"
            };
            turn_error(code, error.to_string(), false)
        }
        PromptOutcome::Response(Ok(result)) => {
            if !saw_usage.load(Ordering::Acquire) {
                if let Some(usage) = parse_acp_usage(&result) {
                    let _ = tx.send(usage).await;
                }
            }
            TurnEvent::TurnComplete {
                stop_reason: Some(result["stopReason"].as_str().unwrap_or("end_turn").into()),
            }
        }
        PromptOutcome::Response(Err(err)) if is_auth_required(&err) => {
            client.invalidate_auth(generation).await;
            turn_error("grok_auth_required", AUTH_REQUIRED, false)
        }
        PromptOutcome::Response(Err(err)) => turn_error("acp_prompt_error", err, false),
    }
}

#[cfg(test)]
#[path = "grok_acp_tests.rs"]
mod tests;
