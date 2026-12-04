//! Linear supervised skill-chain runner (`PipelineRunner`) built atop `TurnExecutor`.
//!
//! Keeps skills as plain read-only Markdown files while enforcing step order, per-step
//! `SandboxPolicy` (`ReadOnly` vs `WorkspaceWrite`), deterministic shell `check` exit codes,
//! bounded auto-fix retries, and crash-durable human decision gates in SQLite.

mod checks;
mod prompt;
mod runner;
mod schema;
mod skills;
#[cfg(test)]
mod tests;

pub use checks::{detect_workspace_check_command, tail_biased_truncate, truncate_utf8_prefix};
pub use runner::PipelineRunner;
pub use schema::{
    default_workflows_dir, load_workflows, WorkflowDefinition, WorkflowStepDef,
    WorkflowStepSummary, WorkflowSummary,
};
pub use skills::{discover_skills, SkillSummary};

use crate::{
    store::{MessageRecord, WorkflowRunRecord, WorkflowStepRunRecord},
    TurnEventEnvelope,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fmt};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum GateDecision {
    Approve {
        #[serde(default)]
        note: Option<String>,
    },
    Revise {
        note: String,
    },
    Abort {
        #[serde(default)]
        note: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkflowEvent {
    StepTurnStarted {
        run: WorkflowRunRecord,
        step: WorkflowStepRunRecord,
        session_title: String,
        user_message: MessageRecord,
        assistant_message: MessageRecord,
    },
    RunUpdated {
        run: WorkflowRunRecord,
    },
    GateAwaitingDecision {
        run: WorkflowRunRecord,
        gate: WorkflowStepRunRecord,
    },
    CheckCompleted {
        run: WorkflowRunRecord,
        step: WorkflowStepRunRecord,
    },
}

/// UI-agnostic event sink notified strictly *after* SQLite writes commit and
/// with `StepTurnStarted` guaranteed before any `TurnEventEnvelope` for that step.
pub trait WorkflowEventSink: Send + Sync {
    fn on_workflow_event(&self, event: WorkflowEvent);
    fn on_turn_event(&self, envelope: TurnEventEnvelope);
}

pub(crate) struct NoopEventSink;
impl WorkflowEventSink for NoopEventSink {
    fn on_workflow_event(&self, _event: WorkflowEvent) {}
    fn on_turn_event(&self, _envelope: TurnEventEnvelope) {}
}

#[derive(Clone, Debug, Default)]
pub struct StartWorkflowRequest {
    pub session_id: String,
    /// Required when `session_id` is empty (autonomous/headless run auto-creates a Work session).
    pub workspace_id: Option<String>,
    pub workflow_id: String,
    pub provider_id: String,
    pub model_id: String,
    pub user_goal: String,
    /// Optional pre-approved Markdown plan persisted on the run at start time.
    pub approved_plan_md: Option<String>,
    /// Optional caller-supplied idempotency key preventing duplicate runs on retry.
    pub idempotency_key: Option<String>,
    pub reasoning_effort: Option<String>,
    /// Per-step verification command overrides keyed by `check` step ID.
    pub check_commands: HashMap<String, String>,
    /// Optional `check` step IDs to skip for this run.
    pub skip_checks: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct StartRunResult {
    pub run: WorkflowRunRecord,
    pub replayed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkflowError {
    NotFound(String),
    SessionNotFound(String),
    WorkModeRequired(String),
    SessionBusy(String),
    InvalidDefinition(String),
    InvalidState(String),
    InvalidGateAnswer(String),
    GateConflict {
        message: String,
        current_run: Box<WorkflowRunRecord>,
    },
    IdempotencyConflict(String),
    ProviderUnavailable(String),
    Storage(String),
}

impl fmt::Display for WorkflowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(msg)
            | Self::SessionNotFound(msg)
            | Self::WorkModeRequired(msg)
            | Self::SessionBusy(msg)
            | Self::InvalidDefinition(msg)
            | Self::InvalidState(msg)
            | Self::InvalidGateAnswer(msg)
            | Self::IdempotencyConflict(msg)
            | Self::ProviderUnavailable(msg)
            | Self::Storage(msg) => write!(f, "{msg}"),
            Self::GateConflict { message, .. } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for WorkflowError {}

#[derive(Clone, Debug)]
pub(crate) enum StepFeedback {
    None,
    HumanRevision {
        note: String,
        prior_check_output: Option<String>,
    },
    AutoFixCheck {
        check_title: String,
        command: String,
        exit_code: Option<i32>,
        output: String,
    },
}
