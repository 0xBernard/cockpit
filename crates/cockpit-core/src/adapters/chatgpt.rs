//! Direct, user-authorized ChatGPT plan requests. Fixed origin, no billing fallback.
pub mod auth;
use crate::{
    adapters::{check_profile_enforcement, evaluate_builtin_tool_call},
    config::{ToolLimitBehavior, ToolLimitsConfig},
    permissions::SandboxCapabilities,
    timeouts::{ActivityWatchdog, TimeoutKind, TimeoutSource, TimeoutsConfig},
    Backend, BackendCapabilities, BackendFuture, BackendHealth, BackendResult, HistoryRole,
    ModelSpec, ProviderId, TurnEvent, TurnHandle, TurnRequest, UsageGranularity,
};
use futures_util::{future::join_all, StreamExt};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc::Sender, watch};

#[derive(Default)]
pub struct ChatGpt {
    pub(super) aliases: crate::model_policy::RetiredAliases,
}
const ROOT: &str = "https://api.openai.com/v1";

async fn request(method: reqwest::Method, path: &str) -> BackendResult<reqwest::RequestBuilder> {
    let token = auth::access().await?;
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(12))
        .build()?
        .request(method, format!("{ROOT}/{path}"))
        .bearer_auth(token))
}
fn check(response: reqwest::Response) -> BackendResult<reqwest::Response> {
    match response.status().as_u16() {
        200 => Ok(response),
        401 | 403 => Err(
            "ChatGPT authorization unavailable. Check plan access or reconnect from Providers."
                .into(),
        ),
        429 => {
            Err("ChatGPT request limited. Select Manage usage to check plan and app limits.".into())
        }
        status => Err(format!("ChatGPT request failed (HTTP {status}).").into()),
    }
}

impl Backend for ChatGpt {
    fn id(&self) -> ProviderId {
        ProviderId("chatgpt".into())
    }
    fn validate_model(&self, id: &str) -> Result<(), String> {
        self.aliases.validate(&self.id().0, id)
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            supports_resume: false,
            supports_streaming: true,
            supports_native_tools: true,
            supports_mcp_injection: false,
            supports_attachments: false,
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
                    "Only Cockpit's local workspace tools (CodeIndex/Read/Write/Edit/Grep/Glob/consult_role) are exposed. No shell, git CLI, or web-fetch tools exist. Model API traffic still goes to api.openai.com.".into(),
                ],
            },
        }
    }
    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async {
            let plan = auth::plan_enabled()?;
            Ok(BackendHealth {
                reachable: true,
                authenticated: Some(plan.is_some()),
                version: None,
                message: Some(
                    match plan {
                        Some(true) => "ChatGPT plan · local credentials saved",
                        Some(false) => "Signed in · grant plan access to load models",
                        None => "Connect your ChatGPT plan",
                    }
                    .into(),
                ),
            })
        })
    }
    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        Box::pin(async move {
            if auth::plan_enabled()? != Some(true) {
                return Ok(vec![]);
            }
            let body: Value = check(
                request(reqwest::Method::GET, "models")
                    .await?
                    .timeout(Duration::from_secs(12))
                    .send()
                    .await?,
            )?
            .json()
            .await?;
            let models = body["models"]
                .as_array()
                .ok_or("Missing ChatGPT model catalog")?
                .iter()
                .filter(|m| m["visibility"] == "list")
                .filter_map(|m| {
                    let slug = m["slug"].as_str()?;
                    Some(ModelSpec {
                        provider_id: self.id(),
                        model_id: slug.into(),
                        display_name: m["display_name"].as_str().unwrap_or(slug).into(),
                        context_window: m["context_window"].as_u64(),
                        supports_reasoning: None,
                    })
                })
                .collect();
            Ok(self.aliases.filter(models))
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

            let deadline = TimeoutsConfig::default().resolve_provider_deadline(
                "chatgpt",
                None,
                req.timeouts.as_ref(),
            );
            let watchdog = Arc::new(ActivityWatchdog::from_deadline(&deadline));
            let (handle, tx, mut cancel) = TurnHandle::channel(128);
            tokio::spawn(async move {
                let terminal = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel) => TurnEvent::TurnComplete {
                        stop_reason: Some("cancelled".into())
                    },
                    kind = watchdog.wait_expired() => {
                        let err = watchdog.to_error(kind, TimeoutSource::Provider("chatgpt".into()));
                        let code = if kind == TimeoutKind::Inactivity {
                            "chatgpt_inactivity_timeout"
                        } else {
                            "chatgpt_total_timeout"
                        };
                        TurnEvent::TurnError {
                            code: code.into(),
                            message: err.to_string(),
                            retryable: false,
                        }
                    },
                    result = run(req, &tx, &watchdog) => match result {
                        Ok(stop_reason) => TurnEvent::TurnComplete { stop_reason },
                        Err(err_event) => err_event,
                    }
                };
                let _ = tx.send(terminal).await;
            });
            Ok(handle)
        })
    }
    fn close_session<'a>(&'a self, _: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn body(req: &TurnRequest, input: &[Value]) -> Value {
    let mut body = json!({"model":req.model_id,"stream":true,"store":false,"input":input});
    if let Some(effort) = req
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body["reasoning"] = json!({"effort": effort});
    }
    let instructions = [req.seed_prefix.as_deref(), req.context_delta.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    if !instructions.is_empty() {
        body["instructions"] = json!(instructions)
    }
    if !req.tools.is_empty() {
        let tools: Vec<_> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function", "name": t.name, "description": t.description,
                    "parameters": t.parameters, "strict": false
                })
            })
            .collect();
        body["tools"] = json!([{
            "type": "namespace", "name": "cockpit",
            "description": "Local Cockpit tools", "tools": tools
        }]);
        body["include"] = json!(["reasoning.encrypted_content"]);
    }
    body
}

async fn event(e: Value, tx: &Sender<TurnEvent>) -> BackendResult<Option<Vec<Value>>> {
    match e["type"].as_str().unwrap_or("") {
        "response.output_text.delta" | "response.refusal.delta" => {
            if let Some(text) = e["delta"].as_str() {
                let _ = tx
                    .send(TurnEvent::TextDelta {
                        text: text.to_string(),
                    })
                    .await;
            }
        }
        "response.failed" | "response.incomplete" | "error" => {
            if e["response"]["error"]["code"]
                .as_str()
                .or_else(|| e["error"]["code"].as_str())
                .or_else(|| e["code"].as_str())
                .unwrap_or("")
                .contains("usage_limit")
            {
                return Err(
                    "ChatGPT usage limit reached. Select Manage usage to check plan and app limits.".into(),
                );
            }
            return Err("ChatGPT did not complete the request.".into());
        }
        "response.completed" => {
            let u = &e["response"]["usage"];
            let _ = tx
                .send(TurnEvent::UsageReport {
                    input: u["input_tokens"].as_u64(),
                    output: u["output_tokens"].as_u64(),
                    cache_read: u["input_tokens_details"]["cached_tokens"].as_u64(),
                    cache_write: None,
                    reasoning: u["output_tokens_details"]["reasoning_tokens"].as_u64(),
                    raw_json: None,
                })
                .await;
            return Ok(Some(
                e["response"]["output"]
                    .as_array()
                    .ok_or("Missing response output")?
                    .clone(),
            ));
        }
        _ => {}
    }
    Ok(None)
}

async fn wait_cancelled(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    while cancel_rx.changed().await.is_ok() {
        if *cancel_rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

async fn stream(
    response: reqwest::Response,
    tx: &Sender<TurnEvent>,
    watchdog: &ActivityWatchdog,
) -> BackendResult<Vec<Value>> {
    let mut chunks = response.bytes_stream();
    let mut line = Vec::new();
    while let Some(chunk) = chunks.next().await {
        for part in chunk?.split_inclusive(|b| *b == b'\n') {
            if line.len() + part.len() > 16 * 1024 * 1024 {
                return Err("ChatGPT event too large".into());
            }
            line.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }
            if let Some(data) = line.strip_prefix(b"data:") {
                watchdog.record_progress();
                if let Some(output) = event(
                    serde_json::from_slice(data).map_err(|_| "Invalid ChatGPT event")?,
                    tx,
                )
                .await?
                {
                    return Ok(output);
                }
            }
            line.clear();
        }
    }
    Err("ChatGPT stream ended before response.completed".into())
}

async fn run(
    req: TurnRequest,
    tx: &Sender<TurnEvent>,
    watchdog: &ActivityWatchdog,
) -> Result<Option<String>, TurnEvent> {
    let token = auth::access().await.map_err(|e| TurnEvent::TurnError {
        code: "chatgpt".into(),
        message: e.to_string(),
        retryable: false,
    })?;
    let url = format!("{ROOT}/responses");
    run_with_endpoint(&url, &token, req, tx, watchdog).await
}

async fn run_with_endpoint(
    url: &str,
    token: &str,
    req: TurnRequest,
    tx: &Sender<TurnEvent>,
    watchdog: &ActivityWatchdog,
) -> Result<Option<String>, TurnEvent> {
    let err_evt = |e: Box<dyn std::error::Error + Send + Sync>| TurnEvent::TurnError {
        code: "chatgpt".into(),
        message: e.to_string(),
        retryable: false,
    };
    if !req.attachments.is_empty() {
        return Err(TurnEvent::TurnError {
            code: "chatgpt".into(),
            message: "Direct ChatGPT currently accepts text only".into(),
            retryable: false,
        });
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| err_evt(e.into()))?;
    let policy = ToolLimitsConfig::default().resolve_policy(
        "chatgpt",
        "driver",
        None,
        req.tool_limits.as_ref(),
    );
    let max_rounds = policy.max_rounds;
    let mut input: Vec<_> = req
        .history
        .iter()
        .map(|m| {
            let role = match m.role {
                HistoryRole::User => "user",
                HistoryRole::Assistant => "assistant",
            };
            json!({"role": role, "content": m.content})
        })
        .collect();
    input.push(json!({"role":"user","content":req.user_text}));
    let mut replay = super::ToolReplay::default();
    for _ in 0..max_rounds {
        let response = check(
            client
                .post(url)
                .bearer_auth(token)
                .json(&body(&req, &input))
                .send()
                .await
                .map_err(|e| err_evt(e.into()))?,
        )
        .map_err(err_evt)?;
        watchdog.record_progress();
        let output = stream(response, tx, watchdog).await.map_err(err_evt)?;
        let calls: Vec<_> = output
            .iter()
            .filter(|item| item["type"] == "function_call")
            .collect();
        if calls.is_empty() {
            return Ok(Some("end_turn".into()));
        }
        if calls.len() > 32 {
            return Err(TurnEvent::TurnError {
                code: "chatgpt".into(),
                message: "Too many simultaneous tool calls".into(),
                retryable: false,
            });
        }
        let pending = calls.into_iter().map(|item| async {
            let id = item["call_id"].as_str().ok_or("Missing tool call ID")?;
            let name = item["name"].as_str().ok_or("Missing tool name")?;
            let args: Value =
                serde_json::from_str(item["arguments"].as_str().ok_or("Missing tool arguments")?)?;
            let began = Instant::now();
            let _ = tx
                .send(TurnEvent::ToolCallStart {
                    call_id: id.into(),
                    name: name.into(),
                    args_json: args.clone(),
                    is_subagent: name == crate::team::TOOL,
                })
                .await;
            let result = match evaluate_builtin_tool_call(name, &args, &req) {
                Ok(()) => crate::tools::execute_call(name, &args, &req).await,
                Err(reason) => crate::tools::ToolOutput::error(reason),
            };
            watchdog.record_progress();
            let _ = tx
                .send(TurnEvent::ToolCallResult {
                    call_id: id.into(),
                    output: result.output.clone(),
                    is_error: result.is_error,
                    duration_ms: Some(began.elapsed().as_millis() as u64),
                })
                .await;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
                json!({"type":"function_call_output","call_id":id,"output":result.output}),
                result.is_error,
            ))
        });
        let results = join_all(pending).await;
        input.extend(output);
        for result in results {
            let (item, failed) = result.map_err(err_evt)?;
            replay.push(&mut input, item, "output", failed);
        }
    }
    let _ = tx
        .send(TurnEvent::Warning {
            code: "tool_round_limit".into(),
            message: format!("Reached tool call limit ({max_rounds} rounds)"),
        })
        .await;
    match policy.on_limit {
        ToolLimitBehavior::WarnOnly => Ok(Some("tool_round_limit".into())),
        ToolLimitBehavior::Fail => Err(TurnEvent::TurnError {
            code: "tool_round_limit".into(),
            message: format!("Stopped after {max_rounds} rounds of tool calls"),
            retryable: false,
        }),
        ToolLimitBehavior::FinalSynthesis => {
            input.push(json!({
                "role": "user",
                "content": format!(
                    "Tool call limit reached after {max_rounds} rounds. Tools are now disabled — do not invoke any tools. Summarize what you inspected/completed, what remains unfinished, and conclude with an explicit status JSON block {{\"status\":\"tool_limit_reached\"|\"incomplete\"|\"blocked\"|\"completed\",\"summary\":\"...\",\"missing\":[...]}}."
                ),
            }));
            let mut synth_req = req;
            synth_req.tools.clear();
            let response = check(
                client
                    .post(url)
                    .bearer_auth(token)
                    .json(&body(&synth_req, &input))
                    .send()
                    .await
                    .map_err(|e| err_evt(e.into()))?,
            )
            .map_err(err_evt)?;
            watchdog.record_progress();
            let _ = stream(response, tx, watchdog).await.map_err(err_evt)?;
            Ok(Some("tool_round_limit_synthesized".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn completion_reports_actual_cache_and_rejects_limits() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(3);
        let complete = json!({"type":"response.completed","response":{"output":[],"usage":{"input_tokens":121,"input_tokens_details":{"cached_tokens":100}}}});
        assert_eq!(event(complete, &tx).await.unwrap(), Some(vec![]));
        assert!(matches!(
            rx.recv().await,
            Some(TurnEvent::UsageReport {
                input: Some(121),
                cache_read: Some(100),
                ..
            })
        ));
        assert!(event(json!({"type":"response.failed","response":{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}}),&tx).await.is_err());
    }

    #[test]
    fn capabilities_and_builtin_tool_policy_pass_strict_enforcement() {
        let caps = ChatGpt::default().capabilities().sandbox;
        assert!(crate::permissions::check_enforcement(
            &crate::permissions::PermissionProfile::read_only(),
            &caps
        )
        .is_ok());
        assert!(crate::permissions::check_enforcement(
            &crate::permissions::PermissionProfile::workspace_edit_supervised(),
            &caps
        )
        .is_ok());
    }

    fn sample_req() -> TurnRequest {
        TurnRequest {
            session_id: crate::SessionId("s1".into()),
            provider_session_id: None,
            model_id: "gpt-5.3".into(),
            mode: crate::Mode::Chat,
            approval_policy: crate::ApprovalPolicy::Manual,
            sandbox_policy: None,
            network_access: false,
            structured_output: false,
            workspace_root: None,
            seed_prefix: None,
            context_delta: None,
            history: vec![],
            user_text: "hello".into(),
            attachments: vec![],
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
            permission_profile: None,
            permission_overrides: None,
            milestone_id: None,
            delegation_id: None,
            delegation_depth: 0,
        }
    }

    #[test]
    fn body_forwards_non_empty_reasoning_effort_only() {
        let mut req = sample_req();
        let b_none = body(&req, &[]);
        assert!(b_none.get("reasoning").is_none());
        assert!(b_none["tools"][0]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "CodeIndex"));

        req.reasoning_effort = Some("  ".into());
        let b_blank = body(&req, &[]);
        assert!(b_blank.get("reasoning").is_none());

        req.reasoning_effort = Some("low".into());
        let b_low = body(&req, &[]);
        assert_eq!(b_low["reasoning"], json!({"effort": "low"}));
    }

    async fn read_http_body(listener: &tokio::net::TcpListener, sse_payload: String) -> Value {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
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
        let mut req_body = vec![0u8; content_len];
        reader.read_exact(&mut req_body).await.unwrap();
        let mut socket = reader.into_inner();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            sse_payload.len(),
            sse_payload
        );
        socket.write_all(resp.as_bytes()).await.unwrap();
        serde_json::from_slice(&req_body).unwrap()
    }

    #[tokio::test]
    async fn chatgpt_respects_custom_max_rounds_fail_and_final_synthesis() {
        use crate::config::ToolLimitPolicy;
        // 1. Fail mode at 2 rounds
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for i in 0..2 {
                let evt = json!({
                    "type": "response.completed",
                    "response": {
                        "output": [{
                            "type": "function_call",
                            "call_id": format!("call_{i}"),
                            "name": "Read",
                            "arguments": "{}"
                        }],
                        "usage": {"input_tokens": 10, "output_tokens": 5}
                    }
                });
                let sse = format!("data: {evt}\n\n");
                read_http_body(&listener, sse).await;
            }
        });
        let mut req = sample_req();
        req.tool_limits = Some(ToolLimitPolicy {
            max_rounds: Some(2),
            on_limit: Some(ToolLimitBehavior::Fail),
        });
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let wd = ActivityWatchdog::from_deadline(&Default::default());
        let res = run_with_endpoint(&format!("http://{addr}/responses"), "tok", req, &tx, &wd).await;
        server.await.unwrap();
        assert!(matches!(
            res,
            Err(TurnEvent::TurnError { ref code, .. }) if code == "tool_round_limit"
        ));
        let mut saw_warning = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, TurnEvent::Warning { ref code, .. } if code == "tool_round_limit") {
                saw_warning = true;
            }
        }
        assert!(saw_warning);

        // 2. FinalSynthesis mode at 2 rounds: 3rd request omits tools & streams text
        let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let server2 = tokio::spawn(async move {
            let mut bodies = Vec::new();
            for i in 0..2 {
                let evt = json!({
                    "type": "response.completed",
                    "response": {
                        "output": [{
                            "type": "function_call",
                            "call_id": format!("call_{i}"),
                            "name": "Read",
                            "arguments": "{}"
                        }],
                        "usage": {"input_tokens": 10, "output_tokens": 5}
                    }
                });
                bodies.push(read_http_body(&listener2, format!("data: {evt}\n\n")).await);
            }
            let delta = json!({"type": "response.output_text.delta", "delta": "Synthesized summary"});
            let done = json!({
                "type": "response.completed",
                "response": {"output": [], "usage": {"input_tokens": 15, "output_tokens": 8}}
            });
            let sse = format!("data: {delta}\n\ndata: {done}\n\n");
            bodies.push(read_http_body(&listener2, sse).await);
            bodies
        });
        let mut req2 = sample_req();
        req2.reasoning_effort = Some("medium".into());
        req2.tool_limits = Some(ToolLimitPolicy {
            max_rounds: Some(2),
            on_limit: Some(ToolLimitBehavior::FinalSynthesis),
        });
        let (tx2, mut rx2) = tokio::sync::mpsc::channel(32);
        let wd2 = ActivityWatchdog::from_deadline(&Default::default());
        let res2 = run_with_endpoint(&format!("http://{addr2}/responses"), "tok", req2, &tx2, &wd2).await;
        let bodies = server2.await.unwrap();
        assert_eq!(res2, Ok(Some("tool_round_limit_synthesized".into())));
        assert_eq!(bodies.len(), 3);
        assert_eq!(bodies[0]["reasoning"], json!({"effort": "medium"}));
        assert!(bodies[0].get("tools").is_some());
        assert!(bodies[2].get("tools").is_none());
        let mut streamed = String::new();
        while let Ok(ev) = rx2.try_recv() {
            if let TurnEvent::TextDelta { text } = ev {
                streamed.push_str(&text);
            }
        }
        assert_eq!(streamed, "Synthesized summary");
    }
}
