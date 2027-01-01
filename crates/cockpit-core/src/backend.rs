use crate::{
    config::ToolLimitPolicy,
    permissions::{PermissionOverride, PermissionProfile, SandboxCapabilities},
    timeouts::DeadlineConfig,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, future::Future, path::PathBuf, pin::Pin};
use tokio::sync::{mpsc, watch};

macro_rules! identifier {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);
    };
}
identifier!(ProviderId);
// UUIDv7 text; generation and validation are deferred to session creation.
identifier!(SessionId);
identifier!(WorkspaceId);

/// Absolute deadline for one workflow's Codex speed override. A timestamp,
/// rather than a session setting, lets retries and resumed runs expire too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CodexFastUntil(chrono::DateTime<chrono::Utc>);

impl CodexFastUntil {
    pub(crate) fn active(self) -> bool {
        self.0 > chrono::DateTime::from(std::time::SystemTime::now())
    }
}

pub type BackendResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = BackendResult<T>> + Send + 'a>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageGranularity {
    ExactTokens,
    EstimatedOnly,
    None,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendCapabilities {
    pub supports_resume: bool,
    pub supports_streaming: bool,
    pub supports_native_tools: bool,
    pub supports_mcp_injection: bool,
    pub supports_attachments: bool,
    pub supports_tool_disable: bool,
    pub supports_readonly_sandbox: bool,
    pub usage_granularity: UsageGranularity,
    #[serde(default)]
    pub sandbox: SandboxCapabilities,
}

impl Default for BackendCapabilities {
    fn default() -> Self {
        Self {
            supports_resume: false,
            supports_streaming: false,
            supports_native_tools: false,
            supports_mcp_injection: false,
            supports_attachments: false,
            supports_tool_disable: false,
            supports_readonly_sandbox: false,
            usage_granularity: UsageGranularity::None,
            sandbox: SandboxCapabilities::default(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendHealth {
    pub reachable: bool,
    /// None means auth was not checked, rather than unauthenticated.
    pub authenticated: Option<bool>,
    pub version: Option<String>,
    pub message: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelSpec {
    pub provider_id: ProviderId,
    pub model_id: String,
    pub display_name: String,
    pub context_window: Option<u64>,
    pub supports_reasoning: Option<bool>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Chat,
    Work,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicy {
    #[default]
    Manual,
    Yolo,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxPolicy {
    ReadOnly,
    WorkspaceWrite,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attachment {
    pub path: PathBuf,
    pub media_type: Option<String>,
    pub display_name: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpBinding {
    pub loopback_url: String,
    pub bearer_token: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: Option<String>,
    pub parameters: serde_json::Value,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryRole {
    User,
    Assistant,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryMessage {
    pub role: HistoryRole,
    pub content: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TurnRequest {
    pub session_id: SessionId,
    pub provider_session_id: Option<String>,
    pub model_id: String,
    pub mode: Mode,
    #[serde(default)]
    pub approval_policy: ApprovalPolicy,
    #[serde(default)]
    pub sandbox_policy: Option<SandboxPolicy>,
    #[serde(default)]
    pub network_access: bool,
    /// Workflow expects a single JSON artifact in the final assistant message.
    #[serde(skip)]
    pub structured_output: bool,
    pub workspace_root: Option<PathBuf>,
    pub seed_prefix: Option<String>,
    pub context_delta: Option<String>,
    #[serde(default)]
    pub history: Vec<HistoryMessage>,
    pub user_text: String,
    pub attachments: Vec<Attachment>,
    pub mcp_binding: Option<McpBinding>,
    /// Process-local capability, never part of the provider payload.
    #[serde(skip)]
    pub team: Option<crate::team::Team>,
    #[serde(skip)]
    pub approvals: Option<crate::store::approvals::ApprovalQueue>,
    /// Shared local index. Never serialize the cache or its location to providers.
    #[serde(skip)]
    pub code_index: Option<crate::tools::CodeIndex>,
    pub tools: Vec<ToolSpec>,
    pub reasoning_effort: Option<String>,
    /// Only workflow orchestration may request the paid speed override.
    #[serde(skip)]
    pub codex_fast_until: Option<CodexFastUntil>,
    #[serde(skip)]
    pub codex_standard_speed: bool,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub timeouts: Option<DeadlineConfig>,
    #[serde(default)]
    pub tool_limits: Option<ToolLimitPolicy>,
    /// Resolved only by the host. Never accept commands from a serialized turn.
    #[serde(skip)]
    pub review_checks: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub permission_profile: Option<PermissionProfile>,
    #[serde(default)]
    pub permission_overrides: Option<PermissionOverride>,
    #[serde(default)]
    pub milestone_id: Option<String>,
    #[serde(default)]
    pub delegation_id: Option<String>,
    #[serde(default)]
    pub delegation_depth: u32,
}

impl TurnRequest {
    /// Omit the tier unless this workflow opted in. Re-evaluate just before
    /// each turn so a slow handshake cannot extend the priority window.
    pub(crate) fn codex_service_tier(&self) -> Option<&'static str> {
        match self.codex_fast_until {
            Some(until) if until.active() => Some("priority"),
            Some(_) => Some("default"),
            None if self.codex_standard_speed => Some("default"),
            None => None,
        }
    }

    pub(crate) fn cli_prompt(&self) -> String {
        let mut prompt = String::new();
        for part in [&self.seed_prefix, &self.context_delta].into_iter().flatten() {
            prompt.push_str(part);
            prompt.push_str("\n\n");
        }
        prompt.push_str(&self.user_text);
        prompt
    }
}

/// IPC and persistence vocabulary, independent of any provider's wire schema.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TurnEvent {
    SessionBound {
        provider_session_id: String,
    },
    TextDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    ToolCallStart {
        call_id: String,
        name: String,
        args_json: serde_json::Value,
        is_subagent: bool,
    },
    ToolCallResult {
        call_id: String,
        output: String,
        is_error: bool,
        duration_ms: Option<u64>,
    },
    UsageReport {
        input: Option<u64>,
        output: Option<u64>,
        cache_read: Option<u64>,
        cache_write: Option<u64>,
        reasoning: Option<u64>,
        raw_json: Option<serde_json::Value>,
    },
    ToolApprovalsChanged,
    Warning {
        code: String,
        message: String,
    },
    TurnComplete {
        stop_reason: Option<String>,
    },
    TurnError {
        code: String,
        message: String,
        retryable: bool,
    },
}

#[derive(Clone)]
pub struct CancelToken {
    cancel_tx: watch::Sender<bool>,
}
impl CancelToken {
    pub fn cancel(&self) {
        self.cancel_tx.send_replace(true);
    }
}

/// The cancellation signal is durable even if cancellation precedes polling.
/// Phase 1 adapters must observe it and own process-group/HTTP abort cleanup.
pub struct TurnHandle {
    pub events: mpsc::Receiver<TurnEvent>,
    cancel_tx: watch::Sender<bool>,
}
impl TurnHandle {
    pub fn channel(capacity: usize) -> (Self, mpsc::Sender<TurnEvent>, watch::Receiver<bool>) {
        let (events_tx, events) = mpsc::channel(capacity);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        (Self { events, cancel_tx }, events_tx, cancel_rx)
    }
    pub fn cancel(&self) {
        self.cancel_tx.send_replace(true);
    }
    pub fn cancel_token(&self) -> CancelToken {
        CancelToken {
            cancel_tx: self.cancel_tx.clone(),
        }
    }
}
impl Drop for TurnHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Object-safe asynchronous contract; implementations are intentionally Phase 1+.
pub trait Backend: Send + Sync {
    fn id(&self) -> ProviderId;
    fn capabilities(&self) -> BackendCapabilities;
    /// This adapter maps workflow sandbox modes to its own native permissions.
    fn supports_native_workflow(&self) -> bool {
        false
    }
    /// Explicit adapter contract, never inferred from a provider name. Implementors
    /// must mediate all file calls and emit guarded_terminal_* only for a matching
    /// terminal failure after the writer has stopped. A guarded_unstarted_auth
    /// or guarded_unstarted_quota receipt requires an explicit refusal before
    /// submitting the turn and cleanup of any process the adapter started.
    /// No native or external tools.
    fn guarded_transport(&self) -> Option<&'static str> {
        None
    }
    /// Check a concrete selection before reserving a turn and again at
    /// dispatch. Adapters may also know retired aliases from past discovery.
    /// This check must not launch a provider or perform a network request.
    fn validate_model(&self, id: &str) -> Result<(), String> {
        crate::model_policy::validate_explicit_selection(&self.id().0, id)
    }
    fn health_check(&self) -> BackendFuture<'_, BackendHealth>;
    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>>;
    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle>;
    fn close_session<'a>(&'a self, provider_session_id: &'a str) -> BackendFuture<'a, ()>;
}

/// The configured transport must match the live adapter, including after reload.
/// A strict sandbox by itself cannot prove a turn ended.
pub fn supports_guarded_failure_isolation(
    backend: &dyn Backend,
    config: Option<&crate::config::ProviderConfig>,
) -> bool {
    let Some(transport) = backend.guarded_transport() else {
        return false;
    };
    if transport.is_empty() || !config.is_some_and(|c| c.enabled && c.transport == transport) {
        return false;
    }
    let caps = backend.capabilities();
    caps.supports_readonly_sandbox
        && caps.supports_tool_disable
        && !caps.supports_native_tools
        && !caps.supports_mcp_injection
        && !caps.supports_attachments
        && caps.sandbox.enforces_filesystem_boundary
        && caps.sandbox.enforces_network_isolation
        && caps.sandbox.enforces_protected_paths
        && caps.sandbox.enforces_git_restrictions
        && caps.sandbox.enforces_shell_allowlist
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_survives_until_adapter_observes_it() {
        let (handle, _, signal) = TurnHandle::channel(1);
        handle.cancel();
        assert!(*signal.borrow());
        let (handle, _, signal) = TurnHandle::channel(1);
        drop(handle);
        assert!(*signal.borrow());
    }
}
