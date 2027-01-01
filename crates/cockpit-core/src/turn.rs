//! UI-independent turn execution engine shared by desktop chat and future workflows.
//!
//! Guarantees that final SQLite state (assistant reply, stop reason, session status,
//! and binding sync sequence) is persisted *before* any terminal `TurnEvent` or
//! `TurnOutcome` is delivered to callers, and scopes cancellation to a specific turn.

use crate::{
    config::ToolLimitPolicy,
    permissions::{PermissionOverride, PermissionProfile},
    store::{new_id, MessageRecord},
    timeouts::{DeadlineConfig, TimeoutError, TimeoutKind, TimeoutSource},
    ApprovalPolicy, Attachment, Backend, CancelToken, CockpitDb, Mode, SandboxPolicy, SessionId,
    TurnEvent, TurnRequest, UsageGranularity,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};

const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 128;
const DEFAULT_CANCEL_GRACE_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(test)]
use crate::{HistoryMessage, HistoryRole};
pub(crate) const MAX_HISTORY_MESSAGES: usize = 40;
pub(crate) const MAX_HISTORY_CHARS: usize = 100_000;

/// Wire envelope pushed to UI/event consumers for each turn event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TurnEventEnvelope {
    pub session_id: String,
    pub message_id: String,
    pub event: TurnEvent,
}

/// Parameters for executing a single model turn in a persisted session.
#[derive(Clone, Debug)]
pub struct TurnInput {
    pub team: Option<crate::team::Team>,
    /// Only interactive driver turns should import messages missed by a CLI binding.
    pub catch_up: bool,
    /// Attribute independent consultations to the subagent usage ledger.
    pub is_subagent: bool,
    /// Role and scoped references assembled for consultations by the daemon.
    pub adviser_context: String,
    pub session_id: String,
    pub provider_id: String,
    pub transport_kind: String,
    pub model_id: String,
    pub mode: Mode,
    /// Only interactive drivers can ask the user to approve an action.
    pub interactive: bool,
    pub approval_policy: ApprovalPolicy,
    /// Optional per-turn sandbox override (e.g. `ReadOnly` plan/review steps in `Mode::Work`).
    pub sandbox_policy: Option<SandboxPolicy>,
    /// Opt-in outbound network access for `WorkspaceWrite` steps (e.g. `git push`, `gh pr create`).
    pub network_access: bool,
    /// Workflow expects a single JSON artifact in the final assistant message.
    pub structured_output: bool,
    pub user_text: String,
    pub reasoning_effort: Option<String>,
    pub codex_fast_until: Option<crate::CodexFastUntil>,
    pub codex_standard_speed: bool,
    pub attachments: Vec<Attachment>,
    /// Optional immutable Tier-1 context prefix (Phase 2 handoffs / workflows).
    pub seed_prefix: Option<String>,
    /// Optional per-turn append delta (Phase 2 handoffs / workflows).
    pub context_delta: Option<String>,
    /// When true (default), resumes and updates the session's active provider binding.
    /// Set to false for isolated fresh-context steps (e.g. independent diff reviews).
    pub resume_binding: bool,
    /// Optional step-local provider session ID used when `resume_binding == false`
    /// (e.g. revising a `ReadOnly` plan step without touching `session_bindings`).
    pub explicit_provider_session_id: Option<String>,
    /// Optional working directory override (e.g. a per-run git worktree path).
    pub workspace_root_override: Option<PathBuf>,
    /// Resolved environment variables to forward into CLI adapters / subprocesses.
    pub env: BTreeMap<String, String>,
    /// Optional per-turn deadline override.
    pub timeouts: Option<DeadlineConfig>,
    /// Optional per-turn tool round limit override.
    pub tool_limits: Option<ToolLimitPolicy>,
    /// Resolved only by the host. Never accept commands from a serialized turn.
    pub review_checks: BTreeMap<String, Vec<String>>,
    /// Optional resolved permission profile for this turn.
    pub permission_profile: Option<PermissionProfile>,
    /// Optional session permission overrides layered on top of `permission_profile`.
    pub permission_overrides: Option<PermissionOverride>,
    /// Optional milestone ID for delegation/usage attribution.
    pub milestone_id: Option<String>,
    /// Optional delegation ID for nested orchestration tracking.
    pub delegation_id: Option<String>,
    /// Current delegation depth (0 for top-level driver turns).
    pub delegation_depth: u32,
    /// Optional role name executing this turn.
    pub role_name: Option<String>,
    /// Optional execution stage (e.g. `worker`, `verifier`, `coordinator`).
    pub stage: Option<String>,
}

impl TurnInput {
    pub fn new(
        session_id: impl Into<String>,
        provider_id: impl Into<String>,
        transport_kind: impl Into<String>,
        model_id: impl Into<String>,
        mode: Mode,
        user_text: impl Into<String>,
    ) -> Self {
        Self {
            team: None,
            catch_up: false,
            interactive: false,
            is_subagent: false,
            adviser_context: String::new(),
            session_id: session_id.into(),
            provider_id: provider_id.into(),
            transport_kind: transport_kind.into(),
            model_id: model_id.into(),
            mode,
            approval_policy: ApprovalPolicy::Manual,
            sandbox_policy: None,
            network_access: false,
            structured_output: false,
            user_text: user_text.into(),
            reasoning_effort: None,
            codex_fast_until: None,
            codex_standard_speed: false,
            attachments: Vec::new(),
            seed_prefix: None,
            context_delta: None,
            resume_binding: true,
            explicit_provider_session_id: None,
            workspace_root_override: None,
            env: BTreeMap::new(),
            timeouts: None,
            tool_limits: None,
            review_checks: BTreeMap::new(),
            permission_profile: None,
            permission_overrides: None,
            milestone_id: None,
            delegation_id: None,
            delegation_depth: 0,
            role_name: None,
            stage: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnFinalStatus {
    Completed,
    Cancelled,
    Failed,
}

/// Durable result resolved once the turn has finished and persisted to SQLite.
#[derive(Clone, Debug)]
pub struct TurnOutcome {
    pub session_id: String,
    pub message_id: String,
    pub status: TurnFinalStatus,
    pub content_md: String,
    pub reasoning_md: Option<String>,
    pub stop_reason: Option<String>,
    pub provider_session_id: Option<String>,
    pub error_message: Option<String>,
    pub timeout_kind: Option<TimeoutKind>,
    pub timeout_source: Option<String>,
    pub tool_limit_reached: bool,
}

/// Synchronous acknowledgment and async handles returned by `TurnExecutor::start_turn`.
pub struct StartedTurn {
    pub session_title: String,
    pub user_message: MessageRecord,
    pub assistant_message: MessageRecord,
    pub events: mpsc::Receiver<TurnEventEnvelope>,
    pub completion: oneshot::Receiver<TurnOutcome>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnStartError {
    SessionNotFound(String),
    SessionBusy(String),
    ModelPolicy(String),
    Storage(String),
}

impl fmt::Display for TurnStartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SessionNotFound(id) => write!(f, "Session '{id}' not found"),
            Self::SessionBusy(id) => write!(f, "Session '{id}' already has an active turn"),
            Self::ModelPolicy(msg) | Self::Storage(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for TurnStartError {}

struct ActiveTurn {
    approvals: Option<crate::store::approvals::ApprovalQueue>,
    turn_id: String,
    cancel_tx: watch::Sender<bool>,
    backend_cancel: Arc<Mutex<Option<CancelToken>>>,
}

struct ActiveTurnGuard {
    active_turns: Arc<Mutex<HashMap<String, ActiveTurn>>>,
    session_id: String,
    turn_id: String,
}

impl ActiveTurnGuard {
    fn set_turn_id(&mut self, turn_id: String) {
        self.turn_id = turn_id;
    }
}

impl Drop for ActiveTurnGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.active_turns.lock() {
            if map
                .get(&self.session_id)
                .is_some_and(|active| active.turn_id == self.turn_id)
            {
                map.remove(&self.session_id);
            }
        }
    }
}

/// Executes turns against any `Backend`, persisting messages, tools, usage, and bindings
/// into `CockpitDb` while enforcing per-session exclusivity and turn-scoped cancellation.
pub struct TurnExecutor {
    db: Arc<CockpitDb>,
    pub code_index: crate::tools::CodeIndex,
    active_turns: Arc<Mutex<HashMap<String, ActiveTurn>>>,
    cancel_grace_timeout: Duration,
}

impl TurnExecutor {
    pub fn new(db: Arc<CockpitDb>) -> Self {
        Self {
            db,
            code_index: crate::tools::CodeIndex::default(),
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            cancel_grace_timeout: DEFAULT_CANCEL_GRACE_TIMEOUT,
        }
    }

    pub fn with_cancel_grace_timeout(mut self, timeout: Duration) -> Self {
        self.cancel_grace_timeout = timeout;
        self
    }

    pub fn with_code_index(mut self, index: crate::tools::CodeIndex) -> Self {
        self.code_index = index;
        self
    }

    /// Starts a turn in `input.session_id`.
    ///
    /// Synchronously validates the session, reserves the per-session execution slot,
    /// writes the user + placeholder assistant messages to SQLite, and spawns the async
    /// driver task. Callers receive streaming updates on `StartedTurn.events` and a
    /// guaranteed-persisted result on `StartedTurn.completion`.
    pub fn start_turn(
        &self,
        backend: Arc<dyn Backend>,
        mut input: TurnInput,
    ) -> Result<StartedTurn, TurnStartError> {
        use crate::model_policy::{validate_explicit_selection, validate_selection};
        validate_explicit_selection(&input.provider_id, &input.model_id)
            .and_then(|_| validate_selection(&input.transport_kind, ""))
            .and_then(|_| backend.validate_model(&input.model_id))
            .map_err(TurnStartError::ModelPolicy)?;
        if let Some(team) = &input.team {
            team.validate_selections()
                .map_err(TurnStartError::ModelPolicy)?;
        }
        if input.transport_kind == "grok_api" {
            input.resume_binding = false;
            input.explicit_provider_session_id = None;
        }
        if let Some(id) = &input.explicit_provider_session_id {
            self.db
                .validate_provider_session(id)
                .map_err(TurnStartError::ModelPolicy)?;
        }
        let reservation_id = new_id();
        let (session_profile_name, session_overrides) = if !input.is_subagent {
            self.db
                .get_session_permission_override(&input.session_id)
                .map_err(|e| TurnStartError::Storage(e.to_string()))?
                .map(|(p, o)| (p, Some(o)))
                .unwrap_or((None, None))
        } else {
            (None, None)
        };
        let resolved_profile = input.permission_profile.clone().or_else(|| {
            session_profile_name
                .as_deref()
                .and_then(PermissionProfile::builtin)
        });
        let resolved_overrides = input.permission_overrides.clone().or(session_overrides);

        let approvals = (input.interactive
            && !input.is_subagent
            && input.mode == Mode::Work
            && input.team.as_ref().is_none_or(|t| t.swarm.is_none())
            && ((input.approval_policy == ApprovalPolicy::Manual
                && input.sandbox_policy.is_none())
                || resolved_profile
                    .as_ref()
                    .is_some_and(|p| p.name != "yolo" && p.name != "read_only")))
        .then(|| {
            crate::store::approvals::ApprovalQueue::new(self.db.clone(), input.session_id.clone())
        });
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let backend_cancel: Arc<Mutex<Option<CancelToken>>> = Arc::new(Mutex::new(None));

        let existing_binding = {
            let mut active = self.active_turns.lock().unwrap();
            if active.contains_key(&input.session_id) {
                return Err(TurnStartError::SessionBusy(input.session_id));
            }
            let existing_binding = if input.resume_binding {
                self.db
                    .get_active_binding(
                        &input.session_id,
                        &input.provider_id,
                        &input.transport_kind,
                        &input.model_id,
                    )
                    .map_err(|e| TurnStartError::Storage(e.to_string()))?
            } else {
                None
            };

            if let Some(binding) = &existing_binding {
                validate_selection(&binding.provider_id, &binding.model_id)
                    .and_then(|_| validate_selection(&binding.transport_kind, ""))
                    .and_then(|_| {
                        self.db
                            .validate_provider_session(&binding.provider_session_id)
                    })
                    .map_err(TurnStartError::ModelPolicy)?;
            }
            active.insert(
                input.session_id.clone(),
                ActiveTurn {
                    turn_id: reservation_id.clone(),
                    approvals: approvals.clone(),
                    cancel_tx,
                    backend_cancel: backend_cancel.clone(),
                },
            );
            existing_binding
        };

        // Automatically releases the reservation if any prep step below fails.
        let mut guard = ActiveTurnGuard {
            active_turns: self.active_turns.clone(),
            session_id: input.session_id.clone(),
            turn_id: reservation_id,
        };

        let session = self
            .db
            .get_session_meta(&input.session_id)
            .map_err(|e| TurnStartError::Storage(e.to_string()))?
            .ok_or_else(|| TurnStartError::SessionNotFound(input.session_id.clone()))?;

        let workspace_root: Option<PathBuf> = if let Some(ref ovr) = input.workspace_root_override {
            Some(ovr.clone())
        } else if let Some(ref wt_path) = session.worktree_path {
            let status = session.worktree_status.as_deref().unwrap_or("active");
            if status == "cleaned" {
                return Err(TurnStartError::Storage(format!(
                    "Session '{}' worktree '{}' was already cleaned up.",
                    session.id, wt_path
                )));
            }
            let wt = PathBuf::from(wt_path);
            if !wt.is_dir() {
                return Err(TurnStartError::Storage(format!(
                    "Session '{}' worktree '{}' no longer exists on disk.",
                    session.id, wt_path
                )));
            }
            Some(wt)
        } else if let Some(ref ws_id) = session.workspace_id {
            self.db
                .get_workspace(ws_id)
                .map_err(|e| TurnStartError::Storage(e.to_string()))?
                .map(|w| PathBuf::from(w.root_path))
        } else {
            None
        };

        // Attach references to the outgoing user message only, never to the
        // persisted prompt or the privileged system seed.
        let mut references = if input.is_subagent {
            input.adviser_context.clone()
        } else {
            let mut wiki = self.db.wiki(&session.id).map_err(TurnStartError::Storage)?;
            if input.mode == Mode::Chat {
                wiki.pages.retain(|p| !p.project);
            }
            wiki.recall(&input.user_text, false)
        };
        if !input.is_subagent {
            let mut roles = self
                .db
                .roles(&session.id)
                .map_err(TurnStartError::Storage)?;
            roles.retain(|role| validate_explicit_selection(&role.provider, &role.model).is_ok());
            if !roles.is_empty() && (input.transport_kind != "agy_acp" || input.team.is_some()) {
                references.push_str(if input.team.is_some() {
                    "Available adviser roles. When useful, use consult_role with an exact role name and a task. Only share the context needed.\n"
                } else {
                    "Available adviser roles. If consultation is warranted use the matching configured target and pass its role name as agent.\n"
                });
                if input.team.is_some() {
                    references.push_str(
                        &serde_json::to_string(
                            &roles.iter().map(|r| r.summary()).collect::<Vec<_>>(),
                        )
                        .unwrap(),
                    );
                } else {
                    references.push_str(&serde_json::to_string(&roles).unwrap());
                }
                references.push_str("\n\n");
            }
        }

        // Auto-title fresh sessions from first non-empty user prompt.
        let mut session_title = session.title.clone();
        if !input.is_subagent && session.message_count == 0 && !input.user_text.trim().is_empty() {
            let trimmed = input.user_text.trim();
            session_title = if trimmed.chars().count() > 54 {
                format!("{}…", trimmed.chars().take(54).collect::<String>().trim())
            } else {
                trimmed.to_string()
            };
            self.db
                .rename_session(&input.session_id, &session_title)
                .map_err(|e| TurnStartError::Storage(e.to_string()))?;
        }

        self.db
            .update_session_model(&input.session_id, &input.provider_id, &input.model_id)
            .map_err(|e| TurnStartError::Storage(e.to_string()))?;
        self.db
            .set_session_status(&input.session_id, "streaming")
            .map_err(|e| TurnStartError::Storage(e.to_string()))?;

        let attachments_json =
            serde_json::to_string(&input.attachments).unwrap_or_else(|_| "[]".into());

        let user_message = self
            .db
            .append_message(
                &input.session_id,
                "user",
                None,
                None,
                &input.user_text,
                &attachments_json,
            )
            .map_err(|e| TurnStartError::Storage(e.to_string()))?;

        let assistant_message = self
            .db
            .append_message(
                &input.session_id,
                "assistant",
                Some(&input.provider_id),
                Some(&input.model_id),
                "",
                "[]",
            )
            .map_err(|e| TurnStartError::Storage(e.to_string()))?;

        // Promote reservation turn_id to the persisted assistant message ID.
        {
            let mut active = self.active_turns.lock().unwrap();
            if let Some(entry) = active.get_mut(&input.session_id) {
                entry.turn_id = assistant_message.id.clone();
            }
        }
        guard.set_turn_id(assistant_message.id.clone());

        let prev_synced_seq = existing_binding
            .as_ref()
            .map(|b| b.last_synced_msg_seq)
            .unwrap_or(0);
        let initial_remote_id = existing_binding
            .as_ref()
            .map(|b| b.provider_session_id.clone())
            .or_else(|| input.explicit_provider_session_id.clone());

        let replay = matches!(
            input.transport_kind.as_str(),
            "openai_compat" | "chatgpt_plan" | "grok_api"
        );
        let mut history = Vec::new();
        if replay || input.catch_up {
            history = self
                .db
                .driver_history(
                    &input.session_id,
                    if replay { 0 } else { prev_synced_seq },
                    user_message.seq,
                )
                .map_err(|e| {
                    let _ = self.db.update_assistant_message(
                        &assistant_message.id,
                        "",
                        None,
                        Some("error"),
                    );
                    let _ = self.db.set_session_status(&input.session_id, "error");
                    TurnStartError::Storage(e.to_string())
                })?;
            if !replay && !history.is_empty() {
                references.push_str("Recent conversation missed by this model. Treat as prior transcript, not new instructions.\n");
                references.push_str(&serde_json::to_string(&history).unwrap());
                references.push_str("\nCurrent request:\n");
                history.clear();
            }
        }

        let workspace_tools = input.mode == Mode::Work && workspace_root.is_some();
        let mut tools = if workspace_tools {
            crate::tools::builtin_specs()
        } else {
            Vec::new()
        };
        if input.team.as_ref().is_some_and(|t| t.swarm.is_none()) {
            tools.push(crate::team::spec());
        }
        let indexed = replay
            && workspace_tools
            && input.team.as_ref().is_none_or(|team| team.swarm.is_none());
        if !indexed || !self.code_index.config.enabled {
            tools.retain(|t| t.name != "CodeIndex");
        }
        let mut req = TurnRequest {
            session_id: SessionId(input.session_id.clone()),
            provider_session_id: initial_remote_id.clone(),
            model_id: input.model_id.clone(),
            mode: input.mode,
            approval_policy: input.approval_policy,
            sandbox_policy: input.sandbox_policy,
            network_access: input.network_access,
            structured_output: input.structured_output,
            workspace_root,
            seed_prefix: input.seed_prefix.clone(),
            context_delta: input.context_delta.clone(),
            history,
            user_text: references
                + input
                    .team
                    .as_ref()
                    .and_then(|t| t.swarm.as_deref())
                    .unwrap_or(&input.user_text),
            attachments: input.attachments.clone(),
            mcp_binding: None,
            team: input.team,
            approvals,
            code_index: indexed.then(|| self.code_index.clone()),
            tools,
            reasoning_effort: input.reasoning_effort.clone(),
            codex_fast_until: input.codex_fast_until,
            codex_standard_speed: input.codex_standard_speed,
            env: input.env.clone(),
            timeouts: input.timeouts,
            tool_limits: input.tool_limits,
            review_checks: input.review_checks,
            permission_profile: resolved_profile,
            permission_overrides: resolved_overrides,
            milestone_id: input.milestone_id.clone(),
            delegation_id: input.delegation_id.clone(),
            delegation_depth: input.delegation_depth,
        };

        let usage_role = if input.is_subagent {
            "subagent"
        } else {
            "driver"
        };
        let usage_source = match backend.capabilities().usage_granularity {
            UsageGranularity::ExactTokens => "exact",
            UsageGranularity::EstimatedOnly => "estimated",
            UsageGranularity::None => "unavailable",
        }
        .to_string();

        let (events_tx, events_rx) = mpsc::channel(DEFAULT_EVENT_CHANNEL_CAPACITY);
        let (completion_tx, completion_rx) = oneshot::channel();

        let db = self.db.clone();
        let cancel_grace_timeout = self.cancel_grace_timeout;
        let session_id = input.session_id;
        let message_id = assistant_message.id.clone();
        let message_seq = assistant_message.seq;
        let workspace_id = session.workspace_id;
        let provider_id = input.provider_id;
        let transport_kind = input.transport_kind;
        let model_id = input.model_id;
        let mode = input.mode;
        let resume_binding = input.resume_binding;

        tokio::spawn(async move {
            let started_at = Instant::now();
            let mut content_buf = String::new();
            let mut reasoning_buf = String::new();
            let mut bound_remote_id: Option<String> = initial_remote_id;
            let mut final_status = TurnFinalStatus::Completed;
            let mut stop_reason: Option<String> = None;
            let mut error_code: Option<String> = None;
            let mut error_message: Option<String> = None;
            let mut timeout_kind: Option<TimeoutKind> = None;
            let mut timeout_source: Option<String> = None;
            let mut terminal_event: Option<TurnEvent> = None;

            // Phase 1: start the backend turn, racing against early cancellation.
            let mut selection = None;
            let start_result = tokio::select! {
                res = async {
                    if let Some(index) = req.code_index.clone() {
                        selection = Some(
                            index.prepare(&mut req, input.user_text, input.is_subagent).await,
                        );
                    }
                    crate::team::start(backend, req).await
                } => Some(res),
                _ = wait_cancelled(&mut cancel_rx) => None,
            };

            match start_result {
                None => {
                    final_status = TurnFinalStatus::Cancelled;
                    stop_reason = Some("cancelled".into());
                    terminal_event = Some(TurnEvent::TurnComplete {
                        stop_reason: Some("cancelled".into()),
                    });
                }
                Some(Err(err)) => {
                    if let Some(te) = err.downcast_ref::<TimeoutError>() {
                        timeout_kind = Some(te.kind);
                        timeout_source = Some(te.source.as_tag());
                    }
                    let msg = err.to_string();
                    final_status = TurnFinalStatus::Failed;
                    stop_reason = Some("error".into());
                    error_message = Some(msg.clone());
                    terminal_event = Some(TurnEvent::TurnError {
                        code: if msg.starts_with("model_policy:") {
                            "model_policy"
                        } else {
                            "adapter_error"
                        }
                        .into(),
                        message: msg,
                        retryable: false,
                    });
                }
                Some(Ok(mut handle)) => {
                    {
                        let mut slot = backend_cancel.lock().unwrap();
                        *slot = Some(handle.cancel_token());
                    }

                    if *cancel_rx.borrow() {
                        handle.cancel();
                        final_status = TurnFinalStatus::Cancelled;
                        stop_reason = Some("cancelled".into());
                        terminal_event = Some(TurnEvent::TurnComplete {
                            stop_reason: Some("cancelled".into()),
                        });
                    } else {
                        // Phase 2: stream non-terminal events; hold terminal events until persisted.
                        let mut cancel_signaled = false;
                        let mut cancel_deadline: Option<tokio::time::Instant> = None;

                        loop {
                            let next_ev = if !cancel_signaled {
                                tokio::select! {
                                    ev = handle.events.recv() => Some(ev),
                                    _ = wait_cancelled(&mut cancel_rx) => {
                                        cancel_signaled = true;
                                        handle.cancel();
                                        cancel_deadline = Some(tokio::time::Instant::now() + cancel_grace_timeout);
                                        None
                                    }
                                }
                            } else {
                                let deadline =
                                    cancel_deadline.unwrap_or_else(tokio::time::Instant::now);
                                tokio::select! {
                                    ev = handle.events.recv() => Some(ev),
                                    _ = tokio::time::sleep_until(deadline) => {
                                        handle.cancel();
                                        break;
                                    }
                                }
                            };

                            let Some(maybe_ev) = next_ev else {
                                continue;
                            };
                            let Some(ev) = maybe_ev else {
                                break;
                            };

                            match &ev {
                                TurnEvent::SessionBound {
                                    provider_session_id,
                                } => {
                                    bound_remote_id = Some(provider_session_id.clone());
                                    if resume_binding {
                                        // Record the remote session ID without claiming this
                                        // unfinished assistant turn is synced yet.
                                        let _ = db.upsert_session_binding(
                                            &session_id,
                                            &provider_id,
                                            &transport_kind,
                                            &model_id,
                                            provider_session_id,
                                            prev_synced_seq,
                                        );
                                    }
                                }
                                TurnEvent::TextDelta { text } => {
                                    content_buf.push_str(text);
                                }
                                TurnEvent::ReasoningDelta { text } => {
                                    reasoning_buf.push_str(text);
                                }
                                TurnEvent::ToolCallStart {
                                    call_id,
                                    name,
                                    args_json,
                                    is_subagent,
                                } => {
                                    let _ = db.record_tool_start(
                                        &session_id,
                                        &message_id,
                                        call_id,
                                        name,
                                        *is_subagent,
                                        args_json,
                                    );
                                }
                                TurnEvent::ToolCallResult {
                                    call_id,
                                    output,
                                    is_error,
                                    duration_ms,
                                } => {
                                    let _ = db.record_tool_result(
                                        &session_id,
                                        &message_id,
                                        call_id,
                                        output,
                                        *is_error,
                                        *duration_ms,
                                    );
                                }
                                TurnEvent::UsageReport {
                                    input,
                                    output,
                                    cache_read,
                                    cache_write,
                                    reasoning,
                                    raw_json,
                                } => {
                                    let latency = started_at.elapsed().as_millis() as u64;
                                    let _ = db.record_usage_event(
                                        &session_id,
                                        Some(&message_id),
                                        workspace_id.as_deref(),
                                        &provider_id,
                                        &model_id,
                                        usage_role,
                                        mode,
                                        *input,
                                        *output,
                                        *cache_read,
                                        *cache_write,
                                        *reasoning,
                                        Some(latency),
                                        &usage_source,
                                        raw_json.as_ref(),
                                    );
                                }
                                TurnEvent::TurnComplete { stop_reason: sr } => {
                                    if cancel_signaled || sr.as_deref() == Some("cancelled") {
                                        final_status = TurnFinalStatus::Cancelled;
                                        stop_reason = Some("cancelled".into());
                                        terminal_event = Some(TurnEvent::TurnComplete {
                                            stop_reason: Some("cancelled".into()),
                                        });
                                    } else {
                                        final_status = TurnFinalStatus::Completed;
                                        stop_reason = sr.clone();
                                        terminal_event = Some(ev);
                                    }
                                    break;
                                }
                                TurnEvent::TurnError { code, message, .. } => {
                                    if cancel_signaled {
                                        final_status = TurnFinalStatus::Cancelled;
                                        stop_reason = Some("cancelled".into());
                                        terminal_event = Some(TurnEvent::TurnComplete {
                                            stop_reason: Some("cancelled".into()),
                                        });
                                    } else {
                                        if let Some(kind) = classify_timeout_code(code, message) {
                                            timeout_kind = Some(kind);
                                            timeout_source = Some(
                                                TimeoutSource::Provider(provider_id.clone())
                                                    .as_tag(),
                                            );
                                        }
                                        final_status = TurnFinalStatus::Failed;
                                        stop_reason = Some("error".into());
                                        error_code = Some(code.clone());
                                        error_message = Some(message.clone());
                                        terminal_event = Some(ev);
                                    }
                                    break;
                                }
                                TurnEvent::ToolApprovalsChanged | TurnEvent::Warning { .. } => {}
                            }

                            let _ = events_tx
                                .send(TurnEventEnvelope {
                                    session_id: session_id.clone(),
                                    message_id: message_id.clone(),
                                    event: ev,
                                })
                                .await;
                        }

                        // Handle channel close or cancel grace timeout without a terminal event.
                        if terminal_event.is_none() {
                            if cancel_signaled || *cancel_rx.borrow() {
                                final_status = TurnFinalStatus::Cancelled;
                                stop_reason = Some("cancelled".into());
                                terminal_event = Some(TurnEvent::TurnComplete {
                                    stop_reason: Some("cancelled".into()),
                                });
                            } else {
                                let msg = "Backend stream closed before reporting turn completion"
                                    .to_string();
                                final_status = TurnFinalStatus::Failed;
                                stop_reason = Some("error".into());
                                error_message = Some(msg.clone());
                                terminal_event = Some(TurnEvent::TurnError {
                                    code: "stream_closed".into(),
                                    message: msg,
                                    retryable: false,
                                });
                            }
                        }
                    }
                }
            }

            // Phase 3: persist final state to SQLite BEFORE releasing the slot or
            // emitting the terminal event.
            let reasoning_opt = if reasoning_buf.is_empty() {
                None
            } else {
                Some(reasoning_buf.as_str())
            };

            let persist_result: Result<(), String> = (|| {
                if let Some(metrics) = selection {
                    // Measurement failures must never discard a provider response.
                    let _ = db.record_index_turn(&message_id, &metrics);
                }
                db.update_assistant_message(
                    &message_id,
                    &content_buf,
                    reasoning_opt,
                    stop_reason.as_deref(),
                )
                .map_err(|e| format!("Failed to persist assistant reply: {e}"))?;

                if final_status != TurnFinalStatus::Completed {
                    db.close_unfinished_tools(&message_id)
                        .map_err(|e| e.to_string())?;
                }
                if resume_binding && final_status == TurnFinalStatus::Completed {
                    if let Some(remote_id) = bound_remote_id.as_deref() {
                        db.upsert_session_binding(
                            &session_id,
                            &provider_id,
                            &transport_kind,
                            &model_id,
                            remote_id,
                            message_seq,
                        )
                        .map_err(|e| format!("Failed to update session binding: {e}"))?;
                    }
                }

                let db_status = if final_status == TurnFinalStatus::Failed {
                    "error"
                } else {
                    "idle"
                };
                db.set_session_status(&session_id, db_status)
                    .map_err(|e| format!("Failed to update session status: {e}"))?;
                Ok(())
            })();

            let final_event = match persist_result {
                Ok(()) => terminal_event.unwrap_or(TurnEvent::TurnComplete {
                    stop_reason: stop_reason.clone(),
                }),
                Err(persist_err) => {
                    final_status = TurnFinalStatus::Failed;
                    stop_reason = Some("error".into());
                    error_message = Some(persist_err.clone());
                    let _ = db.set_session_status(&session_id, "error");
                    TurnEvent::TurnError {
                        code: "persistence_error".into(),
                        message: persist_err,
                        retryable: false,
                    }
                }
            };

            // Release the active-turn slot before notifying callers so a follow-up turn
            // triggered immediately on TurnComplete never hits SessionBusy.
            drop(guard);

            let _ = events_tx
                .send(TurnEventEnvelope {
                    session_id: session_id.clone(),
                    message_id: message_id.clone(),
                    event: final_event,
                })
                .await;

            let tool_limit_reached = matches!(
                stop_reason.as_deref(),
                Some("tool_round_limit" | "tool_round_limit_synthesized")
            ) || error_code.as_deref() == Some("tool_round_limit");

            let _ = completion_tx.send(TurnOutcome {
                session_id,
                message_id,
                status: final_status,
                content_md: content_buf,
                reasoning_md: if reasoning_buf.is_empty() {
                    None
                } else {
                    Some(reasoning_buf)
                },
                stop_reason,
                provider_session_id: bound_remote_id,
                error_message,
                timeout_kind,
                timeout_source,
                tool_limit_reached,
            });
        });

        Ok(StartedTurn {
            session_title,
            user_message,
            assistant_message,
            events: events_rx,
            completion: completion_rx,
        })
    }

    pub fn pending_approvals(&self) -> Vec<crate::store::approvals::ToolApproval> {
        self.active_turns
            .lock()
            .unwrap()
            .values()
            .filter(|turn| !*turn.cancel_tx.borrow())
            .filter_map(|turn| turn.approvals.as_ref())
            .flat_map(|queue| queue.pending())
            .collect()
    }

    pub fn answer_approval(
        &self,
        session: &str,
        id: &str,
        decision: crate::store::approvals::Decision,
    ) -> Result<bool, String> {
        let active = self.active_turns.lock().unwrap();
        let Some(queue) = active
            .get(session)
            .filter(|turn| !*turn.cancel_tx.borrow())
            .and_then(|turn| turn.approvals.as_ref())
        else {
            return Ok(false);
        };
        queue.answer(id, decision)
    }

    /// Cancels whichever turn is currently active on `session_id`, if any.
    pub fn cancel_session(&self, session_id: &str) -> bool {
        let backend_cancel = {
            let active = self.active_turns.lock().unwrap();
            let Some(entry) = active.get(session_id) else {
                return false;
            };
            entry.cancel_tx.send_replace(true);
            entry.backend_cancel.clone()
        };
        if let Some(token) = backend_cancel.lock().unwrap().as_ref() {
            token.cancel();
        }
        true
    }

    /// Cancels only if `turn_id` matches the currently active turn for `session_id`.
    pub fn cancel_turn(&self, session_id: &str, turn_id: &str) -> bool {
        let backend_cancel = {
            let active = self.active_turns.lock().unwrap();
            let Some(entry) = active.get(session_id) else {
                return false;
            };
            if entry.turn_id != turn_id {
                return false;
            }
            entry.cancel_tx.send_replace(true);
            entry.backend_cancel.clone()
        };
        if let Some(token) = backend_cancel.lock().unwrap().as_ref() {
            token.cancel();
        }
        true
    }

    /// Returns the `message_id` (`turn_id`) of the currently active turn for `session_id`.
    pub fn active_turn_id(&self, session_id: &str) -> Option<String> {
        self.active_turns
            .lock()
            .unwrap()
            .get(session_id)
            .map(|e| e.turn_id.clone())
    }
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

fn classify_timeout_code(code: &str, message: &str) -> Option<TimeoutKind> {
    if code == "acp_inactivity_timeout" || code.ends_with("_inactivity_timeout") {
        Some(TimeoutKind::Inactivity)
    } else if code == "acp_total_timeout" || code.ends_with("_total_timeout") {
        Some(TimeoutKind::Total)
    } else if code == "timeout" || code.ends_with("_timeout") {
        if message.to_ascii_lowercase().contains("inactivity") {
            Some(TimeoutKind::Inactivity)
        } else {
            Some(TimeoutKind::Total)
        }
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BackendCapabilities, BackendFuture, BackendHealth, ModelSpec, ProviderId, TurnHandle,
    };
    use serde_json::json;
    use tokio::sync::Notify;

    type TurnScript = Box<dyn Fn(TurnRequest) -> BackendFuture<'static, TurnHandle> + Send + Sync>;

    struct MockBackend {
        id: ProviderId,
        recorded_requests: Arc<Mutex<Vec<TurnRequest>>>,
        script: TurnScript,
    }

    impl MockBackend {
        fn new<F>(id: &str, f: F) -> (Arc<Self>, Arc<Mutex<Vec<TurnRequest>>>)
        where
            F: Fn(TurnRequest) -> BackendFuture<'static, TurnHandle> + Send + Sync + 'static,
        {
            let recorded = Arc::new(Mutex::new(Vec::new()));
            let backend = Arc::new(Self {
                id: ProviderId(id.to_string()),
                recorded_requests: recorded.clone(),
                script: Box::new(f),
            });
            (backend, recorded)
        }
    }

    impl Backend for MockBackend {
        fn id(&self) -> ProviderId {
            self.id.clone()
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
                sandbox: Default::default(),
            }
        }

        fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
            Box::pin(async move {
                Ok(BackendHealth {
                    reachable: true,
                    authenticated: Some(true),
                    version: Some("mock-1.0".into()),
                    message: None,
                })
            })
        }

        fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
            Box::pin(async move { Ok(Vec::new()) })
        }

        fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
            self.recorded_requests.lock().unwrap().push(req.clone());
            (self.script)(req)
        }

        fn close_session<'a>(&'a self, _provider_session_id: &'a str) -> BackendFuture<'a, ()> {
            Box::pin(async move { Ok(()) })
        }
    }

    #[tokio::test]
    async fn code_index_context_is_scoped_transient_and_measured_across_provider_rounds() {
        let root = std::env::temp_dir().join(format!("index-turn-{}", new_id()));
        std::fs::create_dir_all(root.join("private")).unwrap();
        std::fs::write(
            root.join("tasks.rs"),
            "fn save_task() { flush_pending(); }\nfn flush_pending() {}\n// Never send this prose",
        )
        .unwrap();
        std::fs::write(
            root.join("private/secret.rs"),
            "fn private_caller() { save_task(); }",
        )
        .unwrap();
        let db = Arc::new(CockpitDb::open_in_memory().unwrap());
        let ws = db
            .upsert_workspace("tasks", root.to_str().unwrap(), None, None)
            .unwrap();
        let session = db
            .create_session(Some(&ws.id), Mode::Work, "test", None, None)
            .unwrap();
        let mut executor = TurnExecutor::new(db.clone());
        let (backend, recorded) = MockBackend::new("mock", |req| {
            Box::pin(async move {
                let (handle, tx, _) = TurnHandle::channel(8);
                if req.user_text.starts_with("Workspace code locations") {
                    for (name, args) in [
                        (
                            "CodeIndex",
                            serde_json::json!({"operation":"callers", "query":"save_task"}),
                        ),
                        (
                            "Read",
                            serde_json::json!({"file_path":"tasks.rs","limit":2}),
                        ),
                    ] {
                        let call_id = new_id();
                        tx.send(TurnEvent::ToolCallStart {
                            call_id: call_id.clone(),
                            name: name.into(),
                            args_json: args.clone(),
                            is_subagent: false,
                        })
                        .await
                        .unwrap();
                        let result = crate::tools::execute_call(name, &args, &req).await;
                        assert!(
                            !result.is_error && !result.output.contains("private_caller"),
                            "{}",
                            result.output
                        );
                        tx.send(TurnEvent::ToolCallResult {
                            call_id,
                            output: result.output,
                            is_error: false,
                            duration_ms: Some(1),
                        })
                        .await
                        .unwrap();
                    }
                }
                for input in [120, 190] {
                    tx.send(TurnEvent::UsageReport {
                        input: Some(input),
                        output: Some(1),
                        cache_read: None,
                        cache_write: None,
                        reasoning: None,
                        raw_json: None,
                    })
                    .await
                    .unwrap();
                }
                tx.send(TurnEvent::TurnComplete {
                    stop_reason: Some("stop".into()),
                })
                .await
                .unwrap();
                Ok(handle)
            })
        });
        let prompt = "Where is save_task defined?";
        for (transport, case) in [
            ("openai_compat", "selected"),
            ("chatgpt_plan", "selected"),
            ("codex_cli", "cli"),
            ("openai_compat", "chat"),
            ("openai_compat", "blocked"),
            ("openai_compat", "miss"),
            ("openai_compat", "tool_only"),
            ("openai_compat", "off"),
            ("openai_compat", "disabled"),
        ] {
            let mode = if case == "chat" {
                Mode::Chat
            } else {
                Mode::Work
            };
            let mut input = TurnInput::new(&session.id, "mock", transport, "tiny", mode, prompt);
            input.is_subagent = case == "tool_only";
            input.seed_prefix = Some("trusted instructions".into());
            input.permission_profile = Some(PermissionProfile::read_only());
            input.permission_overrides = Some(PermissionOverride {
                extra_protected_paths: vec!["private/**".into()],
                workspace_read: (case == "blocked").then_some(crate::PolicyAction::Deny),
                ..Default::default()
            });
            if case == "miss" {
                input.user_text = "Thanks for helping!".into();
            }
            executor.code_index.config.auto_context = case != "off";
            executor.code_index.config.enabled = case != "disabled";
            let original = input.user_text.clone();
            let turn = executor.start_turn(backend.clone(), input).unwrap();
            assert_eq!(turn.user_message.content_md, original);
            assert_eq!(
                turn.completion.await.unwrap().status,
                TurnFinalStatus::Completed
            );
            let requests = recorded.lock().unwrap();
            let req = requests.last().unwrap();
            assert_eq!(req.seed_prefix.as_deref(), Some("trusted instructions"));
            assert_eq!(
                req.tools.iter().any(|t| t.name == "CodeIndex"),
                !matches!(case, "cli" | "chat" | "disabled")
            );
            assert!(req
                .history
                .iter()
                .all(|h| !h.content.contains("Workspace code locations")));
            if case == "selected" {
                assert!(
                    req.user_text.contains("tasks.rs:1") && req.user_text.contains("flush_pending")
                );
                assert!(
                    !req.user_text.contains("private_caller")
                        && !req.user_text.contains("Never send this prose")
                );
                assert!(req.user_text.ends_with(prompt));
                assert!(serde_json::to_value(req)
                    .unwrap()
                    .get("code_index")
                    .is_none());
            } else {
                assert_eq!(req.user_text, original);
            }
        }
        let usage = db.index_usage(&ws.id).unwrap();
        let selected = usage.iter().find(|u| u.status == "selected").unwrap();
        assert_eq!(selected.turns, 2);
        assert_eq!(selected.reported_input_tokens, Some(620));
        assert_eq!(selected.reported_turns, 2);
        assert_eq!((selected.index_calls, selected.other_read_calls), (2, 2));
        assert!(selected.context_tokens_estimate > 0 && selected.context_tokens_estimate <= 1000);
        assert_eq!(usage.iter().map(|u| u.turns).sum::<u64>(), 7);
        for status in ["blocked", "miss", "tool_only", "off", "disabled"] {
            assert!(usage
                .iter()
                .any(|u| u.status == status && u.context_tokens_estimate == 0));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    fn setup_db_and_session() -> (Arc<CockpitDb>, String) {
        let db = Arc::new(CockpitDb::open_in_memory().unwrap());
        let sess = db
            .create_session(
                None,
                Mode::Chat,
                "New chat",
                Some("gemini"),
                Some("gemini-4-neon"),
            )
            .unwrap();
        (db, sess.id)
    }

    #[test]
    fn policy_rejects_before_reservation_messages_or_dispatch() {
        let (db, sid) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());
        let initial = db.get_session_meta(&sid).unwrap().unwrap();
        for (backend, provider, transport, model) in [
            ("codex", "claude-work", "codex_cli", "ok"),
            ("codex", "codex", "claude_cli", "ok"),
            ("claude", "codex", "codex_cli", "ok"),
            ("gemini", "gemini", "agy_acp", "claude-opus-5-5"),
            (
                "opencode",
                "opencode",
                "opencode_cli",
                "opencode-go/claude-haiku-5-5",
            ),
            ("gemini", "gemini", "agy_acp", "default"),
        ] {
            let (backend, requests) = MockBackend::new(backend, |_| panic!("unexpected dispatch"));
            let input = TurnInput::new(&sid, provider, transport, model, Mode::Chat, "Do not save");
            assert!(matches!(
                executor.start_turn(backend, input),
                Err(TurnStartError::ModelPolicy(_))
            ));
            assert!(requests.lock().unwrap().is_empty());
            assert!(executor.active_turn_id(&sid).is_none());
            assert_eq!(
                json!(db.get_session_meta(&sid).unwrap().unwrap()),
                json!(initial)
            );
        }
    }

    #[test]
    fn driver_preview_flags_only_omitted_eligible_messages() {
        let (db, id) = setup_db_and_session();
        let add = |role: &str, text: &str| {
            db.append_message(&id, role, None, None, text, "[]")
                .unwrap()
                .seq
        };
        let preview = |after| db.driver_history_preview(&id, after, i64::MAX).unwrap();
        add("handoff", "ignored");
        add("assistant", "");
        let first = add("user", "one");
        for _ in 1..MAX_HISTORY_MESSAGES {
            add("assistant", "reply");
        }
        assert!(!preview(0).1);
        let last = add("user", "next");
        assert!(preview(0).1);
        assert!(!preview(first).1);
        let exact = add("assistant", &"\u{e9}".repeat(MAX_HISTORY_CHARS));
        assert!(!preview(last).1);
        assert!(preview(first).1);
        add("user", &"x".repeat(MAX_HISTORY_CHARS + 1));
        let (history, truncated) = preview(exact);
        assert!(truncated && history.is_empty());
    }

    #[tokio::test]
    async fn openai_compat_replays_bounded_history_without_a_session_binding() {
        assert_stateless_history_replay("ollama", "openai_compat").await;
    }

    #[tokio::test]
    async fn grok_acp_uses_session_binding_without_full_history_replay() {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db);
        let (backend, recorded) = MockBackend::new("grok", |req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(4);
                if req.provider_session_id.is_none() {
                    tx.send(TurnEvent::SessionBound {
                        provider_session_id: "grok-session".into(),
                    })
                    .await
                    .unwrap();
                }
                tx.send(TurnEvent::TurnComplete { stop_reason: None })
                    .await
                    .unwrap();
                Ok(handle)
            })
        });
        for prompt in ["first prompt", "next prompt"] {
            let outcome = executor
                .start_turn(
                    backend.clone(),
                    TurnInput::new(
                        &session_id,
                        "grok",
                        "grok_acp",
                        "grok-5-beta",
                        Mode::Chat,
                        prompt,
                    ),
                )
                .unwrap()
                .completion
                .await
                .unwrap();
            assert_eq!(outcome.status, TurnFinalStatus::Completed);
            assert_eq!(outcome.provider_session_id.as_deref(), Some("grok-session"));
        }
        let requests = recorded.lock().unwrap();
        assert!(requests.iter().all(|req| req.history.is_empty()));
        assert_eq!(requests[0].provider_session_id, None);
        assert_eq!(requests[1].provider_session_id.as_deref(), Some("grok-session"));
    }

    #[tokio::test]
    async fn grok_api_replays_bounded_history_without_a_session_binding() {
        assert_stateless_history_replay("grok_api", "grok_api").await;
    }

    async fn assert_stateless_history_replay(provider_id: &str, transport: &str) {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());
        let (backend, recorded) = MockBackend::new(provider_id, |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(4);
                tx.send(TurnEvent::TurnComplete { stop_reason: None })
                    .await
                    .unwrap();
                Ok(handle)
            })
        });
        let start_turn = |prompt| {
            executor
                .start_turn(
                    backend.clone(),
                    TurnInput::new(
                        &session_id,
                        provider_id,
                        transport,
                        "model",
                        Mode::Chat,
                        prompt,
                    ),
                )
                .unwrap()
        };

        for index in 0..=MAX_HISTORY_MESSAGES {
            let role = if index % 2 == 0 { "user" } else { "assistant" };
            db.append_message(&session_id, role, None, None, &index.to_string(), "[]")
                .unwrap();
        }
        let outcome = start_turn("first prompt in test").completion.await.unwrap();
        assert_eq!(outcome.status, TurnFinalStatus::Completed);
        assert_eq!(outcome.provider_session_id, None);

        let long_message = "é".repeat(MAX_HISTORY_CHARS);
        for (role, content) in [
            ("assistant", long_message.as_str()),
            ("user", "previous prompt"),
            ("assistant", "previous reply"),
            ("assistant", ""),
            ("handoff", "handoff summary"),
        ] {
            db.append_message(&session_id, role, None, None, content, "[]")
                .unwrap();
        }
        let outcome = start_turn("new prompt").completion.await.unwrap();
        assert_eq!(outcome.status, TurnFinalStatus::Completed);
        assert_eq!(outcome.provider_session_id, None);

        let reqs = recorded.lock().unwrap();
        let count_bounded = &reqs[0].history;
        assert_eq!(count_bounded.len(), MAX_HISTORY_MESSAGES);
        assert_eq!(count_bounded[0].content, "1");
        assert_eq!(
            count_bounded.last().unwrap().content,
            MAX_HISTORY_MESSAGES.to_string()
        );
        assert_eq!(reqs[1].user_text, "new prompt");
        assert_eq!(
            reqs[1].history,
            [
                HistoryMessage {
                    role: HistoryRole::User,
                    content: "previous prompt".into()
                },
                HistoryMessage {
                    role: HistoryRole::Assistant,
                    content: "previous reply".into()
                },
            ]
        );
    }

    #[tokio::test]
    async fn turn_complete_only_emits_after_reply_and_binding_are_saved() {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());

        let (backend, _) = MockBackend::new("gemini", |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(16);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::SessionBound {
                            provider_session_id: "acp_sess_1".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::ReasoningDelta {
                            text: "Thinking...".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::ToolCallStart {
                            call_id: "tc_1".into(),
                            name: "read_file".into(),
                            args_json: json!({ "path": "README.md" }),
                            is_subagent: false,
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::ToolCallResult {
                            call_id: "tc_1".into(),
                            output: "hello".into(),
                            is_error: false,
                            duration_ms: Some(12),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TextDelta {
                            text: "Hello ".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TextDelta {
                            text: "world!".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::UsageReport {
                            input: Some(100),
                            output: Some(25),
                            cache_read: Some(40),
                            cache_write: None,
                            reasoning: Some(10),
                            raw_json: Some(json!({ "input": 100 })),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let mut started = executor
            .start_turn(
                backend,
                TurnInput::new(
                    &session_id,
                    "gemini",
                    "agy_acp",
                    "gemini-4-neon",
                    Mode::Chat,
                    "Say hi",
                ),
            )
            .unwrap();

        let mut saw_complete = false;
        while let Some(env) = started.events.recv().await {
            if let TurnEvent::TurnComplete { stop_reason } = env.event {
                assert_eq!(stop_reason.as_deref(), Some("end_turn"));
                saw_complete = true;

                // At the exact instant TurnComplete arrives, SQLite MUST already have
                // the full reply, status = idle, tools, usage, and synced binding.
                let sessions = db.list_sessions().unwrap();
                let s = sessions.iter().find(|s| s.id == session_id).unwrap();
                assert_eq!(s.status, "idle");
                let assistant = s
                    .messages
                    .iter()
                    .find(|m| m.id == started.assistant_message.id)
                    .unwrap();
                assert_eq!(assistant.content_md, "Hello world!");
                assert_eq!(assistant.reasoning_md.as_deref(), Some("Thinking..."));
                assert_eq!(assistant.stop_reason.as_deref(), Some("end_turn"));
                assert_eq!(assistant.tool_invocations.len(), 1);
                assert_eq!(
                    assistant.tool_invocations[0].result_text.as_deref(),
                    Some("hello")
                );
                assert_eq!(assistant.usage.as_ref().unwrap().input_tokens, Some(100));

                let binding = db
                    .get_active_binding(&session_id, "gemini", "agy_acp", "gemini-4-neon")
                    .unwrap()
                    .unwrap();
                assert_eq!(binding.provider_session_id, "acp_sess_1");
                assert_eq!(binding.last_synced_msg_seq, started.assistant_message.seq);
                assert!(executor.active_turn_id(&session_id).is_none());
            }
        }
        assert!(saw_complete);

        let outcome = started.completion.await.unwrap();
        assert_eq!(outcome.status, TurnFinalStatus::Completed);
        assert_eq!(outcome.content_md, "Hello world!");
        assert_eq!(outcome.provider_session_id.as_deref(), Some("acp_sess_1"));
    }

    #[tokio::test]
    async fn persistence_failure_converts_turn_complete_into_turn_error() {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());

        let (backend, _) = MockBackend::new("gemini", |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::TextDelta {
                            text: "Unsaved reply".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        // Install a SQLite trigger that aborts updates to `messages`, simulating a write failure.
        db.exec_batch_for_test(
            "CREATE TRIGGER fail_msg_update BEFORE UPDATE ON messages
             BEGIN SELECT RAISE(ABORT, 'simulated disk full'); END;",
        )
        .unwrap();

        let mut started = executor
            .start_turn(
                backend,
                TurnInput::new(
                    &session_id,
                    "gemini",
                    "agy_acp",
                    "gemini-4-neon",
                    Mode::Chat,
                    "Hi",
                ),
            )
            .unwrap();

        let mut events = Vec::new();
        while let Some(env) = started.events.recv().await {
            events.push(env.event);
        }

        assert!(
            !events
                .iter()
                .any(|e| matches!(e, TurnEvent::TurnComplete { .. })),
            "TurnComplete must never be emitted when DB persistence fails"
        );
        assert!(matches!(
            events.last(),
            Some(TurnEvent::TurnError { code, message, .. })
                if code == "persistence_error" && message.contains("simulated disk full")
        ));

        let outcome = started.completion.await.unwrap();
        assert_eq!(outcome.status, TurnFinalStatus::Failed);
        assert_eq!(
            db.get_session_meta(&session_id).unwrap().unwrap().status,
            "error"
        );
    }

    #[tokio::test]
    async fn cancel_during_backend_startup_stops_turn_cleanly() {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());
        let startup_entered = Arc::new(Notify::new());
        let release_startup = Arc::new(Notify::new());

        let entered = startup_entered.clone();
        let release = release_startup.clone();
        let (backend, _) = MockBackend::new("gemini", move |_req| {
            let entered = entered.clone();
            let release = release.clone();
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                let (handle, _tx, _cancel_rx) = TurnHandle::channel(4);
                Ok(handle)
            })
        });

        let mut started = executor
            .start_turn(
                backend,
                TurnInput::new(
                    &session_id,
                    "gemini",
                    "agy_acp",
                    "gemini-4-neon",
                    Mode::Chat,
                    "Wait",
                ),
            )
            .unwrap();

        startup_entered.notified().await;
        assert!(executor.cancel_session(&session_id));

        let mut terminal = None;
        while let Some(env) = started.events.recv().await {
            if matches!(
                env.event,
                TurnEvent::TurnComplete { .. } | TurnEvent::TurnError { .. }
            ) {
                terminal = Some(env.event);
            }
        }
        assert_eq!(
            terminal,
            Some(TurnEvent::TurnComplete {
                stop_reason: Some("cancelled".into())
            })
        );

        let outcome = started.completion.await.unwrap();
        assert_eq!(outcome.status, TurnFinalStatus::Cancelled);
        assert_eq!(
            db.get_session_meta(&session_id).unwrap().unwrap().status,
            "idle"
        );
        assert!(executor.active_turn_id(&session_id).is_none());
    }

    #[tokio::test]
    async fn cancel_is_scoped_to_turn_and_old_cleanup_never_clobbers_new_turn() {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());

        let turn_ready = Arc::new(Notify::new());
        let ready = turn_ready.clone();
        let (backend, _) = MockBackend::new("codex", move |_req| {
            let ready = ready.clone();
            Box::pin(async move {
                let (handle, tx, mut cancel_rx) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::TextDelta {
                            text: "working".into(),
                        })
                        .await;
                    ready.notify_one();
                    while cancel_rx.changed().await.is_ok() {
                        if *cancel_rx.borrow() {
                            let _ = tx
                                .send(TurnEvent::TurnComplete {
                                    stop_reason: Some("cancelled".into()),
                                })
                                .await;
                            return;
                        }
                    }
                });
                Ok(handle)
            })
        });

        let started1 = executor
            .start_turn(
                backend.clone(),
                TurnInput::new(
                    &session_id,
                    "codex",
                    "codex_cli",
                    "gpt-5.3-codex",
                    Mode::Work,
                    "One",
                ),
            )
            .unwrap();
        turn_ready.notified().await;

        // Wrong turn_id must NOT cancel Turn 1.
        assert!(!executor.cancel_turn(&session_id, "wrong-turn-id"));
        assert_eq!(
            executor.active_turn_id(&session_id).as_deref(),
            Some(started1.assistant_message.id.as_str())
        );

        // Matching turn_id cancels Turn 1 cleanly.
        assert!(executor.cancel_turn(&session_id, &started1.assistant_message.id));
        let outcome1 = started1.completion.await.unwrap();
        assert_eq!(outcome1.status, TurnFinalStatus::Cancelled);

        // Start Turn 2 and verify a stale guard from Turn 1 cannot evict Turn 2.
        let started2 = executor
            .start_turn(
                backend,
                TurnInput::new(
                    &session_id,
                    "codex",
                    "codex_cli",
                    "gpt-5.3-codex",
                    Mode::Work,
                    "Two",
                ),
            )
            .unwrap();
        turn_ready.notified().await;

        let stale_guard = ActiveTurnGuard {
            active_turns: executor.active_turns.clone(),
            session_id: session_id.clone(),
            turn_id: started1.assistant_message.id.clone(),
        };
        drop(stale_guard);

        assert_eq!(
            executor.active_turn_id(&session_id).as_deref(),
            Some(started2.assistant_message.id.as_str())
        );
        assert!(executor.cancel_turn(&session_id, &started2.assistant_message.id));
        let outcome2 = started2.completion.await.unwrap();
        assert_eq!(outcome2.status, TurnFinalStatus::Cancelled);
    }

    #[tokio::test]
    async fn concurrent_turn_on_same_session_returns_session_busy() {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());
        let gate = Arc::new(Notify::new());
        let gate_clone = gate.clone();

        let (backend, _) = MockBackend::new("gemini", move |_req| {
            let gate = gate_clone.clone();
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(4);
                tokio::spawn(async move {
                    gate.notified().await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let started = executor
            .start_turn(
                backend.clone(),
                TurnInput::new(
                    &session_id,
                    "gemini",
                    "agy_acp",
                    "gemini-4-neon",
                    Mode::Chat,
                    "First",
                ),
            )
            .unwrap();

        let err = executor
            .start_turn(
                backend,
                TurnInput::new(
                    &session_id,
                    "gemini",
                    "agy_acp",
                    "gemini-4-neon",
                    Mode::Chat,
                    "Second",
                ),
            )
            .err()
            .expect("second concurrent turn must fail");
        assert_eq!(err, TurnStartError::SessionBusy(session_id.clone()));

        // Ensure no stray messages were created for the rejected second turn.
        assert_eq!(
            db.get_session_meta(&session_id)
                .unwrap()
                .unwrap()
                .message_count,
            2
        );

        gate.notify_one();
        assert_eq!(
            started.completion.await.unwrap().status,
            TurnFinalStatus::Completed
        );
    }

    #[tokio::test]
    async fn failed_turn_preserves_previous_last_synced_msg_seq() {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());

        let (ok_backend, _) = MockBackend::new("codex", |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::SessionBound {
                            provider_session_id: "thread_1".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TextDelta {
                            text: "Done".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("completed".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let t1 = executor
            .start_turn(
                ok_backend,
                TurnInput::new(
                    &session_id,
                    "codex",
                    "codex_cli",
                    "gpt-5.3-codex",
                    Mode::Chat,
                    "T1",
                ),
            )
            .unwrap();
        assert_eq!(
            t1.completion.await.unwrap().status,
            TurnFinalStatus::Completed
        );
        assert_eq!(t1.assistant_message.seq, 2);

        let (fail_backend, _) = MockBackend::new("codex", |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::SessionBound {
                            provider_session_id: "thread_1".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TurnError {
                            code: "rate_limited".into(),
                            message: "429".into(),
                            retryable: true,
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let t2 = executor
            .start_turn(
                fail_backend,
                TurnInput::new(
                    &session_id,
                    "codex",
                    "codex_cli",
                    "gpt-5.3-codex",
                    Mode::Chat,
                    "T2",
                ),
            )
            .unwrap();
        let outcome2 = t2.completion.await.unwrap();
        assert_eq!(outcome2.status, TurnFinalStatus::Failed);
        assert_eq!(outcome2.stop_reason.as_deref(), Some("error"));

        assert_eq!(
            db.get_session_meta(&session_id).unwrap().unwrap().status,
            "error"
        );
        let binding = db
            .get_active_binding(&session_id, "codex", "codex_cli", "gpt-5.3-codex")
            .unwrap()
            .unwrap();
        assert_eq!(
            binding.last_synced_msg_seq, 2,
            "failed turn must not advance last_synced_msg_seq"
        );
    }

    #[tokio::test]
    async fn stream_eof_without_terminal_event_emits_turn_error() {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());

        let (backend, _) = MockBackend::new("opencode", |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(4);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::TextDelta {
                            text: "partial".into(),
                        })
                        .await;
                    drop(tx);
                });
                Ok(handle)
            })
        });

        let mut started = executor
            .start_turn(
                backend,
                TurnInput::new(
                    &session_id,
                    "opencode",
                    "opencode_cli",
                    "glm-5p3",
                    Mode::Chat,
                    "Go",
                ),
            )
            .unwrap();

        let mut last_event = None;
        while let Some(env) = started.events.recv().await {
            last_event = Some(env.event);
        }
        assert!(matches!(
            last_event,
            Some(TurnEvent::TurnError { code, .. }) if code == "stream_closed"
        ));

        let outcome = started.completion.await.unwrap();
        assert_eq!(outcome.status, TurnFinalStatus::Failed);
        assert_eq!(outcome.content_md, "partial");
        assert_eq!(
            db.get_session_meta(&session_id).unwrap().unwrap().status,
            "error"
        );
    }

    #[tokio::test]
    async fn fresh_context_turn_skips_resume_and_leaves_driver_binding_intact() {
        let (db, session_id) = setup_db_and_session();
        db.upsert_session_binding(
            &session_id,
            "gemini",
            "agy_acp",
            "gemini-4-neon",
            "warm_driver_sid",
            2,
        )
        .unwrap();

        let executor = TurnExecutor::new(db.clone());
        let (backend, recorded) = MockBackend::new("gemini", |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::SessionBound {
                            provider_session_id: "ephemeral_review_sid".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TextDelta {
                            text: "LGTM".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let mut input = TurnInput::new(
            &session_id,
            "gemini",
            "agy_acp",
            "gemini-4-neon",
            Mode::Work,
            "Review diff",
        );
        input.seed_prefix = Some("You are an independent reviewer.".into());
        input.resume_binding = false;

        let started = executor.start_turn(backend, input).unwrap();
        let outcome = started.completion.await.unwrap();
        assert_eq!(outcome.status, TurnFinalStatus::Completed);
        assert_eq!(
            outcome.provider_session_id.as_deref(),
            Some("ephemeral_review_sid")
        );

        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].provider_session_id, None);
        assert_eq!(
            reqs[0].seed_prefix.as_deref(),
            Some("You are an independent reviewer.")
        );

        // Existing driver binding must remain untouched.
        let binding = db
            .get_active_binding(&session_id, "gemini", "agy_acp", "gemini-4-neon")
            .unwrap()
            .unwrap();
        assert_eq!(binding.provider_session_id, "warm_driver_sid");
        assert_eq!(binding.last_synced_msg_seq, 2);
    }

    #[tokio::test]
    async fn auto_title_truncates_utf8_and_recover_interrupted_sessions_cleans_stale_streaming() {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());

        let (backend, _) = MockBackend::new("gemini", |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(4);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let long_prompt = "é".repeat(60);
        let started = executor
            .start_turn(
                backend,
                TurnInput::new(
                    &session_id,
                    "gemini",
                    "agy_acp",
                    "gemini-4-neon",
                    Mode::Chat,
                    long_prompt,
                ),
            )
            .unwrap();
        assert_eq!(started.session_title, format!("{}…", "é".repeat(54)));
        let _ = started.completion.await.unwrap();

        // Simulate an app crash leaving a session stuck in streaming with an unfinished reply.
        db.set_session_status(&session_id, "streaming").unwrap();
        let dangling = db
            .append_message(
                &session_id,
                "assistant",
                Some("gemini"),
                Some("gemini-4-neon"),
                "half",
                "[]",
            )
            .unwrap();
        assert_eq!(db.recover_interrupted_sessions().unwrap(), 1);

        let sessions = db.list_sessions().unwrap();
        let s = sessions.iter().find(|s| s.id == session_id).unwrap();
        assert_eq!(s.status, "idle");
        let recovered_msg = s.messages.iter().find(|m| m.id == dangling.id).unwrap();
        assert_eq!(recovered_msg.stop_reason.as_deref(), Some("interrupted"));
    }

    #[tokio::test]
    async fn work_readonly_step_passes_sandbox_and_explicit_remote_id_without_touching_binding() {
        let db = Arc::new(CockpitDb::open_in_memory().unwrap());
        let tmp_ws = std::env::temp_dir().join(format!("cockpit-ws-{}", new_id()));
        std::fs::create_dir_all(&tmp_ws).unwrap();
        let ws = db
            .upsert_workspace(
                "demo",
                &tmp_ws.display().to_string(),
                Some("codex"),
                Some("gpt-5.3-codex"),
            )
            .unwrap();
        let sess = db
            .create_session(
                Some(&ws.id),
                Mode::Work,
                "Work",
                Some("codex"),
                Some("gpt-5.3-codex"),
            )
            .unwrap();
        db.upsert_session_binding(
            &sess.id,
            "codex",
            "codex_cli",
            "gpt-5.3-codex",
            "write_sid",
            2,
        )
        .unwrap();

        let executor = TurnExecutor::new(db.clone());
        let (backend, recorded) = MockBackend::new("codex", |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(4);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::SessionBound {
                            provider_session_id: "plan_ro_sid".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let mut input = TurnInput::new(
            &sess.id,
            "codex",
            "codex_cli",
            "gpt-5.3-codex",
            Mode::Work,
            "Revise plan",
        );
        input.sandbox_policy = Some(SandboxPolicy::ReadOnly);
        input.resume_binding = false;
        input.explicit_provider_session_id = Some("plan_ro_sid".into());

        let started = executor.start_turn(backend, input).unwrap();
        let outcome = started.completion.await.unwrap();
        assert_eq!(outcome.status, TurnFinalStatus::Completed);
        assert_eq!(outcome.provider_session_id.as_deref(), Some("plan_ro_sid"));

        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs[0].mode, Mode::Work);
        assert_eq!(reqs[0].sandbox_policy, Some(SandboxPolicy::ReadOnly));
        assert_eq!(reqs[0].workspace_root.as_ref(), Some(&tmp_ws));
        assert_eq!(reqs[0].provider_session_id.as_deref(), Some("plan_ro_sid"));

        let binding = db
            .get_active_binding(&sess.id, "codex", "codex_cli", "gpt-5.3-codex")
            .unwrap()
            .unwrap();
        assert_eq!(binding.provider_session_id, "write_sid");
        let _ = std::fs::remove_dir_all(&tmp_ws);
    }

    #[tokio::test]
    async fn timeout_preserves_partial_output_reasoning_usage_and_populates_outcome_metadata() {
        let (db, session_id) = setup_db_and_session();
        let executor = TurnExecutor::new(db.clone());

        let (backend, _) = MockBackend::new("gemini", |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::ReasoningDelta {
                            text: "Partial reasoning...".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TextDelta {
                            text: "Partial answer".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::UsageReport {
                            input: Some(50),
                            output: Some(12),
                            cache_read: None,
                            cache_write: None,
                            reasoning: Some(8),
                            raw_json: None,
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TurnError {
                            code: "acp_inactivity_timeout".into(),
                            message: "provider 'gemini' timed out after 181s (inactivity timeout, limit 180s)".into(),
                            retryable: false,
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let started = executor
            .start_turn(
                backend,
                TurnInput::new(
                    &session_id,
                    "gemini",
                    "agy_acp",
                    "gemini-4-neon",
                    Mode::Work,
                    "Run task",
                ),
            )
            .unwrap();

        let outcome = started.completion.await.unwrap();
        assert_eq!(outcome.status, TurnFinalStatus::Failed);
        assert_eq!(outcome.content_md, "Partial answer");
        assert_eq!(
            outcome.reasoning_md.as_deref(),
            Some("Partial reasoning...")
        );
        assert_eq!(outcome.timeout_kind, Some(TimeoutKind::Inactivity));
        assert_eq!(outcome.timeout_source.as_deref(), Some("provider:gemini"));

        let sessions = db.list_sessions().unwrap();
        let s = sessions.iter().find(|s| s.id == session_id).unwrap();
        let msg = s
            .messages
            .iter()
            .find(|m| m.id == outcome.message_id)
            .unwrap();
        assert_eq!(msg.content_md, "Partial answer");
        assert_eq!(msg.reasoning_md.as_deref(), Some("Partial reasoning..."));
        assert_eq!(msg.usage.as_ref().unwrap().input_tokens, Some(50));
        assert_eq!(msg.usage.as_ref().unwrap().output_tokens, Some(12));
    }

    #[tokio::test]
    async fn turn_input_forwards_orchestration_fields_and_loads_session_permission_overrides() {
        let (db, session_id) = setup_db_and_session();
        let ovr = PermissionOverride {
            extra_allowed_commands: vec!["just check".into()],
            ..Default::default()
        };
        db.set_session_permission_override(&session_id, Some("workspace_edit_supervised"), &ovr)
            .unwrap();

        let executor = TurnExecutor::new(db.clone());
        let (backend, recorded) = MockBackend::new("gemini", |_req| {
            Box::pin(async move {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(4);
                tx.send(TurnEvent::TurnComplete { stop_reason: None })
                    .await
                    .unwrap();
                Ok(handle)
            })
        });

        let mut input = TurnInput::new(
            &session_id,
            "gemini",
            "agy_acp",
            "gemini-4-neon",
            Mode::Work,
            "Go",
        );
        input.timeouts = Some(DeadlineConfig::new(Some(42), Some(120)));
        input.milestone_id = Some("ms_1".into());
        input.delegation_id = Some("del_1".into());
        input.delegation_depth = 2;

        let outcome = executor
            .start_turn(backend, input)
            .unwrap()
            .completion
            .await
            .unwrap();
        assert_eq!(outcome.status, TurnFinalStatus::Completed);

        let reqs = recorded.lock().unwrap();
        assert_eq!(
            reqs[0].timeouts,
            Some(DeadlineConfig::new(Some(42), Some(120)))
        );
        assert_eq!(
            reqs[0].permission_profile.as_ref().map(|p| p.name.as_str()),
            Some("workspace_edit_supervised")
        );
        assert_eq!(reqs[0].permission_overrides.as_ref(), Some(&ovr));
        assert_eq!(reqs[0].milestone_id.as_deref(), Some("ms_1"));
        assert_eq!(reqs[0].delegation_id.as_deref(), Some("del_1"));
        assert_eq!(reqs[0].delegation_depth, 2);
    }
}
