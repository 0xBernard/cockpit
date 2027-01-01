//! Cockpit core engine: typed backend contracts, CLI adapters, SQLite persistence,
//! turn execution, wire-format parsers, configuration loader, and provider quota normalization.
pub mod accounting;
pub mod adapters;
pub mod backend;
pub mod budget;
pub mod config;
pub mod delegation;
pub mod memory;
pub mod migrations;
pub mod model_policy;
pub mod parsers;
pub mod permissions;
pub mod plan_run;
pub mod quota;
pub mod store;
pub mod role_bridge;
pub mod team;
pub mod timeouts;
pub mod tools;
pub mod turn;
pub mod workflow;
pub mod worktree;
pub mod xai_oauth;

pub use adapters::BackendRegistry;
pub use backend::*;
pub use config::{
    default_data_dir, expand_env_value, resolve_workspace_env, validate_env_map,
    BudgetDefaultsConfig, ContinuationDefaultsConfig, DaemonConfig, ResolvedToolLimit,
    ToolLimitBehavior, ToolLimitPolicy, ToolLimitsConfig, WebhookConfig,
    WorkspaceDefaultsConfig, WorkspaceOverrideConfig, WorktreeCleanupPolicy, WorktreesConfig,
};
pub use permissions::{
    ActionRequest, EvalOutcome, PermissionOverride, PermissionProfile, PolicyAction,
    SandboxCapabilities,
};
pub use timeouts::{
    ActivityWatchdog, DeadlineConfig, TimeoutError, TimeoutKind, TimeoutSource, TimeoutsConfig,
};
pub use memory::{
    assemble_workspace_context, delete_wiki_page, discover_instructions, inspect_workspace,
    list_wiki_pages, save_global_instruction, save_wiki_page, GitFileChange, InstructionDoc,
    WikiPage, WorkspaceSnapshot,
};
pub use quota::{BillingMode, ProviderQuota, QuotaStatus, QuotaWindow, QuotaWindowKind};
pub use store::{CockpitDb, OpenGateRecord, TriggerStateRecord, WorktreeEntryRecord};
pub use turn::{
    StartedTurn, TurnEventEnvelope, TurnExecutor, TurnFinalStatus, TurnInput, TurnOutcome,
    TurnStartError,
};
pub use workflow::{
    discover_skills, find_standalone_trigger_file, find_workflow_file, load_workspace_workflows,
    resolve_run_artifact_path, validate_workflow_id, workspace_workflows_dir, write_toml_atomic,
    CountFilter, FailureHookDef, GateAnswer, GateDecision, GateDraftAnswer, GateEditDraft,
    GateForm, GateImage, GateLink, GatePayload, GatePickOption, GateSkipCondition,
    GateTriageAnswer, GateTriageItem, OutputSchema, OutputSpec, PipelineRunner, ResolvedTriggerDef,
    SkillSummary, StandaloneTriggerDef, StartRunResult, StartWorkflowRequest, TriggerDef,
    TriggerSummary, TriggerTickOutcome, WorkflowDefinition, WorkflowError, WorkflowEvent,
    WorkflowEventSink, WorkflowStepDef, WorkflowStepSummary, WorkflowSummary,
    WorkflowValidationIssue,
};
pub use worktree::{
    is_worktree_dirty, resolve_git_toplevel, ProvisionedWorktree, ResolvedWorktreePlan,
    SessionWorktreeRequest, WorktreeCleanupOptions, WorktreeCleanupOutcome, WorktreeError,
    WorktreeManager, WorktreeOrphanRecord, WorktreePruneSummary, WorktreeRunOverride, WorktreeSpec,
    WorktreeStatusView,
};

pub mod review;

pub use accounting::{
    export_milestone_usage_csv, export_milestone_usage_json, AttemptStatus, MilestoneBillingMode,
    MilestoneRecord, MilestoneStatus, MilestoneUsageEntryRecord, MilestoneUsageFilter,
    MilestoneUsageReport, MilestoneUsageTotals, NewMilestoneUsageEntry, RoleModelBreakdownRow,
    UsageBucketRow,
};
pub use budget::{
    BudgetExtensionRecord, BudgetExtensionStatus, BudgetReservationOutcome, BudgetSummary,
    MilestoneBudgetInput, MilestoneBudgetRecord, UnavailableTelemetryPolicy,
};
pub use delegation::{
    ContinuationDecision, ContinuationPolicyInput, ContinuationPolicyRecord, DelegationCompletion,
    DelegationFilter, DelegationKind, DelegationRecord, DelegationStatus, NewDelegation,
};
