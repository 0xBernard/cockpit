//! Deterministic supervised workflow runner (`PipelineRunner`) built atop `TurnExecutor`.
//!
//! Keeps skills as plain read-only Markdown files while enforcing step order, per-step
//! `SandboxPolicy` (`ReadOnly` vs `WorkspaceWrite`), `$COCKPIT_RUN_DIR` artifacts,
//! stdout-validated output schemas, `script` & `count` primitives, four typed human
//! decision gates, opt-in `[trigger]` polling, and honest crash recovery in SQLite.

mod approval;
pub mod artifacts;
mod checks;
pub(crate) mod diagnostics;
pub mod gates;
mod prompt;
mod runner;
mod schema;
mod skills;
#[cfg(test)]
mod tests;
pub mod triggers;

pub use approval::PlanApproval;
pub use artifacts::{
    extract_and_validate_output, resolve_run_artifact_path, run_dir_for, step_attempt_dir,
    step_latest_dir, validate_json_schema, validate_safe_rel_path, verify_required_artifacts,
};
pub use checks::{detect_workspace_check_command, tail_biased_truncate, truncate_utf8_prefix};
pub use gates::{
    build_gate_payload, validate_gate_answer, write_decision_json, GateAnswer, GateDraftAnswer,
    GateEditDraft, GateImage, GateLink, GatePayload, GatePickOption, GateTriageAnswer,
    GateTriageItem,
};
pub(crate) use runner::LocalWorkflow;
pub use runner::PipelineRunner;
pub use schema::{
    default_workflows_dir, find_standalone_trigger_file, find_workflow_file, load_triggers,
    load_workflows, load_workspace_workflows, validate_workflow_id, workspace_workflows_dir,
    write_toml_atomic, CountFilter, FailureHookDef, GateForm, GateSkipCondition,
    LaunchRequirements, ModelTier, OutputSchema, OutputSpec, ResolvedTriggerDef, ReviewFallback,
    StandaloneTriggerDef, TriggerDef, WorkflowDefinition, WorkflowStepDef, WorkflowStepSummary,
    WorkflowSummary, WorkflowValidationIssue,
};
pub use skills::{discover_skills, SkillSummary};
pub use triggers::{
    evaluate_trigger_tick, parse_trigger_stdout, TriggerEventItem, TriggerSummary,
    TriggerTickOutcome,
};

use crate::{
    store::{MessageRecord, SessionRecord, WorkflowRunRecord, WorkflowStepRunRecord},
    worktree::WorktreeRunOverride,
    TurnEventEnvelope,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
};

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
    /// A workspace-scoped launch created this session. Sent before the first run event.
    SessionCreated {
        session: SessionRecord,
    },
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
    /// If set by the editor, fail when a local override appears or disappears before launch.
    pub expected_scope: Option<String>,
    /// SHA-256 advertised for a definition with a mandatory, read-only planning phase.
    pub expected_definition_sha256: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    /// When true, every skill step in the workflow is locked to `provider_id` and resolves
    /// its model via `[providers.<provider_id>.tiers]` (falling back to `model_id`).
    pub lock_provider: bool,
    /// Optional provider IDs keyed by role names declared on skill steps.
    pub provider_roles: BTreeMap<String, String>,
    pub user_goal: String,
    /// Optional pre-approved Markdown plan persisted on the run at start time.
    pub approved_plan_md: Option<String>,
    /// Optional caller-supplied idempotency key preventing duplicate runs on retry.
    pub idempotency_key: Option<String>,
    pub reasoning_effort: Option<String>,
    /// Applies to Codex steps, irrespective of the launch provider.
    pub codex_fast_until: Option<crate::CodexFastUntil>,
    /// Explicit Standard when no Fast window is set. Otherwise inherit host preferences.
    pub codex_standard_speed: bool,
    /// Per-step verification command overrides keyed by `check` step ID.
    pub check_commands: HashMap<String, String>,
    /// Optional `check` step IDs to skip for this run.
    pub skip_checks: Vec<String>,
    /// Optional trigger deduplication key persisted on `workflow_runs.trigger_dedupe_key`.
    pub trigger_dedupe_key: Option<String>,
    /// Optional JSON payload written to `<run_dir>/trigger.json` at run start.
    pub trigger_payload_json: Option<String>,
    /// Optional per-run git worktree override (merges over workflow `[worktree]` and global defaults).
    pub worktree: Option<WorktreeRunOverride>,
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
    UnknownRequiresConfirmation {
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
            Self::GateConflict { message, .. }
            | Self::UnknownRequiresConfirmation { message, .. } => write!(f, "{message}"),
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
    SchemaValidationFailed {
        file: String,
        schema: String,
        error: String,
    },
    RequiredArtifactsMissing {
        error: String,
    },
    CountRuleFailed {
        step_title: String,
        matched_count: usize,
        max_count: usize,
        items_json: String,
    },
}
