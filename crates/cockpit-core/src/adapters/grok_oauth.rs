use super::{check_profile_enforcement, evaluate_builtin_tool_call, ToolReplay};
use crate::{
    config::ProviderConfig,
    model_policy::RetiredAliases,
    permissions::SandboxCapabilities,
    timeouts::{ActivityWatchdog, DeadlineConfig, TimeoutKind, TimeoutSource, TimeoutsConfig},
    tools::{execute_call, ToolOutput},
    xai_oauth::{self, OAuthError, TokenPair, DEFAULT_XAI_OAUTH_BASE_URL},
    Backend, BackendCapabilities, BackendFuture, BackendHealth, HistoryRole, ModelSpec, ProviderId,
    TurnEvent, TurnHandle, TurnRequest, UsageGranularity,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use futures_util::{future::join_all, StreamExt};
use reqwest::{
    header::{HeaderValue, AUTHORIZATION},
    Client, Method, RequestBuilder, Response, StatusCode,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, watch},
    time::timeout,
};

const MAX_ROUNDS: usize = 16;
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_XAI_API_BASE_URL: &str = "https://api.grok.com/v1";
const FALLBACK_MODELS: [(&str, &str); 4] = [
    ("grok-5-beta", "Grok 5 (Beta)"),
    ("grok-4.7", "Grok 4.7"),
    ("grok-4.6", "Grok 4.6"),
    ("grok-4.5", "Grok 4.5"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthMode {
    OAuth,
    ApiKey,
}

#[derive(Clone)]
pub struct GrokOAuthAdapter {
    provider_id: ProviderId,
    auth_mode: AuthMode,
    api_key_file: Option<PathBuf>,
    api_key_env: Option<String>,
    base_url: String,
    default_effort: Option<String>,
    timeouts: Option<DeadlineConfig>,
    model_catalog: Vec<String>,
    oauth: Option<XaiOAuthHttp>,
    client: Result<Client, OAuthError>,
    allow_insecure_localhost: bool,
    pub(crate) aliases: RetiredAliases,
}

#[derive(Clone)]
struct XaiOAuthHttp {
    client: Client,
    issuer: String,
    token_path: PathBuf,
}

#[derive(Deserialize)]
struct ListedModels {
    data: Vec<ListedModel>,
}

#[derive(Deserialize)]
struct ListedModel {
    id: String,
    name: Option<String>,
    display_name: Option<String>,
}

impl GrokOAuthAdapter {
    pub fn new(provider_id: String, cfg: &ProviderConfig) -> Self {
        let (auth_mode, default_base_url) = if cfg.transport == "grok_api" {
            (AuthMode::ApiKey, DEFAULT_XAI_API_BASE_URL)
        } else {
            (AuthMode::OAuth, DEFAULT_XAI_OAUTH_BASE_URL)
        };
        Self {
            provider_id: ProviderId(provider_id),
            auth_mode,
            api_key_file: cfg
                .api_key_file
                .as_deref()
                .filter(|path| auth_mode == AuthMode::ApiKey && !path.trim().is_empty())
                .map(PathBuf::from),
            api_key_env: cfg
                .api_key_env
                .clone()
                .filter(|_| auth_mode == AuthMode::ApiKey),
            base_url: cfg
                .base_url
                .as_deref()
                .unwrap_or(default_base_url)
                .trim_end_matches('/')
                .into(),
            default_effort: cfg.default_effort.clone(),
            timeouts: cfg.timeouts,
            model_catalog: cfg.model_catalog.clone(),
            oauth: (auth_mode == AuthMode::OAuth).then(|| XaiOAuthHttp {
                client: xai_oauth::http_client(),
                issuer: xai_oauth::issuer_from_env(),
                token_path: xai_oauth::token_path_for(cfg),
            }),
            client: Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| {
                    OAuthError::InvalidConfig("Could not initialize the Grok HTTP client".into())
                }),
            // A configured loopback xAI API proxy can receive a metered API key.
            // Subscription credentials still require HTTPS to an approved host.
            allow_insecure_localhost: auth_mode == AuthMode::ApiKey,
            aliases: RetiredAliases::default(),
        }
    }

    #[cfg(test)]
    pub fn with_config(
        provider_id: String,
        cfg: &ProviderConfig,
        base_url: &str,
        issuer: String,
        token_path: PathBuf,
        allow_insecure_localhost: bool,
    ) -> Self {
        let mut adapter = Self::new(provider_id, cfg);
        adapter.base_url = base_url.trim_end_matches('/').into();
        if let Some(oauth) = &mut adapter.oauth {
            oauth.issuer = issuer;
            oauth.token_path = token_path;
        }
        adapter.allow_insecure_localhost = allow_insecure_localhost;
        adapter
    }

    async fn fresh_token(&self) -> Result<TokenPair, OAuthError> {
        let oauth = self.oauth.as_ref().ok_or(OAuthError::NotAuthenticated)?;
        xai_oauth::ensure_fresh_token(&oauth.client, &oauth.issuer, &oauth.token_path, false).await
    }

    async fn refresh_rejected_token(&self, rejected: &str) -> Result<TokenPair, OAuthError> {
        let oauth = self.oauth.as_ref().ok_or(OAuthError::NotAuthenticated)?;
        xai_oauth::force_refresh_token(&oauth.client, &oauth.issuer, &oauth.token_path, rejected)
            .await
    }

    async fn read_api_key(&self) -> Result<Option<String>, String> {
        if let Some(path) = &self.api_key_file {
            let file = path.clone();
            let key = tokio::task::spawn_blocking(move || std::fs::read_to_string(file))
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| format!("Could not read API key file {}", path.display()))?;
            if !key.trim().is_empty() {
                return Ok(Some(key.trim().into()));
            }
        }
        Ok(self
            .api_key_env
            .as_deref()
            .and_then(|name| std::env::var(name).ok())
            .map(|key| key.trim().to_owned())
            .filter(|key| !key.is_empty()))
    }

    fn request(
        &self,
        method: Method,
        endpoint: &str,
        credential: &str,
    ) -> Result<RequestBuilder, OAuthError> {
        let client = self.client.as_ref().map_err(Clone::clone)?;
        let request = client.request(method, format!("{}/{endpoint}", self.base_url));
        match self.auth_mode {
            AuthMode::OAuth => {
                #[cfg(test)]
                if self.allow_insecure_localhost {
                    return Ok(request.headers(xai_oauth::oauth_headers_for_test(
                        &self.base_url,
                        credential,
                    )?));
                }
                Ok(request.headers(xai_oauth::oauth_headers(&self.base_url, credential)?))
            }
            AuthMode::ApiKey => {
                xai_oauth::validate_base_url(&self.base_url, self.allow_insecure_localhost)?;
                let mut bearer = HeaderValue::from_str(&format!("Bearer {credential}"))
                    .map_err(|_| OAuthError::InvalidConfig("Invalid xAI API key format".into()))?;
                bearer.set_sensitive(true);
                Ok(request.header(AUTHORIZATION, bearer))
            }
        }
    }

    async fn request_for(
        &self,
        method: Method,
        endpoint: &str,
        request_tokens: &mut Vec<String>,
    ) -> Result<(RequestBuilder, Option<String>), TurnEvent> {
        xai_oauth::validate_base_url(&self.base_url, self.allow_insecure_localhost)
            .map_err(|error| turn_error("invalid_config", error.to_string(), false))?;
        let (credential, oauth_access_token) = match self.auth_mode {
            AuthMode::OAuth => {
                let tokens = self.fresh_token().await.map_err(turn_refresh_error)?;
                remember_token(request_tokens, tokens.refresh_token);
                (tokens.access_token.clone(), Some(tokens.access_token))
            }
            AuthMode::ApiKey => {
                let key = self
                    .read_api_key()
                    .await
                    .map_err(|message| turn_error("grok_api_key_error", message, false))?
                    .ok_or_else(|| {
                        turn_error(
                            "grok_api_key_missing",
                            "No xAI API key configured. Paste an API key on the Grok API card or set XAI_API_KEY.",
                            false,
                        )
                    })?;
                (key, None)
            }
        };
        let request = self
            .request(method, endpoint, &credential)
            .map_err(|error| turn_error("invalid_config", error.to_string(), false))?;
        remember_token(request_tokens, credential);
        Ok((request, oauth_access_token))
    }

    async fn fetch_models(&self) -> Option<Vec<String>> {
        let mut request_tokens = Vec::new();
        let (request, _) = self
            .request_for(Method::GET, "models", &mut request_tokens)
            .await
            .ok()?;
        let response = request.timeout(Duration::from_secs(8)).send().await.ok()?;
        if !response.status().is_success()
            || (self.auth_mode == AuthMode::OAuth && response.status() != StatusCode::OK)
        {
            return None;
        }
        let models = response.json::<ListedModels>().await.ok()?;
        Some(
            models
                .data
                .into_iter()
                .filter(|model| {
                    (self.auth_mode == AuthMode::ApiKey || model.id.starts_with("grok-"))
                        && !["imagine", "voice", "tts", "stt"]
                            .iter()
                            .any(|part| model.id.contains(part))
                        && !request_tokens.iter().any(|token| model.id.contains(token))
                })
                .inspect(|model| {
                    for label in [model.name.as_deref(), model.display_name.as_deref()]
                        .into_iter()
                        .flatten()
                    {
                        self.aliases.observe(&model.id, label);
                    }
                })
                .map(|model| model.id)
                .collect(),
        )
    }

    async fn stream_turn(
        &self,
        req: TurnRequest,
        events: &mpsc::Sender<TurnEvent>,
        cancel: &watch::Receiver<bool>,
        watchdog: &ActivityWatchdog,
    ) -> Result<Option<String>, TurnEvent> {
        let mut request_tokens = Vec::new();
        let mut first_request = Some(
            self.request_for(Method::POST, "responses", &mut request_tokens)
                .await?,
        );
        let mut input = initial_input(&req, events).await?;
        let (model, effort) = split_model_and_effort(&req.model_id);
        let effort = req
            .reasoning_effort
            .as_deref()
            .or(self.default_effort.as_deref())
            .or(effort)
            .map(|level| map_grok_effort(model, level));

        let mut replay = ToolReplay::default();
        for _ in 0..MAX_ROUNDS {
            if *cancel.borrow() {
                return Ok(Some("cancelled".into()));
            }
            let body = request_body(&req, model, effort, &input);
            let (builder, oauth_access_token) = match first_request.take() {
                Some(request) => request,
                None => {
                    self.request_for(Method::POST, "responses", &mut request_tokens)
                        .await?
                }
            };
            let mut response = send_round(builder, &body).await?;
            if let Some(rejected) =
                oauth_access_token.filter(|_| response.status() == StatusCode::UNAUTHORIZED)
            {
                // Drop the response before refreshing. A second 401 is terminal.
                drop(response);
                let token = self
                    .refresh_rejected_token(&rejected)
                    .await
                    .map_err(|_| auth_required())?;
                let retry = self
                    .request(Method::POST, "responses", &token.access_token)
                    .map_err(|error| turn_error("invalid_config", error.to_string(), false))?;
                remember_token(&mut request_tokens, token.access_token);
                remember_token(&mut request_tokens, token.refresh_token);
                response = send_round(retry, &body).await?;
            }

            if !response.status().is_success() {
                let error_model = match self.auth_mode {
                    AuthMode::OAuth => model,
                    AuthMode::ApiKey => &req.model_id,
                };
                return Err(
                    http_error(response, error_model, self.auth_mode, &request_tokens).await,
                );
            }
            let round = stream_round(response, &request_tokens, events, watchdog).await?;
            let calls = append_tool_items(round.output, &mut input);
            if calls.is_empty() {
                return Ok(Some(redact(&round.stop_reason, &request_tokens)));
            }
            dispatch_tools(
                calls,
                &req,
                &request_tokens,
                events,
                &mut input,
                &mut replay,
                watchdog,
            )
            .await;
        }
        let _ = events
            .send(TurnEvent::Warning {
                code: "tool_round_limit".into(),
                message: format!("Stopped after {MAX_ROUNDS} rounds of tool calls"),
            })
            .await;
        Ok(Some("tool_round_limit".into()))
    }

    async fn api_key_health(&self) -> BackendHealth {
        let mut health = BackendHealth {
            reachable: true,
            authenticated: Some(false),
            version: Some("grok_api".into()),
            message: None,
        };
        let key = match self.read_api_key().await {
            Ok(Some(key)) => key,
            Ok(None) => {
                health.message = Some(
                    "No API key set. Paste an xAI API key on this card or set XAI_API_KEY.".into(),
                );
                return health;
            }
            Err(message) => {
                health.message = Some(message);
                return health;
            }
        };
        let response = match self.request(Method::GET, "models", &key) {
            Ok(request) => request
                .timeout(Duration::from_secs(5))
                .send()
                .await
                .map_err(|error| xai_oauth::redact_tokens(&error.to_string(), &[&key])),
            Err(error) => Err(xai_oauth::redact_tokens(&error.to_string(), &[&key])),
        };
        health.message = Some(match response {
            Ok(response) if response.status().is_success() => {
                health.authenticated = Some(true);
                "Connected to xAI API".into()
            }
            Ok(response) if response.status() == StatusCode::UNAUTHORIZED => {
                "API key rejected by xAI (HTTP 401). Replace the key on this card.".into()
            }
            response => {
                health.reachable = false;
                health.authenticated = None;
                match response {
                    Ok(response) => format!("xAI API returned HTTP {}", response.status().as_u16()),
                    Err(message) => message,
                }
            }
        });
        health
    }
}

async fn send_round(request: RequestBuilder, body: &Value) -> Result<Response, TurnEvent> {
    request.json(body).send().await.map_err(|error| {
        turn_error(
            "request_failed",
            "Grok HTTP request failed",
            error.is_connect() || error.is_timeout(),
        )
    })
}

impl Backend for GrokOAuthAdapter {
    fn id(&self) -> ProviderId {
        self.provider_id.clone()
    }

    fn validate_model(&self, id: &str) -> Result<(), String> {
        self.aliases.validate(&self.provider_id.0, id)?;
        self.aliases
            .validate(&self.provider_id.0, split_model_and_effort(id).0)
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            supports_resume: false,
            supports_streaming: true,
            supports_native_tools: true,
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
            if self.auth_mode == AuthMode::ApiKey {
                return Ok(self.api_key_health().await);
            }
            let (reachable, authenticated, message) = match self.fresh_token().await {
                Ok(_) => (
                    true,
                    true,
                    "Signed in with xAI OAuth (subscription pool)".into(),
                ),
                Err(OAuthError::NotAuthenticated) => (
                    true,
                    false,
                    "Not signed in. Click Sign in with Grok to connect your subscription.".into(),
                ),
                Err(error @ OAuthError::ReauthRequired(_)) => (true, false, error.to_string()),
                Err(error) => (false, false, error.to_string()),
            };
            Ok(BackendHealth {
                reachable,
                authenticated: Some(authenticated),
                version: Some("grok_oauth".into()),
                message: Some(message),
            })
        })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        Box::pin(async move {
            let live = self.fetch_models().await.unwrap_or_default();
            let mut seen = HashSet::new();
            Ok(self
                .model_catalog
                .iter()
                .map(String::as_str)
                .chain(live.iter().map(String::as_str))
                .chain(FALLBACK_MODELS.map(|(id, _)| id))
                .filter(|id| seen.insert(*id) && self.validate_model(id).is_ok())
                .map(|id| ModelSpec {
                    provider_id: self.id(),
                    model_id: id.into(),
                    display_name: FALLBACK_MODELS
                        .iter()
                        .find(|(model, _)| *model == id)
                        .map_or(id, |(_, name)| name)
                        .into(),
                    context_window: context_window(id),
                    supports_reasoning: Some(true),
                })
                .collect())
        })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        Box::pin(async move {
            self.validate_model(&req.model_id)?;
            check_profile_enforcement(
                req.permission_profile.as_ref(),
                req.permission_overrides.as_ref(),
                &self.capabilities().sandbox,
            )?;
            let provider_id = self.provider_id.0.clone();
            let deadline = TimeoutsConfig::default().resolve_provider_deadline(
                &provider_id,
                self.timeouts.as_ref(),
                req.timeouts.as_ref(),
            );
            let watchdog = ActivityWatchdog::from_deadline(&deadline);
            let adapter = self.clone();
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
                        let code = if kind == TimeoutKind::Inactivity {
                            "grok_inactivity_timeout"
                        } else {
                            "grok_total_timeout"
                        };
                        let error = watchdog.to_error(kind, TimeoutSource::Provider(provider_id));
                        turn_error(code, error.to_string(), false)
                    },
                    result = adapter.stream_turn(req, &events, &round_cancel, &watchdog) => match result {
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

fn split_model_and_effort(model_id: &str) -> (&str, Option<&str>) {
    for effort in ["low", "medium", "high", "xhigh", "max"] {
        if let Some(base) = model_id
            .strip_suffix(effort)
            .and_then(|prefix| prefix.strip_suffix('-'))
            .filter(|base| !base.is_empty())
        {
            return (base, Some(effort));
        }
    }
    (model_id, None)
}

fn map_grok_effort<'a>(model_id: &str, effort: &'a str) -> &'a str {
    match effort {
        "xhigh" | "max" if model_id.starts_with("grok-5") => "max",
        "xhigh" | "max" => "xhigh",
        level => level,
    }
}

fn context_window(model_id: &str) -> Option<u64> {
    match model_id {
        id if id.starts_with("grok-5") => Some(256_000),
        "grok-4.7" | "grok-4.6" | "grok-4.5" => Some(500_000),
        "grok-4.3" => Some(1_000_000),
        _ => None,
    }
}

async fn initial_input(
    req: &TurnRequest,
    events: &mpsc::Sender<TurnEvent>,
) -> Result<Vec<Value>, TurnEvent> {
    let mut input = Vec::new();
    for content in [&req.seed_prefix, &req.context_delta]
        .into_iter()
        .flatten()
        .filter(|content| !content.is_empty())
    {
        input.push(json!({"role": "system", "content": content}));
    }
    for message in &req.history {
        let role = match message.role {
            HistoryRole::User => "user",
            HistoryRole::Assistant => "assistant",
        };
        input.push(json!({"role": role, "content": message.content}));
    }
    let mut parts = Vec::new();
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
        let encoded = tokio::task::spawn_blocking(move || {
            std::fs::read(path).map(|bytes| STANDARD.encode(bytes))
        })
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
        parts.push(
            json!({"type": "input_image", "image_url": format!("data:{mime};base64,{encoded}")}),
        );
    }
    let content = if parts.is_empty() {
        Value::String(req.user_text.clone())
    } else {
        let text = if req.user_text.is_empty() {
            " "
        } else {
            &req.user_text
        };
        parts.push(json!({"type": "input_text", "text": text}));
        Value::Array(parts)
    };
    input.push(json!({"role": "user", "content": content}));
    Ok(input)
}

fn request_body(req: &TurnRequest, model: &str, effort: Option<&str>, input: &[Value]) -> Value {
    let mut body = json!({
        "model": model,
        "input": input,
        "include": ["reasoning.encrypted_content"],
        "stream": true,
    });
    if let Some(effort) = effort {
        body["reasoning"] = json!({"effort": effort});
    }
    if !req.tools.is_empty() {
        body["tools"] = Value::Array(
            req.tools
                .iter()
                .map(|spec| {
                    json!({
                        "type": "function",
                        "name": spec.name,
                        "description": spec.description,
                        "parameters": spec.parameters,
                    })
                })
                .collect(),
        );
        body["tool_choice"] = json!("auto");
        body["parallel_tool_calls"] = json!(true);
    }
    body
}

struct Round {
    pending_text: String,
    pending_reasoning: String,
    output: Vec<Value>,
    stop_reason: String,
}

impl Default for Round {
    fn default() -> Self {
        Self {
            pending_text: String::new(),
            pending_reasoning: String::new(),
            output: Vec::new(),
            stop_reason: "end_turn".into(),
        }
    }
}

struct FunctionCall {
    call_id: String,
    name: String,
    arguments: String,
}

fn append_tool_items(output: Vec<Value>, input: &mut Vec<Value>) -> Vec<FunctionCall> {
    let mut replay = Vec::new();
    let mut calls = Vec::new();
    let mut seen = HashSet::new();
    for mut item in output {
        match item["type"].as_str() {
            Some("reasoning") => replay.push(item),
            Some("function_call") => {
                let Some(call_id) = item["call_id"].as_str() else {
                    continue;
                };
                if !seen.insert(call_id.to_owned()) {
                    continue;
                }
                calls.push(FunctionCall {
                    call_id: call_id.into(),
                    name: item["name"].as_str().unwrap_or_default().into(),
                    arguments: item["arguments"].as_str().unwrap_or_default().into(),
                });
                if let Some(fields) = item.as_object_mut() {
                    fields.remove("id");
                }
                replay.push(item);
            }
            _ => {}
        }
    }
    if !calls.is_empty() {
        input.extend(replay);
    }
    calls
}

async fn dispatch_tools(
    calls: Vec<FunctionCall>,
    req: &TurnRequest,
    tokens: &[String],
    events: &mpsc::Sender<TurnEvent>,
    input: &mut Vec<Value>,
    replay: &mut ToolReplay,
    watchdog: &ActivityWatchdog,
) {
    let mut pending = Vec::with_capacity(calls.len());
    for call in calls {
        let args = serde_json::from_str(&call.arguments)
            .unwrap_or_else(|_| json!({"_raw_arguments": call.arguments}));
        let _ = events
            .send(TurnEvent::ToolCallStart {
                call_id: redact(&call.call_id, tokens),
                name: redact(&call.name, tokens),
                args_json: redact_json(args.clone(), tokens),
                is_subagent: call.name == crate::team::TOOL,
            })
            .await;
        pending.push(async move {
            let started = Instant::now();
            let result = match evaluate_builtin_tool_call(&call.name, &args, req) {
                Ok(()) => execute_call(&call.name, &args, req).await,
                Err(reason) => ToolOutput::error(reason),
            };
            watchdog.record_progress();
            (call.call_id, result, started.elapsed().as_millis() as u64)
        });
    }
    for (id, result, duration_ms) in join_all(pending).await {
        let output = redact(&result.output, tokens);
        replay.push(
            input,
            json!({"type": "function_call_output", "call_id": id, "output": output}),
            "output",
            result.is_error,
        );
        let _ = events
            .send(TurnEvent::ToolCallResult {
                call_id: redact(&id, tokens),
                output,
                is_error: result.is_error,
                duration_ms: Some(duration_ms),
            })
            .await;
    }
}

async fn stream_round(
    response: Response,
    tokens: &[String],
    events: &mpsc::Sender<TurnEvent>,
    watchdog: &ActivityWatchdog,
) -> Result<Round, TurnEvent> {
    watchdog.record_progress();
    let mut stream = response.bytes_stream();
    let mut pending = Vec::new();
    let mut round = Round::default();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| {
            turn_error(
                "stream_error",
                "Could not read the Grok response stream",
                true,
            )
        })?;
        for line in chunk.split_inclusive(|byte| *byte == b'\n') {
            pending.extend_from_slice(line);
            if line.ends_with(b"\n") {
                if process_line(&pending, tokens, &mut round, events, watchdog).await? {
                    round.flush_deltas(events).await;
                    return Ok(round);
                }
                pending.clear();
            }
        }
    }
    if !pending.is_empty() {
        process_line(&pending, tokens, &mut round, events, watchdog).await?;
    }
    round.flush_deltas(events).await;
    Ok(round)
}

impl Round {
    async fn flush_deltas(&mut self, events: &mpsc::Sender<TurnEvent>) {
        if !self.pending_text.is_empty() {
            let text = std::mem::take(&mut self.pending_text);
            let _ = events.send(TurnEvent::TextDelta { text }).await;
        }
        if !self.pending_reasoning.is_empty() {
            let text = std::mem::take(&mut self.pending_reasoning);
            let _ = events.send(TurnEvent::ReasoningDelta { text }).await;
        }
    }
}

fn redact_delta(text: &str, pending: &mut String, tokens: &[String]) -> String {
    pending.push_str(text);
    let mut output = redact(pending, tokens);
    // A credential can span consecutive deltas. Hold only a trailing partial match.
    let max_prefix = tokens.iter().map(String::len).max().unwrap_or_default();
    let keep_at = output
        .char_indices()
        .rev()
        .take_while(|(index, _)| output.len() - index < max_prefix)
        .filter(|(index, _)| {
            tokens
                .iter()
                .any(|token| token.starts_with(&output[*index..]))
        })
        .map(|(index, _)| index)
        .last()
        .unwrap_or(output.len());
    *pending = output.split_off(keep_at);
    output
}

async fn process_line(
    line: &[u8],
    tokens: &[String],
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
                "Invalid UTF-8 in the Grok response stream",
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
    let mut payload: Value = serde_json::from_str(data).map_err(|_| {
        turn_error(
            "stream_error",
            "Invalid JSON in the Grok response stream",
            false,
        )
    })?;
    match payload["type"].as_str() {
        Some("response.output_text.delta") => {
            if let Some(text) = payload["delta"].as_str() {
                let text = redact_delta(text, &mut round.pending_text, tokens);
                if !text.is_empty() {
                    let _ = events.send(TurnEvent::TextDelta { text }).await;
                }
            }
        }
        Some("response.reasoning_text.delta" | "response.reasoning_summary_text.delta") => {
            if let Some(text) = payload["delta"].as_str() {
                let text = redact_delta(text, &mut round.pending_reasoning, tokens);
                if !text.is_empty() {
                    let _ = events.send(TurnEvent::ReasoningDelta { text }).await;
                }
            }
        }
        Some("response.output_item.done") => {
            if matches!(
                payload["item"]["type"].as_str(),
                Some("reasoning" | "function_call")
            ) {
                round.output.push(payload["item"].take());
            }
        }
        Some(kind @ ("response.completed" | "response.incomplete")) => {
            let default_status = if kind == "response.incomplete" {
                "incomplete"
            } else {
                "completed"
            };
            let response = payload
                .get_mut("response")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| {
                    turn_error("stream_error", "Grok returned no completion payload", true)
                })?;
            let status = response
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or(default_status);
            round.stop_reason = match status {
                "completed" => "end_turn",
                "incomplete"
                    if response
                        .get("incomplete_details")
                        .and_then(|details| details["reason"].as_str())
                        == Some("max_output_tokens") =>
                {
                    "max_tokens"
                }
                other => other,
            }
            .to_owned();
            // The final output is authoritative. Items from output_item.done are only a fallback.
            round.output = match response.remove("output") {
                Some(Value::Array(output)) => output,
                _ => Vec::new(),
            };
            if let Some(usage) = response.remove("usage").filter(Value::is_object) {
                let _ = events
                    .send(TurnEvent::UsageReport {
                        input: token_count(&usage["input_tokens"]),
                        output: token_count(&usage["output_tokens"]),
                        cache_read: token_count(&usage["input_tokens_details"]["cached_tokens"]),
                        cache_write: None,
                        reasoning: token_count(&usage["output_tokens_details"]["reasoning_tokens"]),
                        raw_json: Some(redact_json(usage, tokens)),
                    })
                    .await;
            }
            return Ok(true);
        }
        Some("response.failed") => {
            let message = payload["response"]["error"]["message"]
                .as_str()
                .unwrap_or("Grok returned an error during inference");
            return Err(turn_error(
                "grok_upstream_error",
                redact_upstream(message, tokens),
                true,
            ));
        }
        _ => {}
    }
    Ok(false)
}

fn token_count(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn turn_error(code: &str, message: impl Into<String>, retryable: bool) -> TurnEvent {
    TurnEvent::TurnError {
        code: code.into(),
        message: message.into(),
        retryable,
    }
}

fn auth_required() -> TurnEvent {
    turn_error(
        "grok_auth_required",
        "Grok OAuth authentication failed — sign in again from Providers.",
        false,
    )
}

fn turn_refresh_error(error: OAuthError) -> TurnEvent {
    match error {
        OAuthError::NotAuthenticated | OAuthError::ReauthRequired(_) => turn_error(
            "grok_auth_required",
            "Not signed in to Grok OAuth. Click Sign in with Grok under Providers.",
            false,
        ),
        error => turn_error("grok_oauth_refresh", error.to_string(), true),
    }
}

fn remember_token(tokens: &mut Vec<String>, token: String) {
    if !token.is_empty() && !tokens.contains(&token) {
        tokens.push(token);
    }
}

fn redact(text: &str, tokens: &[String]) -> String {
    tokens.iter().rev().fold(text.to_owned(), |text, secret| {
        text.replace(secret, "[redacted]")
    })
}

fn redact_upstream(text: &str, tokens: &[String]) -> String {
    let known = tokens.iter().rev().map(String::as_str).collect::<Vec<_>>();
    xai_oauth::redact_tokens(text, &known)
}

fn redact_json(value: Value, tokens: &[String]) -> Value {
    match value {
        Value::String(text) => Value::String(redact(&text, tokens)),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| redact_json(item, tokens))
                .collect(),
        ),
        Value::Object(entries) => Value::Object(
            entries
                .into_iter()
                .map(|(key, item)| (redact(&key, tokens), redact_json(item, tokens)))
                .collect(),
        ),
        other => other,
    }
}

async fn http_error(
    response: Response,
    model: &str,
    auth_mode: AuthMode,
    tokens: &[String],
) -> TurnEvent {
    let status = response.status();
    if auth_mode == AuthMode::OAuth && status == StatusCode::UNAUTHORIZED {
        return auth_required();
    }
    let body = timeout(ERROR_BODY_TIMEOUT, error_body(response))
        .await
        .unwrap_or_default();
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
    let snippet: String = redact_upstream(detail.trim(), tokens)
        .chars()
        .take(300)
        .collect();
    let detail = if snippet.is_empty() {
        "No upstream detail"
    } else {
        &snippet
    };
    match (auth_mode, status) {
        (AuthMode::ApiKey, StatusCode::UNAUTHORIZED) => turn_error(
            "grok_api_key_invalid",
            format!("xAI rejected the API key (HTTP 401). Replace the API key on the Grok API card. Detail: {detail}"),
            false,
        ),
        (AuthMode::ApiKey, StatusCode::FORBIDDEN) => turn_error(
            "grok_api_permission",
            format!("xAI denied access for this API key or model (HTTP 403). Some models (like grok-5-beta) are restricted to API beta teams; grok-4.7 works on standard API keys. Detail: {detail}"),
            false,
        ),
        (AuthMode::ApiKey, StatusCode::TOO_MANY_REQUESTS) => turn_error(
            "rate_limited",
            format!("xAI API rate limit or billing limit reached (HTTP 429). Check API rate limits and credit balance in console.x.ai. Detail: {detail}"),
            true,
        ),
        (AuthMode::ApiKey, StatusCode::NOT_FOUND) => turn_error(
            "model_not_found",
            format!(
                "Grok model \"{}\" was not found (HTTP 404). grok-5-beta requires team API beta access. Detail: {detail}",
                redact(model, tokens)
            ),
            false,
        ),
        (AuthMode::OAuth, StatusCode::FORBIDDEN) => turn_error(
            "grok_tier_restricted",
            format!("xAI rejected OAuth subscription access (HTTP 403). xAI gates OAuth inference by plan entitlement on the backend. Use an API key or enable in-app Grok Build. Detail: {detail}"),
            false,
        ),
        (AuthMode::OAuth, StatusCode::TOO_MANY_REQUESTS) => turn_error(
            "rate_limited",
            format!("Grok hit a subscription weekly pool rate limit. See grok.com/dashboard. Detail: {detail}"),
            true,
        ),
        (AuthMode::OAuth, StatusCode::NOT_FOUND) => turn_error(
            "model_not_found",
            format!("Grok model \"{}\" was not found (HTTP 404). Detail: {detail}", redact(model, tokens)),
            false,
        ),
        _ => {
            let status_number = status.as_u16();
            let code = if status.is_server_error() {
                "upstream".into()
            } else {
                format!("http_{status_number}")
            };
            turn_error(
                &code,
                format!("Grok upstream returned HTTP {status_number}. Detail: {detail}"),
                status.is_server_error(),
            )
        }
    }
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

#[cfg(test)]
#[path = "grok_oauth_tests.rs"]
mod tests;
