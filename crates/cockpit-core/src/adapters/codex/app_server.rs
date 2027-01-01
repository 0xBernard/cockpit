//! Bounded stdio RPC shared by native and guarded Codex. The callers own
//! their distinct login, sandbox, tool policy and failure classifications.
use super::TurnRequest;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
};
type Result<T> = std::result::Result<T, &'static str>;
const MAX_FRAME: u64 = 8 * 1024 * 1024;
const IO: &str = "stream_closed";

pub(super) struct Wire {
    protocol: &'static str,
    policy: &'static str,
    rpc_failure: fn(&str, &Value) -> &'static str,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}
impl Wire {
    pub(super) fn new(
        child: &mut Child,
        protocol: &'static str,
        policy: &'static str,
        rpc_failure: fn(&str, &Value) -> &'static str,
    ) -> Result<Self> {
        Ok(Self {
            protocol,
            policy,
            rpc_failure,
            input: child.stdin.take().ok_or(IO)?,
            output: BufReader::new(child.stdout.take().ok_or(IO)?),
        })
    }

    pub(super) async fn send(&mut self, frame: Value) -> Result<()> {
        let mut encoded = serde_json::to_vec(&frame).map_err(|_| self.protocol)?;
        encoded.push(b'\n');
        self.input.write_all(&encoded).await.map_err(|_| IO)
    }
    pub(super) async fn read(&mut self) -> Result<Value> {
        let mut bytes = Vec::new();
        (&mut self.output)
            .take(MAX_FRAME)
            .read_until(b'\n', &mut bytes)
            .await
            .map_err(|_| IO)?;
        if bytes.last() != Some(&b'\n') {
            return Err(IO);
        }
        serde_json::from_slice(&bytes).map_err(|_| self.protocol)
    }
    pub(super) async fn call(&mut self, id: u32, method: &str, params: Value) -> Result<Value> {
        self.send(json!({"method":method,"id":id,"params":params}))
            .await?;
        loop {
            let frame = self.read().await?;
            if frame.get("id").is_none() {
                continue;
            }
            if frame.get("method").is_some() || frame["id"] != id {
                return Err(self.policy);
            }
            return match (frame.get("result"), frame.get("error")) {
                (Some(result), None) => Ok(result.clone()),
                (None, Some(error)) => Err((self.rpc_failure)(method, error)),
                _ => Err(self.protocol),
            };
        }
    }
    pub(super) async fn initialize(&mut self) -> Result<()> {
        let params = json!({
            "clientInfo": {"name":"cockpit", "title":"Cockpit", "version":env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi":true},
        });
        self.call(1, "initialize", params).await?;
        self.send(json!({"method":"initialized","params":{}})).await
    }
}

/// Check the effective selection reported by thread/start or thread/resume
/// before binding the thread or sending input. A resumed thread may also
/// carry its original provider in the nested thread record.
pub(super) fn thread_selection(reply: &Value) -> Option<(&str, &str)> {
    let provider = reply["modelProvider"].as_str()?;
    let model = reply["model"].as_str()?;
    crate::model_policy::validate_explicit_selection(provider, model).ok()?;
    let thread = &reply["thread"];
    crate::model_policy::validate_selection(
        thread["modelProvider"].as_str().unwrap_or_default(),
        thread["model"].as_str().unwrap_or_default(),
    )
    .ok()?;
    Some((provider, model))
}

pub(super) fn turn_params(req: &TurnRequest, tid: &str, default_effort: Option<&str>) -> Value {
    let mut params = json!({
        "threadId": tid,
        "effort": req.reasoning_effort.as_deref().or(default_effort),
        "input": [{"type": "text", "text": req.cli_prompt(), "text_elements": []}]
    });
    if let Some(tier) = req.codex_service_tier() {
        params["serviceTierForTurn"] = json!(tier);
    }
    params
}
