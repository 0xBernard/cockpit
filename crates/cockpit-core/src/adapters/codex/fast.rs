//! Native Codex during a Fast window. Use the same workspace, permissions,
//! session and parser as exec, with a turn-local tier instead of thread config.
use super::{
    app_server::{turn_params, Wire},
    sandbox_and_network, *,
};
use crate::{
    adapters::{build_command, kill_process_tree},
    model_policy::RetiredAliases,
    timeouts::{ActivityWatchdog, TimeoutKind, TimeoutsConfig},
    TurnEvent,
};
use serde_json::{json, Value};
use std::process::Stdio;
use tokio::sync::mpsc::Sender;

const PROTOCOL: &str = "codex_protocol";
const POLICY: &str = "codex_policy";
const MODEL_POLICY: &str = "model_policy";
type Result<T> = std::result::Result<T, &'static str>;

pub(super) fn launch(
    binary: PathBuf,
    cwd: PathBuf,
    req: TurnRequest,
    effort: Option<String>,
    provider: String,
    aliases: RetiredAliases,
) -> TurnHandle {
    let (handle, tx, mut cancel) = TurnHandle::channel(128);
    let deadline =
        TimeoutsConfig::default().resolve_provider_deadline(&provider, None, req.timeouts.as_ref());
    let watchdog = ActivityWatchdog::from_deadline(&deadline);
    tokio::spawn(async move {
        let (_, network) = sandbox_and_network(&req);
        let mut cmd = build_command(
            &binary,
            &[
                "app-server".into(),
                "--stdio".into(),
                "-c".into(),
                format!("sandbox_workspace_write.network_access={network}"),
            ],
        );
        #[cfg(unix)]
        cmd.process_group(0);
        let result = match cmd
            .current_dir(&cwd)
            .envs(&req.env)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Err(_) => Err("spawn_failed"),
            Ok(mut child) => {
                let pid = child.id();
                let result = tokio::select! {
                    biased;
                    _ = cancel.wait_for(|stop| *stop) => Ok(vec![TurnEvent::TurnComplete {
                        stop_reason: Some("cancelled".into()),
                    }]),
                    kind = watchdog.wait_expired() => Err(if kind == TimeoutKind::Inactivity {
                        "provider_inactivity_timeout"
                    } else {
                        "provider_total_timeout"
                    }),
                    result = run(&mut child, &cwd, &req, effort.as_deref(), &tx, &watchdog, &aliases) => result,
                };
                // Closing stdin lets Codex flush its session before a later
                // exec resume. Never wait for that on timeout or cancellation.
                if result.is_ok() && !*cancel.borrow() {
                    let _ =
                        tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await;
                }
                if !matches!(child.try_wait(), Ok(Some(_))) {
                    kill_process_tree(&mut child, pid).await;
                }
                result
            }
        };
        match result {
            Ok(events) => {
                for event in events {
                    let _ = tx.send(event).await;
                }
            }
            Err(code) => {
                let _ = tx
                    .send(TurnEvent::TurnError {
                        code: code.into(),
                        message: format!(
                            "Codex app-server stopped during a timed workflow ({code})."
                        ),
                        retryable: false,
                    })
                    .await;
            }
        }
    });
    handle
}

fn thread_params(req: &TurnRequest, cwd: &Path) -> (&'static str, Value) {
    let (sandbox, _) = sandbox_and_network(req);
    let mut params = json!({
        "cwd":cwd, "sandbox":sandbox, "approvalPolicy":"never",
        "model":req.model_id, "allowProviderModelFallback":false
    });
    if let Some(id) = &req.provider_session_id {
        params["threadId"] = json!(id);
        params["excludeTurns"] = json!(true);
        ("thread/resume", params)
    } else {
        ("thread/start", params)
    }
}

// Codex may qualify an OpenAI model or resolve a floating name to a
// dated snapshot. A different family or a different pinned date is a
// substitution and requires a new explicit choice.
fn model_matches(provider: &str, requested: &str, actual: &str) -> bool {
    if requested.eq_ignore_ascii_case(actual) {
        return true;
    }
    if !provider.eq_ignore_ascii_case("openai") {
        return false;
    }
    let requested = requested.to_ascii_lowercase();
    let actual = actual.to_ascii_lowercase();
    let requested = requested.strip_prefix("openai/").unwrap_or(&requested);
    let actual = actual.strip_prefix("openai/").unwrap_or(&actual);
    requested == actual
        || actual
            .strip_prefix(requested)
            .and_then(|suffix| suffix.strip_prefix('-'))
            .is_some_and(|date| {
                date.len() == 10 && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
            })
}

fn rpc_error(_: &str, err: &Value) -> &'static str {
    match err["data"]["httpStatusCode"]
        .as_i64()
        .or_else(|| err["code"].as_i64())
    {
        Some(401) => "auth",
        Some(429) => "quota",
        _ => PROTOCOL,
    }
}

async fn run(
    child: &mut tokio::process::Child,
    cwd: &Path,
    req: &TurnRequest,
    effort: Option<&str>,
    tx: &Sender<TurnEvent>,
    watchdog: &ActivityWatchdog,
    aliases: &RetiredAliases,
) -> Result<Vec<TurnEvent>> {
    let mut wire = Wire::new(child, PROTOCOL, POLICY, rpc_error)?;
    wire.initialize().await?;
    let (method, params) = thread_params(req, cwd);
    let thread = wire.call(2, method, params).await?;
    let (provider, model) = app_server::thread_selection(&thread).ok_or(MODEL_POLICY)?;
    if aliases.validate(provider, model).is_err() || !model_matches(provider, &req.model_id, model)
    {
        return Err(MODEL_POLICY);
    }
    let tid = thread["thread"]["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(PROTOCOL)?;
    let (sandbox, network) = sandbox_and_network(req);
    let expected = if sandbox == "read-only" {
        "readOnly"
    } else {
        "workspaceWrite"
    };
    if thread["sandbox"]["type"] != expected
        || thread["sandbox"]["networkAccess"] != network
        || thread["approvalPolicy"] != "never"
        || thread["cwd"].as_str().is_none_or(|returned| {
            let actual = Path::new(returned);
            actual != cwd
                && !matches!((actual.canonicalize(), cwd.canonicalize()), (Ok(a), Ok(b)) if a == b)
        })
        || req
            .provider_session_id
            .as_deref()
            .is_some_and(|id| id != tid)
    {
        return Err(POLICY);
    }
    tx.send(TurnEvent::SessionBound {
        provider_session_id: tid.into(),
    })
    .await
    .map_err(|_| "stream_closed")?;
    // Check again after startup. The timer can expire during the handshake.
    let turn = wire
        .call(3, "turn/start", turn_params(req, tid, effort))
        .await?;
    let turn_id = turn["turn"]["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(PROTOCOL)?;
    let mut parser = StreamParser::codex(req.structured_output);
    let mut usage = None;
    loop {
        let frame = wire.read().await?;
        if frame.get("id").is_some() {
            return Err(POLICY);
        }
        let method = frame["method"].as_str().ok_or(PROTOCOL)?;
        let p = &frame["params"];
        if p["threadId"] != tid {
            continue;
        }
        if method == "turn/completed" && p["turn"]["id"] == turn_id {
            if p["turn"]["status"] != "completed" || !p["turn"]["error"].is_null() {
                return Err(match p["turn"]["error"]["codexErrorInfo"].as_str() {
                    Some("usageLimitExceeded") => "quota",
                    Some("unauthorized") => "auth",
                    _ => "turn.failed",
                });
            }
            let mut done = json!({"type":"turn.completed"});
            if let Some(u) = usage {
                done["usage"] = u;
            }
            return Ok(parser.feed_codex_event(&done));
        }
        if p["turnId"] != turn_id {
            continue;
        }
        if method == "thread/tokenUsage/updated" {
            let u = &p["tokenUsage"]["total"];
            usage = Some(json!({
                "input_tokens": u["inputTokens"],
                "output_tokens": u["outputTokens"],
                "cached_input_tokens": u["cachedInputTokens"],
                "cache_write_input_tokens": u["cacheWriteInputTokens"],
                "reasoning_output_tokens": u["reasoningOutputTokens"],
            }));
        } else if let Some(item) = exec_event(method, p) {
            for ev in parser.feed_codex_event(&item) {
                tx.send(ev).await.map_err(|_| "stream_closed")?;
            }
        } else if method == "error" && p["willRetry"] != true {
            return Err("turn.failed");
        }
        if method.starts_with("item/") || method == "thread/tokenUsage/updated" {
            watchdog.record_progress();
        }
    }
}

// Normalize only the events consumed by Cockpit's exec parser. Keep structured
// reviews buffered until the matching successful turn/completed notification.
fn exec_event(method: &str, p: &Value) -> Option<Value> {
    match method {
        "item/agentMessage/delta" => {
            Some(json!({"type":"item.delta","item_id":p["itemId"],"delta":p["delta"]}))
        }
        "item/reasoning/summaryTextDelta" => Some(
            json!({"type":"item.delta","item":{"type":"reasoning","id":p["itemId"]},"delta":p["delta"]}),
        ),
        "item/started" | "item/completed" => {
            let mut item = p["item"].clone();
            let kind = match item["type"].as_str()? {
                "agentMessage" => "agent_message",
                "commandExecution" => "command_execution",
                "fileChange" => "file_change",
                "mcpToolCall" => "mcp_tool_call",
                "userMessage" => return None,
                _ => "other",
            };
            item["type"] = json!(kind);
            if let Some(obj) = item.as_object_mut() {
                for (key, name) in [
                    ("aggregatedOutput", "aggregated_output"),
                    ("exitCode", "exit_code"),
                    ("durationMs", "duration_ms"),
                ] {
                    if let Some(value) = obj.remove(key) {
                        obj.insert(name.into(), value);
                    }
                }
            }
            let ty = if method == "item/started" {
                "item.started"
            } else {
                "item.completed"
            };
            Some(json!({"type":ty,"item":item}))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
