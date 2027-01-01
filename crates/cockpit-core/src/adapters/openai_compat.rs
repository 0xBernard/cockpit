use crate::tools::execute_call;
use crate::{
    adapters::{check_profile_enforcement, evaluate_builtin_tool_call},
    config::{ProviderConfig, ToolLimitBehavior, ToolLimitsConfig},
    permissions::SandboxCapabilities,
    timeouts::{ActivityWatchdog, TimeoutKind, TimeoutSource, TimeoutsConfig},
    Backend, BackendCapabilities, BackendFuture, BackendHealth, BackendResult, HistoryRole,
    ModelSpec, ProviderId, TurnEvent, TurnHandle, TurnRequest, UsageGranularity,
};
use futures_util::{future::join_all, StreamExt};
use reqwest::{
    header::{HeaderValue, AUTHORIZATION},
    Client, Method, RequestBuilder, Response, StatusCode,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

pub struct OpenAiCompatAdapter {
    pub(super) aliases: crate::model_policy::RetiredAliases,
    provider_id: ProviderId,
    base_url: Option<String>,
    key_source: Option<KeySource>,
    model_catalog: Vec<String>,
    client: Result<Client, &'static str>,
}

enum KeySource {
    #[cfg(windows)]
    Windows(super::cloud::Cloud),
    File(PathBuf),
    Env(String),
}

impl KeySource {
    async fn read(&self) -> BackendResult<Credential> {
        let (source, key) = match self {
            #[cfg(windows)]
            Self::Windows(cloud) => ("Windows Credential Manager".to_owned(), cloud.read()?),
            Self::File(path) => {
                let source = path.display().to_string();
                if !path.is_absolute() {
                    return Err(format!("api_key_file must be an absolute path: {source}").into());
                }
                let path = path.clone();
                let key = tokio::task::spawn_blocking(move || std::fs::read_to_string(path))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .ok_or_else(|| format!("Could not read API key file {source}"))?;
                (source, key.trim().to_owned())
            }
            Self::Env(name) => (name.clone(), std::env::var(name).unwrap_or_default()),
        };
        if key.trim().is_empty() {
            return Err(format!("API key is missing or empty (check {source})").into());
        }
        Ok(Credential { source, key })
    }
}

struct Credential {
    source: String,
    key: String,
}

impl Credential {
    fn header(&self) -> BackendResult<HeaderValue> {
        let mut bytes = b"Bearer ".to_vec();
        bytes.extend_from_slice(self.key.as_bytes());
        let mut header = HeaderValue::from_bytes(&bytes).map_err(|_| {
            format!(
                "API key cannot be used in an HTTP header (check {})",
                redact(&self.source, Some(self))
            )
        })?;
        header.set_sensitive(true);
        Ok(header)
    }
}

#[derive(Deserialize)]
struct ListedModels {
    data: Vec<ListedModel>,
}

#[derive(Deserialize)]
struct ListedModel {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, alias = "displayName")]
    display_name: Option<String>,
    #[serde(default)]
    recommended_api: Option<String>,
}

const GO_BASE: &str = "https://opencode.ai/inference/go/v1";
const GO_CHAT: &str = "https://opencode.ai/inference/go/openai/v1";

pub(crate) fn is_go(url: Option<&str>) -> bool {
    matches!(
        url.map(|v| v.trim_end_matches('/')),
        Some(GO_BASE | GO_CHAT)
    )
}

impl OpenAiCompatAdapter {
    pub fn new(provider_id: String, cfg: &ProviderConfig) -> Self {
        let key_source = cfg
            .api_key_file
            .as_ref()
            .map(|path| KeySource::File(PathBuf::from(path)))
            .or_else(|| cfg.api_key_env.clone().map(KeySource::Env));
        // Never use a stored secret with a user-edited destination. Existing
        // file/env profiles stay explicit until the user switches them over.
        #[cfg(windows)]
        let key_source = key_source.or_else(|| {
            super::cloud::Cloud::bound(&provider_id, cfg.base_url.as_deref()).map(KeySource::Windows)
        });
        Self {
            aliases: Default::default(),
            provider_id: ProviderId(provider_id),
            base_url: cfg
                .base_url
                .as_ref()
                .map(|url| url.trim_end_matches('/').to_owned()),
            key_source,
            model_catalog: cfg.model_catalog.clone(),
            client: Client::builder()
                .connect_timeout(PROBE_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "Could not initialize the OpenAI-compatible HTTP client"),
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
    ) -> BackendResult<(RequestBuilder, Option<Credential>)> {
        crate::model_policy::validate_endpoint(&self.provider_id.0, self.base_url.as_deref())?;
        let base_url = self
            .base_url
            .as_deref()
            .filter(|base_url| !base_url.is_empty())
            .ok_or("openai_compat requires base_url")?;
        // Go separates account and discovery endpoints from OpenAI chat.
        let base_url = if is_go(Some(base_url)) {
            if path == "chat/completions" {
                GO_CHAT
            } else {
                GO_BASE
            }
        } else {
            base_url
        };
        let client = self.client.as_ref().map_err(|message| *message)?;
        let mut request = client.request(method, format!("{base_url}/{path}"));
        if is_go(Some(base_url)) {
            request = request.header("User-Agent", concat!("Cockpit/", env!("CARGO_PKG_VERSION")));
        }
        let credential = match &self.key_source {
            Some(source) => {
                let credential = source.read().await?;
                request = request.header(AUTHORIZATION, credential.header()?);
                Some(credential)
            }
            None => None,
        };
        Ok((request, credential))
    }

    async fn chat_request(
        &self,
        session: &str,
    ) -> BackendResult<(RequestBuilder, Option<Credential>)> {
        let (mut request, credential) = self.request(Method::POST, "chat/completions").await?;
        if is_go(self.base_url.as_deref()) {
            request = request.header("x-opencode-session", session);
        }
        Ok((request, credential))
    }

    async fn fetch_models(&self) -> BackendResult<Vec<String>> {
        #[cfg(windows)]
        if let Some(KeySource::Windows(cloud)) = &self.key_source {
            return Ok(cloud.catalog(&cloud.read()?, &self.aliases).await?);
        }
        let (request, credential) = self.request(Method::GET, "models").await?;
        let response = request
            .timeout(PROBE_TIMEOUT)
            .send()
            .await
            .map_err(|error| transport_message(&error))?;
        let status = response.status();
        if !status.is_success() {
            return Err(status_message(status, credential.as_ref()).into());
        }
        let models = response
            .json::<ListedModels>()
            .await
            .map_err(|_| "Could not read the model list response")?;
        let go = is_go(self.base_url.as_deref());
        Ok(models
            .data
            .into_iter()
            .filter(|m| {
                !go || !matches!(
                    m.recommended_api.as_deref(),
                    Some("embeddings" | "systemone" | "decisions")
                )
            })
            .inspect(|m| {
                for label in [m.name.as_deref(), m.display_name.as_deref()]
                    .into_iter()
                    .flatten()
                {
                    self.aliases.observe(&m.id, label);
                }
            })
            .map(|model| model.id)
            .collect())
    }
}

impl Backend for OpenAiCompatAdapter {
    fn id(&self) -> ProviderId {
        self.provider_id.clone()
    }

    fn validate_model(&self, id: &str) -> Result<(), String> {
        self.aliases.validate(&self.provider_id.0, id)
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            supports_resume: false,
            supports_streaming: true,
            supports_native_tools: false,
            supports_mcp_injection: false,
            supports_attachments: true,
            supports_tool_disable: true,
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities {
                enforces_filesystem_boundary: true,
                enforces_network_isolation: true,
                enforces_git_restrictions: true,
                enforces_shell_allowlist: true,
                enforces_protected_paths: true,
                limitations: vec![
                    "Only Cockpit's local workspace tools (CodeIndex/Read/Write/Edit/Grep/Glob/consult_role) are exposed. No shell, git CLI, or web-fetch tools exist. Model API traffic still goes to the configured base_url.".into(),
                ],
            },
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move {
            let unreachable = |message| BackendHealth {
                reachable: false,
                authenticated: None,
                version: None,
                message: Some(message),
            };
            #[cfg(windows)]
            if matches!(&self.key_source, Some(KeySource::Windows(_))) {
                return Ok(match self.fetch_models().await {
                    Ok(_) => BackendHealth {
                        reachable: true,
                        authenticated: Some(true),
                        version: None,
                        message: None,
                    },
                    Err(error) => unreachable(error.to_string()),
                });
            }
            // Go's model listing is public. Only the usage endpoint verifies entitlement.
            let go = is_go(self.base_url.as_deref());
            if go && self.key_source.is_none() {
                return Ok(unreachable("OpenCode Go API key required".into()));
            }
            let path = if go { "usage" } else { "models" };
            let (request, credential) = match self.request(Method::GET, path).await {
                Ok(prepared) => prepared,
                Err(error) => return Ok(unreachable(error.to_string())),
            };
            let response = match request.timeout(PROBE_TIMEOUT).send().await {
                Ok(response) => response,
                Err(error) => return Ok(unreachable(transport_message(&error).into())),
            };
            let status = response.status();
            if status.is_success() {
                Ok(BackendHealth {
                    reachable: true,
                    authenticated: credential.as_ref().map(|_| true),
                    version: None,
                    message: None,
                })
            } else if auth_rejected(status) {
                Ok(BackendHealth {
                    reachable: true,
                    authenticated: Some(false),
                    version: None,
                    message: Some(status_message(status, credential.as_ref())),
                })
            } else {
                Ok(unreachable(status_message(status, credential.as_ref())))
            }
        })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        Box::pin(async move {
            let models = match self.fetch_models().await {
                Ok(models) => models,
                Err(_) if !self.model_catalog.is_empty() => self.model_catalog.clone(),
                Err(error) => return Err(error),
            };
            Ok(models
                .into_iter()
                .map(|id| ModelSpec {
                    provider_id: self.id(),
                    display_name: id.clone(),
                    model_id: id,
                    context_window: None,
                    supports_reasoning: None,
                })
                .filter(|m| self.aliases.validate(&m.provider_id.0, &m.model_id).is_ok())
                .collect())
        })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        Box::pin(async move {
            self.validate_model(&req.model_id)?;
            let caps = self.capabilities().sandbox;
            check_profile_enforcement(
                req.permission_profile.as_ref(),
                req.permission_overrides.as_ref(),
                &caps,
            )?;

            let (request, credential) = self.chat_request(&req.session_id.0).await?;
            let provider_id = self.provider_id.0.clone();
            let deadline = TimeoutsConfig::default().resolve_provider_deadline(
                &provider_id,
                None,
                req.timeouts.as_ref(),
            );
            let watchdog = Arc::new(ActivityWatchdog::from_deadline(&deadline));
            let (handle, events, mut cancel) = TurnHandle::channel(128);
            tokio::spawn(async move {
                let round_cancel = cancel.clone();
                let terminal = tokio::select! {
                    biased;
                    _ = cancel.wait_for(|cancelled| *cancelled) => TurnEvent::TurnComplete {
                        stop_reason: Some("cancelled".into()),
                    },
                    _ = events.closed() => return,
                    kind = watchdog.wait_expired() => {
                        let err = watchdog.to_error(kind, TimeoutSource::Provider(provider_id.clone()));
                        let code = if kind == TimeoutKind::Inactivity {
                            "openai_compat_inactivity_timeout"
                        } else {
                            "openai_compat_total_timeout"
                        };
                        TurnEvent::TurnError {
                            code: code.into(),
                            message: err.to_string(),
                            retryable: false,
                        }
                    },
                    result = stream_turn(&provider_id, request, req, credential.as_ref(), &events, &round_cancel, &watchdog) => match result {
                        Ok(stop_reason) => TurnEvent::TurnComplete { stop_reason },
                        Err(error) => error,
                    },
                };
                let _ = events.send(terminal).await;
            });
            Ok(handle)
        })
    }

    fn close_session<'a>(&'a self, _provider_session_id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn transport_message(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "OpenAI-compatible HTTP request timed out"
    } else {
        "OpenAI-compatible HTTP request failed"
    }
}

fn auth_rejected(status: StatusCode) -> bool {
    matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
}

fn status_message(status: StatusCode, credential: Option<&Credential>) -> String {
    if auth_rejected(status) {
        if let Some(credential) = credential {
            format!(
                "auth rejected (check {})",
                redact(&credential.source, Some(credential))
            )
        } else {
            "auth rejected (no API key configured)".into()
        }
    } else {
        format!("Upstream returned HTTP {}", status.as_u16())
    }
}

fn redact(text: &str, credential: Option<&Credential>) -> String {
    match credential {
        Some(credential) => text.replace(&credential.key, "[redacted]"),
        None => text.to_owned(),
    }
}

fn redact_json(value: Value, credential: &Credential) -> Value {
    match value {
        Value::String(text) => Value::String(redact(&text, Some(credential))),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| redact_json(item, credential))
                .collect(),
        ),
        Value::Object(entries) => Value::Object(
            entries
                .into_iter()
                .map(|(key, item)| {
                    (
                        redact(&key, Some(credential)),
                        redact_json(item, credential),
                    )
                })
                .collect(),
        ),
        other => other,
    }
}

fn turn_error(code: &str, message: impl Into<String>, retryable: bool) -> TurnEvent {
    TurnEvent::TurnError {
        code: code.into(),
        message: message.into(),
        retryable,
    }
}

async fn http_error(response: Response, credential: Option<&Credential>) -> TurnEvent {
    let status = response.status();
    let mut message = status_message(status, credential);
    if auth_rejected(status) {
        return turn_error("auth", message, false);
    }
    let (code, retryable) = match status {
        StatusCode::NOT_FOUND => ("model_not_found".into(), false),
        StatusCode::TOO_MANY_REQUESTS => ("rate_limited".into(), true),
        _ if status.as_u16() >= 500 => ("upstream".into(), true),
        _ => (format!("http_{}", status.as_u16()), false),
    };
    if let Ok(body) = tokio::time::timeout(PROBE_TIMEOUT, error_body(response)).await {
        let parsed = serde_json::from_str::<Value>(&body).ok();
        let detail = parsed
            .as_ref()
            .and_then(|value| {
                value["error"]["message"]
                    .as_str()
                    .or_else(|| value["error"].as_str())
                    .or_else(|| value["message"].as_str())
            })
            .unwrap_or(&body);
        let snippet = redact(detail.trim(), credential)
            .chars()
            .take(300)
            .collect::<String>();
        if !snippet.is_empty() {
            message.push_str(": ");
            message.push_str(&snippet);
        }
    }
    turn_error(&code, message, retryable)
}

async fn error_body(response: Response) -> String {
    const MAX_BODY_BYTES: usize = 16 * 1024;
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(Ok(chunk)) = stream.next().await {
        let remaining = MAX_BODY_BYTES - bytes.len();
        bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if bytes.len() == MAX_BODY_BYTES {
            break;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn stream_turn(
    provider_id: &str,
    request: RequestBuilder,
    req: TurnRequest,
    credential: Option<&Credential>,
    events: &mpsc::Sender<TurnEvent>,
    cancel: &watch::Receiver<bool>,
    watchdog: &ActivityWatchdog,
) -> Result<Option<String>, TurnEvent> {
    let policy = ToolLimitsConfig::default().resolve_policy(
        provider_id,
        "driver",
        None,
        req.tool_limits.as_ref(),
    );
    let max_rounds = policy.max_rounds;
    let mut messages = initial_messages(&req, events).await?;
    let mut replay = super::ToolReplay::default();
    for _ in 0..max_rounds {
        if *cancel.borrow() {
            return Ok(Some("cancelled".into()));
        }
        // Only the body changes between rounds. The template has no streaming body.
        let post = request.try_clone().ok_or_else(|| {
            turn_error(
                "request_failed",
                "OpenAI-compatible HTTP request failed",
                false,
            )
        })?;
        let round = stream_round(
            post.json(&request_body(&req, &messages)),
            credential,
            events,
            watchdog,
        )
        .await?;
        if round.stop_reason.as_deref() != Some("tool_calls") || round.calls.is_empty() {
            return Ok(round.stop_reason.map(|reason| redact(&reason, credential)));
        }
        dispatch_tools(
            round,
            &req,
            credential,
            events,
            &mut messages,
            &mut replay,
            watchdog,
        )
        .await;
    }
    let _ = events
        .send(TurnEvent::Warning {
            code: "tool_round_limit".into(),
            message: format!("Reached tool call limit ({max_rounds} rounds)"),
        })
        .await;
    match policy.on_limit {
        ToolLimitBehavior::WarnOnly => Ok(Some("tool_round_limit".into())),
        ToolLimitBehavior::Fail => Err(turn_error(
            "tool_round_limit",
            format!("Stopped after {max_rounds} rounds of tool calls"),
            false,
        )),
        ToolLimitBehavior::FinalSynthesis => {
            if *cancel.borrow() {
                return Ok(Some("cancelled".into()));
            }
            messages.push(json!({
                "role": "user",
                "content": format!(
                    "Tool call limit reached after {max_rounds} rounds. Tools are now disabled — do not invoke any tools. Summarize what you inspected/completed, what remains unfinished, and conclude with an explicit status JSON block {{\"status\":\"tool_limit_reached\"|\"incomplete\"|\"blocked\"|\"completed\",\"summary\":\"...\",\"missing\":[...]}}."
                ),
            }));
            let mut synth_req = req;
            synth_req.tools.clear();
            let post = request.try_clone().ok_or_else(|| {
                turn_error(
                    "request_failed",
                    "OpenAI-compatible HTTP request failed",
                    false,
                )
            })?;
            let _ = stream_round(
                post.json(&request_body(&synth_req, &messages)),
                credential,
                events,
                watchdog,
            )
            .await?;
            Ok(Some("tool_round_limit_synthesized".into()))
        }
    }
}

#[derive(Default)]
struct StreamedCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct Round {
    content: Option<String>,
    calls: BTreeMap<u64, StreamedCall>,
    stop_reason: Option<String>,
}

async fn dispatch_tools(
    round: Round,
    req: &TurnRequest,
    credential: Option<&Credential>,
    events: &mpsc::Sender<TurnEvent>,
    messages: &mut Vec<Value>,
    replay: &mut super::ToolReplay,
    watchdog: &ActivityWatchdog,
) {
    let mut assistant_calls = Vec::with_capacity(round.calls.len());
    let mut pending = Vec::with_capacity(round.calls.len());
    for call in round.calls.into_values() {
        let args = serde_json::from_str(&call.arguments)
            .unwrap_or_else(|_| json!({"_raw_arguments": call.arguments}));
        let args_json = match credential {
            Some(credential) => redact_json(args.clone(), credential),
            None => args.clone(),
        };
        let _ = events
            .send(TurnEvent::ToolCallStart {
                call_id: redact(&call.id, credential),
                name: redact(&call.name, credential),
                args_json,
                is_subagent: call.name == crate::team::TOOL,
            })
            .await;
        assistant_calls.push(json!({
            "id": call.id, "type": "function",
            "function": {"name": call.name, "arguments": call.arguments}
        }));
        pending.push(async move {
            let started = Instant::now();
            let result = match evaluate_builtin_tool_call(&call.name, &args, req) {
                Ok(()) => execute_call(&call.name, &args, req).await,
                Err(reason) => crate::tools::ToolOutput::error(reason),
            };
            watchdog.record_progress();
            (call.id, result, started.elapsed().as_millis() as u64)
        });
    }

    messages.push(json!({
        "role": "assistant",
        "content": round.content.map(|text| redact(&text, credential)),
        "tool_calls": assistant_calls,
    }));
    // join_all polls the batch concurrently and yields results in input order.
    for (id, result, duration_ms) in join_all(pending).await {
        let output = redact(&result.output, credential);
        replay.push(
            messages,
            json!({"role":"tool","tool_call_id":id,"content":output}),
            "content",
            result.is_error,
        );
        let _ = events
            .send(TurnEvent::ToolCallResult {
                call_id: redact(&id, credential),
                output,
                is_error: result.is_error,
                duration_ms: Some(duration_ms),
            })
            .await;
    }
}

async fn stream_round(
    request: RequestBuilder,
    credential: Option<&Credential>,
    events: &mpsc::Sender<TurnEvent>,
    watchdog: &ActivityWatchdog,
) -> Result<Round, TurnEvent> {
    let response = request.send().await.map_err(|error| {
        turn_error(
            "request_failed",
            transport_message(&error),
            error.is_connect() || error.is_timeout(),
        )
    })?;
    if !response.status().is_success() {
        return Err(http_error(response, credential).await);
    }
    watchdog.record_progress();

    let mut stream = response.bytes_stream();
    let mut pending = Vec::new();
    let mut round = Round::default();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|_| turn_error("stream_error", "Could not read the response stream", true))?;
        for line in chunk.split_inclusive(|byte| *byte == b'\n') {
            pending.extend_from_slice(line);
            if line.ends_with(b"\n") {
                if process_line(&pending, credential, &mut round, events, watchdog).await? {
                    return Ok(round);
                }
                pending.clear();
            }
        }
    }
    if !pending.is_empty() {
        process_line(&pending, credential, &mut round, events, watchdog).await?;
    }
    Ok(round)
}

async fn process_line(
    line: &[u8],
    credential: Option<&Credential>,
    round: &mut Round,
    events: &mpsc::Sender<TurnEvent>,
    watchdog: &ActivityWatchdog,
) -> Result<bool, TurnEvent> {
    let Some(data) = line.strip_prefix(b"data:") else {
        return Ok(false);
    };
    let data = std::str::from_utf8(data)
        .map_err(|_| {
            turn_error(
                "stream_error",
                "Invalid UTF-8 in the response stream",
                false,
            )
        })?
        .trim();
    if data == "[DONE]" {
        watchdog.record_progress();
        return Ok(true);
    }
    if data.is_empty() {
        return Ok(false);
    }
    watchdog.record_progress();
    let mut chunk: Value = serde_json::from_str(data)
        .map_err(|_| turn_error("stream_error", "Invalid JSON in the response stream", false))?;
    if !chunk["error"].is_null() {
        return Err(turn_error(
            "stream_error",
            "The provider returned an error in the response stream",
            false,
        ));
    }
    let choice = &chunk["choices"][0];
    let delta = &choice["delta"];
    if let Some(text) = delta["content"].as_str() {
        round.content.get_or_insert_with(String::new).push_str(text);
        let _ = events
            .send(TurnEvent::TextDelta {
                text: redact(text, credential),
            })
            .await;
    }
    if let Some(updates) = delta["tool_calls"].as_array() {
        for update in updates {
            let Some(index) = update["index"].as_u64() else {
                continue;
            };
            let call = round.calls.entry(index).or_default();
            call.id.push_str(update["id"].as_str().unwrap_or_default());
            let function = &update["function"];
            call.name
                .push_str(function["name"].as_str().unwrap_or_default());
            call.arguments
                .push_str(function["arguments"].as_str().unwrap_or_default());
        }
    }
    if let Some(text) = delta["reasoning_content"]
        .as_str()
        .or_else(|| delta["reasoning"].as_str())
    {
        let _ = events
            .send(TurnEvent::ReasoningDelta {
                text: redact(text, credential),
            })
            .await;
    }
    if let Some(reason) = choice["finish_reason"].as_str() {
        round.stop_reason = Some(reason.to_owned());
    }
    if let Some(usage) = chunk.get_mut("usage").filter(|usage| usage.is_object()) {
        let input = usage["prompt_tokens"].as_u64();
        let output = usage["completion_tokens"].as_u64();
        let cache_read = usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .or_else(|| usage["prompt_cache_hit_tokens"].as_u64());
        let reasoning = usage["completion_tokens_details"]["reasoning_tokens"].as_u64();
        let raw_json = usage.take();
        let raw_json = match credential {
            Some(credential) => redact_json(raw_json, credential),
            None => raw_json,
        };
        let _ = events
            .send(TurnEvent::UsageReport {
                input,
                output,
                cache_read,
                cache_write: None,
                reasoning,
                raw_json: Some(raw_json),
            })
            .await;
    }
    Ok(false)
}

async fn initial_messages(
    req: &TurnRequest,
    events: &mpsc::Sender<TurnEvent>,
) -> Result<Vec<Value>, TurnEvent> {
    let mut messages = Vec::new();
    for content in [&req.seed_prefix, &req.context_delta].into_iter().flatten() {
        messages.push(json!({"role": "system", "content": content}));
    }
    for message in &req.history {
        let role = match message.role {
            HistoryRole::User => "user",
            HistoryRole::Assistant => "assistant",
        };
        messages.push(json!({"role": role, "content": message.content}));
    }
    let mut images = Vec::new();
    for attachment in &req.attachments {
        let Some(mime) = attachment
            .media_type
            .as_deref()
            .filter(|mime| mime.starts_with("image/"))
        else {
            let _ = events
                .send(TurnEvent::Warning {
                    code: "attachment_skipped".into(),
                    message: "This provider accepts only image attachments".into(),
                })
                .await;
            continue;
        };
        let path = attachment.path.clone();
        let encoded =
            tokio::task::spawn_blocking(move || std::fs::read(path).map(|bytes| base64(&bytes)))
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| {
                    turn_error(
                        "attachment_read_error",
                        "Could not read an image attachment",
                        false,
                    )
                })?;
        images.push(json!({"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{encoded}")}}));
    }
    let content = if images.is_empty() {
        Value::String(req.user_text.clone())
    } else {
        let mut parts = vec![json!({"type": "text", "text": req.user_text})];
        parts.append(&mut images);
        Value::Array(parts)
    };
    messages.push(json!({"role": "user", "content": content}));
    Ok(messages)
}

fn request_body(req: &TurnRequest, messages: &[Value]) -> Value {
    let mut body = json!({
        "model": req.model_id,
        "messages": messages,
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    if !req.tools.is_empty() {
        body["tools"] = Value::Array(
            req.tools
                .iter()
                .map(|spec| json!({"type": "function", "function": spec}))
                .collect(),
        );
        body["tool_choice"] = json!("auto");
        body["parallel_tool_calls"] = json!(true);
    }
    body
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let first = group[0];
        let second = group.get(1).copied().unwrap_or(0);
        let third = group.get(2).copied().unwrap_or(0);
        encoded.push(ALPHABET[usize::from(first >> 2)] as char);
        encoded.push(ALPHABET[usize::from(((first & 0b11) << 4) | (second >> 4))] as char);
        if group.len() > 1 {
            encoded.push(ALPHABET[usize::from(((second & 0b1111) << 2) | (third >> 6))] as char);
        } else {
            encoded.push('=');
        }
        if group.len() > 2 {
            encoded.push(ALPHABET[usize::from(third & 0b111111)] as char);
        } else {
            encoded.push('=');
        }
    }
    encoded
}

#[cfg(test)]
#[path = "openai_compat_tests.rs"]
mod tests;

#[cfg(test)]
mod policy_and_timeout_tests {
    use super::*;
    use crate::{
        permissions::{PermissionOverride, PermissionProfile},
        timeouts::DeadlineConfig,
        ApprovalPolicy, Mode, SessionId,
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    #[tokio::test]
    async fn inactivity_timeout_preserves_partial_text_and_emits_timeout_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            let mut content_len = 0usize;
            loop {
                line.clear();
                reader.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            let mut body = vec![0u8; content_len];
            reader.read_exact(&mut body).await.unwrap();
            let mut socket = reader.into_inner();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"partial stream\"}}]}\n\n";
            let chunk = format!("{:x}\r\n{payload}\r\n", payload.len());
            socket.write_all(chunk.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
            // Hold socket open past 1s inactivity timeout.
            tokio::time::sleep(Duration::from_secs(3)).await;
        });

        let cfg = ProviderConfig {
            enabled: true,
            transport: "openai_compat".into(),
            base_url: Some(format!("http://{addr}/v1")),
            ..Default::default()
        };
        let adapter = OpenAiCompatAdapter::new("ollama".into(), &cfg);
        let req = TurnRequest {
            session_id: SessionId("s1".into()),
            provider_session_id: None,
            model_id: "m1".into(),
            mode: Mode::Chat,
            approval_policy: ApprovalPolicy::Manual,
            sandbox_policy: None,
            network_access: false,
            structured_output: false,
            workspace_root: None,
            seed_prefix: None,
            context_delta: None,
            history: Vec::new(),
            user_text: "hi".into(),
            attachments: Vec::new(),
            mcp_binding: None,
            team: None,
            approvals: None,
            code_index: None,
            tools: Vec::new(),
            reasoning_effort: None,
            codex_fast_until: None,
            codex_standard_speed: false,
            env: Default::default(),
            timeouts: Some(DeadlineConfig::new(Some(1), Some(30))),
            review_checks: Default::default(),
            tool_limits: None,
            permission_profile: None,
            permission_overrides: None,
            milestone_id: None,
            delegation_id: None,
            delegation_depth: 0,
        };
        let mut handle = adapter.send_turn(req).await.unwrap();
        let mut seen = Vec::new();
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), handle.events.recv())
            .await
            .expect("timed out waiting for openai_compat timeout")
        {
            seen.push(ev);
        }
        assert!(seen
            .iter()
            .any(|e| matches!(e, TurnEvent::TextDelta { text } if text == "partial stream")));
        assert!(matches!(
            seen.last(),
            Some(TurnEvent::TurnError { code, message, retryable: false })
                if code == "openai_compat_inactivity_timeout" && message.contains("ollama")
        ));
        server.abort();
    }

    #[test]
    fn permission_profile_enforces_protected_paths_and_readonly_on_builtin_tools() {
        let ws = std::env::temp_dir().join(format!("cockpit-oai-perm-{}", crate::store::new_id()));
        std::fs::create_dir_all(&ws).unwrap();

        let mut req = TurnRequest {
            session_id: SessionId("s1".into()),
            provider_session_id: None,
            model_id: "m1".into(),
            mode: Mode::Work,
            approval_policy: ApprovalPolicy::Manual,
            sandbox_policy: None,
            network_access: false,
            structured_output: false,
            workspace_root: Some(ws.clone()),
            seed_prefix: None,
            context_delta: None,
            history: Vec::new(),
            user_text: "hi".into(),
            attachments: Vec::new(),
            mcp_binding: None,
            team: None,
            approvals: None,
            code_index: None,
            tools: crate::tools::builtin_specs(),
            reasoning_effort: None,
            codex_fast_until: None,
            codex_standard_speed: false,
            env: Default::default(),
            timeouts: None,
            review_checks: Default::default(),
            tool_limits: None,
            permission_profile: Some(PermissionProfile::read_only()),
            permission_overrides: Some(PermissionOverride {
                extra_protected_paths: vec![".env*".into()],
                ..Default::default()
            }),
            milestone_id: None,
            delegation_id: None,
            delegation_depth: 0,
        };

        assert!(evaluate_builtin_tool_call("Read", &json!({"file_path": "README.md"}), &req).is_ok());
        assert!(evaluate_builtin_tool_call("CodeIndex", &json!({}), &req).is_ok());
        assert!(evaluate_builtin_tool_call("CodeIndex", &json!({"path": ".env.local"}), &req).is_err());
        assert!(evaluate_builtin_tool_call("Read", &json!({"file_path": ".env.local"}), &req).is_err());
        assert!(evaluate_builtin_tool_call("Write", &json!({"file_path": "src/a.rs"}), &req).is_err());

        req.permission_profile = Some(PermissionProfile::workspace_edit_supervised());
        assert!(evaluate_builtin_tool_call("Write", &json!({"file_path": "src/a.rs"}), &req).is_ok());
        assert!(evaluate_builtin_tool_call("Write", &json!({"file_path": ".git/config"}), &req).is_err());
        assert!(evaluate_builtin_tool_call("Read", &json!({"file_path": "../outside.txt"}), &req).is_err());

        let _ = std::fs::remove_dir_all(&ws);
    }
}
