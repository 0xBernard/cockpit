//! Cockpit core engine: typed backend contracts, CLI adapters, SQLite persistence,
//! turn execution, wire-format parsers, configuration loader, and provider quota normalization.
pub mod adapters;
pub mod backend;
pub mod config;
pub mod memory;
pub mod migrations;
pub mod parsers;
pub mod quota;
pub mod store;
pub mod turn;
pub mod workflow;

pub use adapters::BackendRegistry;
pub use backend::*;
pub use memory::{
    assemble_workspace_context, delete_wiki_page, discover_instructions, inspect_workspace,
    list_wiki_pages, save_global_instruction, save_wiki_page, GitFileChange, InstructionDoc,
    WikiPage, WorkspaceSnapshot,
};
pub use quota::{BillingMode, ProviderQuota, QuotaStatus, QuotaWindow, QuotaWindowKind};
pub use store::CockpitDb;
pub use turn::{
    StartedTurn, TurnEventEnvelope, TurnExecutor, TurnFinalStatus, TurnInput, TurnOutcome,
    TurnStartError,
};
pub use workflow::{
    discover_skills, GateDecision, PipelineRunner, SkillSummary, StartWorkflowRequest,
    WorkflowDefinition, WorkflowError, WorkflowEvent, WorkflowEventSink, WorkflowStepDef,
    WorkflowStepSummary, WorkflowSummary,
};
