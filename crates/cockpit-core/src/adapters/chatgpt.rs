//! Direct, user-authorized ChatGPT plan requests. Fixed origin, no billing fallback.
pub mod auth;
use crate::{
    adapters::{check_profile_enforcement, evaluate_builtin_tool_call},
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

pub struct ChatGpt;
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
                    "Only Cockpit's local workspace tools (Read/Write/Edit/Grep/Glob/consult_role) are exposed; no shell, git CLI, or web-fetch tools exist. Model API traffic still goes to api.openai.com.".into(),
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
            Ok(body["models"]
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
                .collect())
        })
    }
    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        Box::pin(async move {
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
                        Ok(()) => TurnEvent::TurnComplete { stop_reason: Some("end_turn".into()) },
                        Err(e) => TurnEvent::TurnError {
                            code: "chatgpt".into(), message: e.to_string(), retryable: false
                        }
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
) -> BackendResult<()> {
    if !req.attachments.is_empty() {
        return Err("Direct ChatGPT currently accepts text only".into());
    }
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
    for _ in 0..16 {
        let response = check(
            request(reqwest::Method::POST, "responses")
                .await?
                .json(&body(&req, &input))
                .send()
                .await?,
        )?;
        watchdog.record_progress();
        let output = stream(response, tx, watchdog).await?;
        let calls: Vec<_> = output
            .iter()
            .filter(|item| item["type"] == "function_call")
            .collect();
        if calls.is_empty() {
            return Ok(());
        }
        if calls.len() > 32 {
            return Err("Too many simultaneous tool calls".into());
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
            let (item, failed) = result?;
            replay.push(&mut input, item, "output", failed);
        }
    }
    Err("ChatGPT tool round limit reached".into())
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
        let caps = ChatGpt.capabilities().sandbox;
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
}
