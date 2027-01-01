use crate::{
    auth::{require_bearer_auth, AuthToken},
    provider_probes::ReadMode,
    webhooks::{
        open_gate_envelope_from_record, open_gate_envelope_from_run, DaemonBroadcastEvent,
        NotificationEvent, NotificationKind, NotificationSeverity, OpenGateEnvelope,
    },
    DaemonState,
};
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderName, Method, StatusCode},
    middleware,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{delete, get, patch, post, put},
    Json, Router,
};
use cockpit_core::model_policy;
use cockpit_core::{
    accounting::{
        export_milestone_usage_csv, export_milestone_usage_json, AttemptStatus,
        MilestoneBillingMode, MilestoneUsageFilter, NewMilestoneUsageEntry,
    },
    budget::{BudgetReservationOutcome, MilestoneBudgetInput},
    config::{
        is_builtin_provider, resolve_workspace_env, validate_env_map, BudgetDefaultsConfig,
        Config, ContinuationDefaultsConfig, ProviderConfig, ToolLimitPolicy, ToolLimitsConfig,
        WorkspaceOverrideConfig,
    },
    delegation::{
        ContinuationDecision, ContinuationPolicyInput, ContinuationPolicyRecord,
        DelegationCompletion, DelegationFilter, DelegationKind, DelegationRecord,
        DelegationStatus, NewDelegation,
    },
    permissions::{check_enforcement, PermissionOverride, PermissionProfile, PolicyAction},
    store::{
        approvals::SessionPermissionOverrideRecord, is_valid_reasoning_effort,
        knowledge::RoleWorkspaceAccess, new_id, now_iso, CockpitDb, MessageRecord, SessionRecord,
        UsageEventRecord, WorkflowRunRecord, WorkspaceRecord,
    },
    timeouts::{ActivityWatchdog, DeadlineConfig, TimeoutKind, TimeoutSource, TimeoutsConfig},
    workflow::{
        artifacts::{resolve_run_artifact_path, run_dir_for, validate_safe_rel_path},
        default_workflows_dir, find_standalone_trigger_file, find_workflow_file, load_triggers,
        validate_workflow_id, workspace_workflows_dir, write_toml_atomic,
    },
    ApprovalPolicy, Attachment, BackendCapabilities, BackendHealth, GateAnswer,
    InstructionDoc, Mode, ModelSpec, ProviderQuota, SessionWorktreeRequest, SkillSummary,
    StandaloneTriggerDef, StartWorkflowRequest, TriggerDef, TurnEvent, TurnInput, UsageGranularity,
    WorkflowDefinition, WorkflowError, WorkflowSummary, WorkflowValidationIssue, WorkspaceSnapshot,
    WorktreeCleanupOptions, WorktreeCleanupOutcome, WorktreeManager, WorktreeOrphanRecord,
    WorktreeRunOverride, WorktreeStatusView,
};
use futures_util::{
    future::join_all,
    stream::{self, Stream},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    convert::Infallible,
    path::{Path as StdPath, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::broadcast::error::RecvError;
use tower_http::cors::{AllowOrigin, CorsLayer};

pub const DAEMON_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Serialize)]
pub struct ProviderBootstrap {
    pub id: String,
    pub display_name: String,
    pub enabled: bool,
    pub is_builtin: bool,
    pub transport: String,
    pub billing_mode: String,
    pub binary: Option<String>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub api_key_file: Option<String>,
    pub default_effort: Option<String>,
    pub model_catalog: Vec<String>,
    pub credits_balance_usd: Option<f64>,
    pub input_price_per_mtok: Option<f64>,
    pub output_price_per_mtok: Option<f64>,
    pub timeouts: Option<DeadlineConfig>,
    pub tool_limits: Option<ToolLimitPolicy>,
    pub capabilities: Option<BackendCapabilities>,
    pub refreshing: bool,
    pub health: BackendHealth,
    pub models: Vec<ModelSpec>,
    pub health_stale: bool,
    pub models_stale: bool,
    pub checked_at: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionView {
    #[serde(flatten)]
    pub session: SessionRecord,
    pub approval_policy: ApprovalPolicy,
    pub permission_profile: Option<String>,
    pub permission_overrides: Option<SessionPermissionOverrideRecord>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BootstrapPayload {
    pub workspaces: Vec<WorkspaceRecord>,
    pub sessions: Vec<SessionView>,
    pub usage_events: Vec<UsageEventRecord>,
    pub providers: Vec<ProviderBootstrap>,
    pub quotas: Vec<ProviderQuota>,
    pub workflows: Vec<WorkflowSummary>,
    pub workflow_runs: Vec<WorkflowRunRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_runs: Option<cockpit_core::store::RunSummaryPage>,
    pub skill_dirs: Vec<String>,
    pub skills: Vec<SkillSummary>,
    pub timeouts: TimeoutsConfig,
    pub permission_profiles: BTreeMap<String, PermissionProfile>,
    pub default_permission_profile: Option<String>,
    pub continuation: ContinuationDefaultsConfig,
    pub budgets: BudgetDefaultsConfig,
    pub tool_limits: ToolLimitsConfig,
}

#[derive(Clone, Debug, Serialize)]
pub struct SendTurnAck {
    pub session_title: String,
    pub user_message: MessageRecord,
    pub assistant_message: MessageRecord,
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkflowRunDetail {
    #[serde(flatten)]
    pub run: WorkflowRunRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_gate: Option<OpenGateEnvelope>,
}

#[derive(Clone, Debug, Deserialize)]
struct UpsertWorkspaceBody {
    name: String,
    root_path: String,
    default_provider: Option<String>,
    default_model: Option<String>,
    #[serde(default)]
    env: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Deserialize)]
struct PatchWorkspaceBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    default_provider: Option<Option<String>>,
    #[serde(default)]
    default_model: Option<Option<String>>,
    #[serde(default)]
    env: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct WorktreeCleanupBody {
    #[serde(default)]
    force: bool,
    #[serde(default)]
    delete_branch: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize)]
struct DeleteSessionQuery {
    #[serde(default = "default_true")]
    cleanup_worktree: bool,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    delete_branch: bool,
}

#[derive(Clone, Debug, Serialize)]
struct WorktreeListResponse {
    sessions: Vec<WorktreeStatusView>,
    runs: Vec<WorktreeStatusView>,
    orphans: Vec<WorktreeOrphanRecord>,
}

#[derive(Clone, Debug, Deserialize)]
struct SkillsQuery {
    workspace_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct WorkflowsQuery {
    workspace_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct WorkflowScopeQuery {
    scope: Option<String>,
    workspace_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct WorkflowDetailResponse {
    id: String,
    scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_id: Option<String>,
    source: String,
    definition: WorkflowDefinition,
    raw_toml: String,
    issues: Vec<WorkflowValidationIssue>,
}

#[derive(Clone, Debug, Deserialize)]
struct SaveWorkflowBody {
    #[serde(default)]
    source_toml: Option<String>,
    #[serde(default)]
    create_only: bool,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    definition: Option<WorkflowDefinition>,
    #[serde(default)]
    raw_toml: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct ValidateWorkflowBody {
    #[serde(default)]
    source_toml: Option<String>,
    #[serde(default)]
    definition: Option<WorkflowDefinition>,
    #[serde(default)]
    raw_toml: Option<String>,
    #[serde(default)]
    base_provider: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct ValidateWorkflowResponse {
    valid: bool,
    issues: Vec<WorkflowValidationIssue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    definition: Option<WorkflowDefinition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    formatted_toml: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct TriggerDetailResponse {
    trigger_id: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow_id: Option<String>,
    source: String,
    is_inline: bool,
    trigger: TriggerDef,
    raw_toml: String,
}

#[derive(Clone, Debug, Deserialize)]
struct SaveTriggerBody {
    #[serde(default)]
    source_toml: Option<String>,
    #[serde(default)]
    create_only: bool,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    workflow_id: Option<String>,
    #[serde(default)]
    trigger: Option<TriggerDef>,
    #[serde(default)]
    raw_toml: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct RunsQuery {
    status: Option<String>,
    workspace_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct GatesQuery {
    status: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct StartRunBody {
    #[serde(default)]
    expected_scope: Option<String>,
    #[serde(default)]
    expected_definition_sha256: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    workflow_id: String,
    #[serde(default)]
    provider_id: String,
    #[serde(default)]
    model_id: String,
    #[serde(default)]
    lock_provider: bool,
    #[serde(default)]
    codex_fast_until: Option<cockpit_core::CodexFastUntil>,
    #[serde(default)]
    codex_standard_speed: bool,
    #[serde(default)]
    provider_roles: BTreeMap<String, String>,
    user_goal: String,
    #[serde(default)]
    approved_plan_md: Option<String>,
    #[serde(default)]
    idempotency_key: Option<String>,
    #[serde(default)]
    reasoning_effort: Option<String>,
    #[serde(default)]
    check_commands: HashMap<String, String>,
    #[serde(default)]
    skip_checks: Vec<String>,
    #[serde(default)]
    payload: Option<serde_json::Value>,
    #[serde(default)]
    worktree: Option<WorktreeRunOverride>,
    #[serde(default)]
    milestone_id: Option<String>,
    #[serde(default)]
    permission_profile: Option<String>,
    #[serde(default)]
    timeouts: Option<DeadlineConfig>,
}

#[derive(Clone, Debug, Deserialize)]
struct GateDecisionBody {
    gate_revision: Option<i64>,
    #[serde(flatten)]
    answer: GateAnswer,
}

#[derive(Clone, Debug, Deserialize)]
struct AbortRunBody {
    #[serde(default)]
    note: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct ResumeRunBody {
    #[serde(default)]
    confirm_unknown: bool,
}

#[derive(Clone, Debug, Deserialize)]
struct CreateSessionBody {
    workspace_id: Option<String>,
    mode: Mode,
    title: String,
    active_provider: Option<String>,
    active_model: Option<String>,
    #[serde(default)]
    reasoning_effort: Option<String>,
    #[serde(default)]
    worktree: Option<SessionWorktreeRequest>,
}

#[derive(Clone, Debug, Deserialize)]
struct PatchSessionBody {
    title: Option<String>,
    provider_id: Option<String>,
    model_id: Option<String>,
    mode: Option<Mode>,
    workspace_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    reasoning_effort: Option<Option<String>>,
}

#[derive(Clone, Debug, Deserialize)]
struct SendTurnBody {
    provider_id: String,
    model_id: String,
    mode: Mode,
    #[serde(default)]
    approval_policy: ApprovalPolicy,
    user_text: String,
    #[serde(default)]
    reasoning_effort: Option<String>,
    #[serde(default)]
    attachments: Option<Vec<Attachment>>,
    #[serde(default)]
    timeouts: Option<DeadlineConfig>,
    #[serde(default)]
    tool_limits: Option<ToolLimitPolicy>,
    #[serde(default)]
    permission_profile: Option<String>,
    #[serde(default)]
    permission_overrides: Option<PermissionOverride>,
    #[serde(default)]
    milestone_id: Option<String>,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::deserialize(deserializer)?))
}

#[derive(Clone, Debug, Deserialize)]
struct ProviderConfigPatch {
    display_name: Option<String>,
    enabled: Option<bool>,
    transport: Option<String>,
    billing_mode: Option<String>,
    binary: Option<String>,
    base_url: Option<String>,
    api_key_env: Option<String>,
    api_key_file: Option<String>,
    default_effort: Option<String>,
    model_catalog: Option<Vec<String>>,
    credits_balance_usd: Option<f64>,
    input_price_per_mtok: Option<f64>,
    output_price_per_mtok: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    timeouts: Option<Option<DeadlineConfig>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    tool_limits: Option<Option<ToolLimitPolicy>>,
}

#[derive(Clone, Debug, Deserialize)]
struct SaveWikiPageBody {
    content: String,
}

#[derive(Clone, Debug, Deserialize)]
struct SaveGlobalInstructionBody {
    content: String,
    #[serde(default)]
    workspace_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct UpdateSkillDirsBody {
    skill_dirs: Vec<String>,
    workspace_id: Option<String>,
}

fn error_response(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(json!({
            "error": {
                "code": code,
                "message": message.into(),
            }
        })),
    )
        .into_response()
}

fn to_run_detail(state: &DaemonState, run: WorkflowRunRecord) -> WorkflowRunDetail {
    let open_gate = if run.status == "awaiting_decision" {
        run.steps
            .iter()
            .rev()
            .find(|s| s.step_kind == "gate" && s.status == "awaiting_decision")
            .map(|gate| {
                let ws_name = state
                    .db
                    .get_workspace(&run.workspace_id)
                    .ok()
                    .flatten()
                    .map(|w| w.name)
                    .unwrap_or_else(|| run.workspace_id.clone());
                open_gate_envelope_from_run(&run, gate, ws_name)
            })
    } else {
        None
    };

    WorkflowRunDetail { run, open_gate }
}

fn map_workflow_error(state: &DaemonState, err: WorkflowError) -> Response {
    match err {
        WorkflowError::NotFound(m) | WorkflowError::SessionNotFound(m) => {
            error_response(StatusCode::NOT_FOUND, "not_found", m)
        }
        WorkflowError::WorkModeRequired(m) | WorkflowError::InvalidDefinition(m) => {
            error_response(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request", m)
        }
        WorkflowError::InvalidGateAnswer(m) => {
            error_response(StatusCode::UNPROCESSABLE_ENTITY, "invalid_gate_answer", m)
        }
        WorkflowError::GateConflict {
            message,
            current_run,
        } => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": {
                    "code": "gate_conflict",
                    "message": message,
                },
                "run": to_run_detail(state, *current_run),
            })),
        )
            .into_response(),
        WorkflowError::UnknownRequiresConfirmation {
            message,
            current_run,
        } => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": {
                    "code": "unknown_step_requires_confirmation",
                    "message": message,
                },
                "run": to_run_detail(state, *current_run),
            })),
        )
            .into_response(),
        WorkflowError::IdempotencyConflict(m) => {
            error_response(StatusCode::CONFLICT, "idempotency_conflict", m)
        }
        WorkflowError::SessionBusy(m) | WorkflowError::InvalidState(m) => {
            error_response(StatusCode::CONFLICT, "conflict", m)
        }
        WorkflowError::ProviderUnavailable(m) => {
            error_response(StatusCode::BAD_REQUEST, "provider_unavailable", m)
        }
        WorkflowError::Storage(m) => {
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "storage_error", m)
        }
    }
}

fn build_cors() -> CorsLayer {
    let allowed_origin = AllowOrigin::predicate(|origin, _| {
        let Ok(s) = origin.to_str() else {
            return false;
        };
        s == "tauri://localhost"
            || s == "http://tauri.localhost"
            || s == "https://tauri.localhost"
            || s == "http://localhost:1420"
            || s == "http://127.0.0.1"
            || s.starts_with("http://127.0.0.1:")
            || s.starts_with("http://localhost:")
    });

    CorsLayer::new()
        .allow_origin(allowed_origin)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            HeaderName::from_static("idempotency-key"),
        ])
}

mod grok;
mod local_runs;
mod model_tiers;

pub fn build_router(state: Arc<DaemonState>) -> Router {
    let auth_token = AuthToken(state.token.clone());

    let protected = Router::new()
        // Health & Capabilities
        .route("/api/capabilities", get(get_capabilities))
        .merge(model_tiers::router())
        .merge(grok::router())
        // Automation core
        .route(
            "/api/workspaces",
            get(list_workspaces).post(upsert_workspace),
        )
        .route("/api/workspaces/{id}", patch(patch_workspace))
        .route("/api/workspaces/{id}/snapshot", get(inspect_workspace))
        .route(
            "/api/workspaces/{id}/wiki/{slug}",
            put(save_wiki_page).delete(delete_wiki_page),
        )
        .route("/api/instructions/{filename}", put(save_global_instruction))
        .route("/api/workflows", get(list_workflows))
        .route("/api/workflows/validate", post(validate_workflow))
        .route(
            "/api/workflows/{id}",
            get(get_workflow).put(save_workflow).delete(delete_workflow),
        )
        .route("/api/skills", get(list_skills))
        .merge(local_runs::router())
        .route("/api/run-summaries", get(list_run_summaries))
        .route("/api/runs", get(list_runs).post(start_run))
        .route("/api/runs/{id}", get(get_run))
        .route(
            "/api/runs/{id}/artifacts/{*rel_path}",
            get(get_run_artifact),
        )
        .route(
            "/api/runs/{id}/worktree/cleanup",
            post(cleanup_run_worktree),
        )
        .route("/api/runs/{id}/gates/{gate_id}", post(decide_gate))
        .route("/api/runs/{id}/abort", post(abort_run))
        .route("/api/runs/{id}/resume", post(resume_run))
        .route("/api/gates", get(list_gates))
        .route("/api/triggers", get(list_triggers))
        .route(
            "/api/triggers/{trigger_id}",
            get(get_trigger).put(save_trigger).delete(delete_trigger),
        )
        .route("/api/triggers/{trigger_id}/tick", post(tick_trigger))
        .route("/api/worktrees", get(list_worktrees))
        .route("/api/worktrees/prune", post(prune_worktrees))
        // Workbench parity
        .route("/api/bootstrap", get(get_bootstrap))
        .route("/api/bootstrap/providers", get(get_provider_snapshot))
        .route("/api/consult", post(consult))
        .route("/api/sessions/{id}/wiki", get(read_wiki).post(edit_wiki))
        .route(
            "/api/sessions/{id}/board/configure",
            post(configure::configure),
        )
        .route("/api/sessions/{id}/board/plan", post(edit_plan))
        .route(
            "/api/sessions/{id}/board/artifacts/{card}/{version}",
            get(board_version),
        )
        .route(
            "/api/sessions/{id}/board/artifacts/{card}",
            get(read_board_artifact),
        )
        .route("/api/sessions/{id}/board", get(read_board).post(edit_board))
        .route("/api/sessions", post(create_session))
        .route(
            "/api/sessions/{id}",
            get(get_session).patch(patch_session).delete(delete_session),
        )
        .route(
            "/api/sessions/{id}/permissions",
            get(get_session_permissions)
                .put(put_session_permissions)
                .delete(delete_session_permissions),
        )
        .route(
            "/api/sessions/{id}/continuation",
            get(get_session_continuation).put(put_session_continuation),
        )
        .route("/api/sessions/{id}/worktree", post(attach_session_worktree))
        .route(
            "/api/sessions/{id}/worktree/cleanup",
            post(cleanup_session_worktree),
        )
        .route(
            "/api/sessions/{id}/collaboration",
            post(collaboration::handle),
        )
        .route("/api/sessions/{id}/context", post(preview_context))
        .route("/api/sessions/{id}/turns", post(send_turn))
        .route("/api/sessions/{id}/cancel", post(cancel_turn))
        .route("/api/tool-approvals", get(list_tool_approvals))
        .route(
            "/api/sessions/{id}/tool-approvals/{request}",
            post(answer_tool_approval),
        )
        .route(
            "/api/sessions/{id}/tool-approvals",
            delete(clear_tool_approvals),
        )
        .route("/api/bindings/{id}", delete(invalidate_binding))
        .route("/api/providers/quotas", get(get_provider_quotas))
        .route("/api/providers/{id}/health", post(check_provider_health))
        .route(
            "/api/providers/{id}/models/refresh",
            post(refresh_provider_models),
        )
        .route(
            "/api/providers/{id}",
            patch(update_provider_config).delete(remove_provider),
        )
        .route("/api/config/skill-dirs", put(update_skill_dirs))
        .route("/api/config/timeouts", put(update_timeouts_config))
        .route(
            "/api/config/tool-limits",
            get(get_tool_limits_config).put(update_tool_limits_config),
        )
        .route(
            "/api/permissions/profiles",
            get(list_permission_profiles).put(update_permission_profiles),
        )
        .route("/api/delegations", get(list_delegations))
        .route("/api/delegations/{id}/cancel", post(cancel_delegation))
        .route("/api/milestones", get(list_milestones).post(create_milestone))
        .route("/api/milestones/{id}/usage", get(get_milestone_usage))
        .route(
            "/api/milestones/{id}/usage/export",
            get(export_milestone_usage),
        )
        .route(
            "/api/milestones/{id}/budget",
            get(get_milestone_budget).put(put_milestone_budget),
        )
        .route(
            "/api/milestones/{id}/budget/extend",
            post(request_milestone_budget_extension),
        )
        .route(
            "/api/milestones/{id}/budget/extensions/{ext_id}",
            post(decide_milestone_budget_extension),
        )
        // SSE event stream
        .route("/api/events", get(events_sse))
        .route_layer(middleware::from_fn_with_state(
            auth_token,
            require_bearer_auth,
        ));

    Router::new()
        .route("/api/health", get(get_health))
        .merge(protected)
        .with_state(state)
        .layer(build_cors())
}

async fn get_health(State(state): State<Arc<DaemonState>>) -> impl IntoResponse {
    Json(json!({
        "ok": true,
        "version": DAEMON_VERSION,
        "pid": std::process::id(),
        "uptime_secs": state.started_at.elapsed().as_secs(),
    }))
}

async fn get_capabilities(State(state): State<Arc<DaemonState>>) -> impl IntoResponse {
    #[derive(Serialize)]
    struct ProviderCapabilities {
        #[serde(flatten)]
        backend: BackendCapabilities,
        supports_guarded_failure_isolation: bool,
    }
    let config = state.config.read().unwrap().providers.clone();
    let backends = state.registry.read().unwrap().list();
    let mut providers = BTreeMap::new();
    for backend in backends {
        let id = backend.id().0;
        if model_policy::retired_provider(&id) {
            continue;
        }
        let supported =
            cockpit_core::supports_guarded_failure_isolation(backend.as_ref(), config.get(&id));
        providers.insert(
            id,
            ProviderCapabilities {
                backend: backend.capabilities(),
                supports_guarded_failure_isolation: supported,
            },
        );
    }
    Json(json!({
        "version": DAEMON_VERSION,
        "capabilities": {
            "can_observe": true,
            "can_dispatch": true,
            "can_cancel": true,
            "can_answer_gate": true,
            "streaming_sse": true,
            "webhooks": true,
            "typed_gates": true,
            "triggers": true,
            "worktrees": true,
            "workspace_env": true,
            "workspace_workflows": true,
            "codex_speed_v1": true,
            "workflow_stacks_v1": true,
            "guarded_failure_isolation_v1": true,
            "step_failure_isolation_v1": true,
            "run_summaries_v1": true,
            "compact_bootstrap_v1": true,
            "launch_requirements_v1": true,
            "provider_roles_v1": true,
            "review_fallback_v1": true,
            "model_policy_v1": true,
            "stack_revision_v1": true,
            "workflow_repair_budget_v1": true,
            "external_task_id_v1": true,
            "run_started_webhook_v1": true,
            "trigger_poll_v1": true,
            "poll_observations_v1": true,
            "model_tiers": true,
        },
        "providers": providers,
    }))
}

async fn list_workspaces(State(state): State<Arc<DaemonState>>) -> Response {
    match state.db.list_workspaces() {
        Ok(list) => Json(list).into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

fn warm_workspace(state: &DaemonState, ws: &WorkspaceRecord, root: &StdPath) {
    let cfg = state.config.read().unwrap();
    let name = resolve_workspace_override_profile(&cfg, ws, &state.home_dir);
    let profile = match name {
        Some(name) => match cfg.effective_permission_profiles().remove(&name) {
            Some(profile) => profile,
            None => return,
        },
        None => cfg.resolve_permission_profile(None),
    };
    state
        .turns
        .code_index
        .activate(root.to_path_buf(), &profile);
}

fn check_choice(state: &DaemonState, provider: &str, model: &str) -> Result<(), String> {
    model_policy::validate_selection(provider, model)?;
    if !model.trim().is_empty() {
        state
            .registry
            .read()
            .unwrap()
            .validate_model(provider, model)?;
    }
    Ok(())
}

fn model_policy_error(message: String) -> Response {
    error_response(StatusCode::UNPROCESSABLE_ENTITY, "model_policy", message)
}

async fn upsert_workspace(
    State(state): State<Arc<DaemonState>>,
    Json(body): Json<UpsertWorkspaceBody>,
) -> Response {
    if let Err(message) = check_choice(
        &state,
        body.default_provider.as_deref().unwrap_or_default(),
        body.default_model.as_deref().unwrap_or_default(),
    ) {
        return model_policy_error(message);
    }
    if let Some(ref env) = body.env {
        if let Err(msg) = validate_env_map(env) {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_workspace_env",
                msg,
            );
        }
    }
    match state.db.upsert_workspace_with_env(
        &body.name,
        &body.root_path,
        body.default_provider.as_deref(),
        body.default_model.as_deref(),
        body.env.as_ref(),
    ) {
        Ok(ws) => {
            warm_workspace(&state, &ws, StdPath::new(&ws.root_path));
            (StatusCode::OK, Json(ws)).into_response()
        }
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

async fn patch_workspace(
    State(state): State<Arc<DaemonState>>,
    Path(workspace_id): Path<String>,
    Json(body): Json<PatchWorkspaceBody>,
) -> Response {
    if let Err(message) = check_choice(
        &state,
        body.default_provider
            .as_ref()
            .and_then(|v| v.as_deref())
            .unwrap_or_default(),
        body.default_model
            .as_ref()
            .and_then(|v| v.as_deref())
            .unwrap_or_default(),
    ) {
        return model_policy_error(message);
    }
    if let Some(ref env) = body.env {
        if let Err(msg) = validate_env_map(env) {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_workspace_env",
                msg,
            );
        }
    }
    let default_provider = body.default_provider.as_ref().map(|opt| opt.as_deref());
    let default_model = body.default_model.as_ref().map(|opt| opt.as_deref());
    match state.db.update_workspace(
        &workspace_id,
        body.name.as_deref(),
        default_provider,
        default_model,
        body.env.as_ref(),
    ) {
        Ok(Some(ws)) => (StatusCode::OK, Json(ws)).into_response(),
        Ok(None) => error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Workspace '{workspace_id}' not found."),
        ),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

async fn list_workflows(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<WorkflowsQuery>,
) -> Response {
    let Some(ws_id) = query
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Json(state.workflows.list_available()).into_response();
    };
    match state.db.get_workspace(ws_id) {
        Ok(Some(ws)) => Json(
            state
                .workflows
                .list_available_for_workspace(&ws.id, StdPath::new(&ws.root_path)),
        )
        .into_response(),
        Ok(None) => error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Workspace '{ws_id}' not found."),
        ),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

fn global_workflows_dir(state: &DaemonState) -> PathBuf {
    state
        .workflows
        .workflows_dir()
        .map(PathBuf::from)
        .unwrap_or_else(|| default_workflows_dir(&state.home_dir))
}

fn resolve_target_workflow_dir(
    state: &DaemonState,
    scope: Option<&str>,
    workspace_id: Option<&str>,
) -> Result<(PathBuf, String, Option<String>), Response> {
    let scope_norm = scope.map(str::trim).filter(|s| !s.is_empty());
    let ws_id_norm = workspace_id.map(str::trim).filter(|s| !s.is_empty());

    match scope_norm {
        Some("workspace") => {
            let Some(ws_id) = ws_id_norm else {
                return Err(error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "workspace_id is required when scope is 'workspace'.",
                ));
            };
            let ws = match state.db.get_workspace(ws_id) {
                Ok(Some(w)) => w,
                Ok(None) => {
                    return Err(error_response(
                        StatusCode::NOT_FOUND,
                        "not_found",
                        format!("Workspace '{ws_id}' not found."),
                    ))
                }
                Err(e) => {
                    return Err(error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "storage_error",
                        e.to_string(),
                    ))
                }
            };
            Ok((
                workspace_workflows_dir(StdPath::new(&ws.root_path)),
                "workspace".into(),
                Some(ws.id),
            ))
        }
        None | Some("global") => Ok((global_workflows_dir(state), "global".into(), None)),
        Some(other) => Err(error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            format!("Unsupported workflow scope '{other}'; expected 'global' or 'workspace'."),
        )),
    }
}

async fn get_workflow(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Query(query): Query<WorkflowScopeQuery>,
) -> Response {
    let clean_id = match validate_workflow_id(&id) {
        Ok(v) => v,
        Err(msg) => return error_response(StatusCode::BAD_REQUEST, "invalid_workflow_id", msg),
    };

    let scope_opt = query
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let ws_opt = query
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let found: Option<(PathBuf, String, Option<String>)> = if scope_opt.is_some() {
        let (dir, scope, ws_id) = match resolve_target_workflow_dir(&state, scope_opt, ws_opt) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        find_workflow_file(&dir, &clean_id).map(|p| (p, scope, ws_id))
    } else {
        let mut ws_match = None;
        if let Some(ws_id) = ws_opt {
            if let Ok(Some(ws)) = state.db.get_workspace(ws_id) {
                let ws_dir = workspace_workflows_dir(StdPath::new(&ws.root_path));
                if let Some(p) = find_workflow_file(&ws_dir, &clean_id) {
                    ws_match = Some((p, "workspace".into(), Some(ws.id)));
                }
            }
        }
        ws_match.or_else(|| {
            let gdir = global_workflows_dir(&state);
            find_workflow_file(&gdir, &clean_id).map(|p| (p, "global".into(), None))
        })
    };

    let Some((path, scope, workspace_id)) = found else {
        return error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Workflow '{clean_id}' not found."),
        );
    };

    let raw_toml = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "io_error",
                format!("Failed to read '{}': {e}", path.display()),
            )
        }
    };

    let definition = match WorkflowDefinition::parse_toml_unexpanded(&raw_toml) {
        Ok(d) => d,
        Err(e) => {
            return error_response(StatusCode::UNPROCESSABLE_ENTITY, "invalid_workflow", e);
        }
    };
    let issues = definition.validate_all(None);

    Json(WorkflowDetailResponse {
        id: definition.id.clone(),
        scope,
        workspace_id,
        source: path.display().to_string(),
        definition,
        raw_toml,
        issues,
    })
    .into_response()
}

async fn validate_workflow(Json(body): Json<ValidateWorkflowBody>) -> Response {
    let base_provider = body
        .base_provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let definition = if let Some(ref raw) = body.raw_toml {
        match WorkflowDefinition::parse_toml_unexpanded(raw) {
            Ok(d) => d,
            Err(err) => {
                return Json(ValidateWorkflowResponse {
                    valid: false,
                    issues: vec![WorkflowValidationIssue {
                        step_id: None,
                        field: Some("raw_toml".into()),
                        severity: "error".into(),
                        message: err,
                        fix_hint: None,
                    }],
                    definition: None,
                    formatted_toml: None,
                })
                .into_response();
            }
        }
    } else if let Some(def) = body.definition {
        def
    } else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Provide either 'definition' or 'raw_toml'.",
        );
    };

    let issues = definition.validate_all(base_provider);
    let valid = !issues.iter().any(|i| i.severity == "error");
    let source = body.raw_toml.as_deref().or(body.source_toml.as_deref());
    let formatted_toml = definition
        .to_pretty_toml()
        .ok()
        .map(|text| crate::editor_toml::with_comments(text, source));

    Json(ValidateWorkflowResponse {
        valid,
        issues,
        definition: Some(definition),
        formatted_toml,
    })
    .into_response()
}

/// Drafts must never replace another file, even if two clients save the same ID at once.
fn save_editor_toml(path: &StdPath, contents: &str, create_only: bool) -> Result<(), Response> {
    let io_error = |msg| error_response(StatusCode::INTERNAL_SERVER_ERROR, "io_error", msg);
    if !create_only {
        return write_toml_atomic(path, contents).map_err(io_error);
    }
    // Publish a complete file without replacing the destination. The loader ignores .tmp.
    let temp = path.with_file_name(format!(".{}.tmp", new_id()));
    write_toml_atomic(&temp, contents).map_err(io_error)?;
    let result = std::fs::hard_link(&temp, path);
    let _ = std::fs::remove_file(temp);
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(error_response(
            StatusCode::CONFLICT,
            "already_exists",
            "This ID already exists. Choose a different ID or open the saved file to edit it.",
        )),
        Err(e) => Err(io_error(e.to_string())),
    }
}

async fn save_workflow(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Json(body): Json<SaveWorkflowBody>,
) -> Response {
    let clean_id = match validate_workflow_id(&id) {
        Ok(v) => v,
        Err(msg) => return error_response(StatusCode::BAD_REQUEST, "invalid_workflow_id", msg),
    };

    let (dir, scope, workspace_id) = match resolve_target_workflow_dir(
        &state,
        body.scope.as_deref(),
        body.workspace_id.as_deref(),
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let (definition, final_toml) = if let Some(raw) = body.raw_toml {
        let def = match WorkflowDefinition::parse_toml_unexpanded(&raw) {
            Ok(d) => d,
            Err(err) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({
                        "error": { "code": "invalid_workflow", "message": err },
                        "issues": [WorkflowValidationIssue {
                            step_id: None,
                            field: Some("raw_toml".into()),
                            severity: "error".into(),
                            message: err,
                            fix_hint: None,
                        }],
                    })),
                )
                    .into_response();
            }
        };
        if def.id.trim() != clean_id {
            let msg = format!(
                "Workflow TOML id '{}' must match route id '{clean_id}'.",
                def.id
            );
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({
                    "error": { "code": "invalid_workflow", "message": msg },
                    "issues": [WorkflowValidationIssue {
                        step_id: None,
                        field: Some("id".into()),
                        severity: "error".into(),
                        message: msg,
                        fix_hint: None,
                    }],
                })),
            )
                .into_response();
        }
        (def, raw)
    } else if let Some(mut def) = body.definition {
        def.id = clean_id.clone();
        let formatted = match def.to_pretty_toml() {
            Ok(t) => t,
            Err(e) => {
                return error_response(StatusCode::UNPROCESSABLE_ENTITY, "invalid_workflow", e)
            }
        };
        let formatted = crate::editor_toml::with_comments(formatted, body.source_toml.as_deref());
        (def, formatted)
    } else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Provide either 'definition' or 'raw_toml'.",
        );
    };

    let issues = definition.validate_all(None);
    if let Some(first_err) = issues.iter().find(|i| i.severity == "error") {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": { "code": "invalid_workflow", "message": first_err.message },
                "issues": issues,
            })),
        )
            .into_response();
    }

    let target_path =
        find_workflow_file(&dir, &clean_id).unwrap_or_else(|| dir.join(format!("{clean_id}.toml")));
    if let Err(response) = save_editor_toml(&target_path, &final_toml, body.create_only) {
        return response;
    }

    Json(WorkflowDetailResponse {
        id: clean_id,
        scope,
        workspace_id,
        source: target_path.display().to_string(),
        definition,
        raw_toml: final_toml,
        issues,
    })
    .into_response()
}

async fn delete_workflow(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Query(query): Query<WorkflowScopeQuery>,
) -> Response {
    let clean_id = match validate_workflow_id(&id) {
        Ok(v) => v,
        Err(msg) => return error_response(StatusCode::BAD_REQUEST, "invalid_workflow_id", msg),
    };

    let (dir, _, _) = match resolve_target_workflow_dir(
        &state,
        query.scope.as_deref(),
        query.workspace_id.as_deref(),
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let Some(path) = find_workflow_file(&dir, &clean_id) else {
        return error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Workflow '{clean_id}' not found."),
        );
    };

    match std::fs::remove_file(&path) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "io_error",
            format!("Failed to delete '{}': {e}", path.display()),
        ),
    }
}

async fn list_skills(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<SkillsQuery>,
) -> Response {
    let ws_root = match query.workspace_id {
        Some(id) if !id.trim().is_empty() => match state.db.get_workspace(&id) {
            Ok(Some(w)) => Some(PathBuf::from(w.root_path)),
            Ok(None) => None,
            Err(e) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage_error",
                    e.to_string(),
                )
            }
        },
        _ => None,
    };
    Json(state.workflows.list_skills(ws_root.as_deref())).into_response()
}

async fn list_run_summaries(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<cockpit_core::store::RunSummaryQuery>,
) -> Response {
    use cockpit_core::store::RunSummaryError;
    match tokio::task::spawn_blocking(move || state.db.run_summaries(&query)).await {
        Ok(Ok(page)) => Json(page).into_response(),
        Ok(Err(RunSummaryError::Invalid(message))) => {
            error_response(StatusCode::BAD_REQUEST, "invalid_query", message)
        }
        Ok(Err(RunSummaryError::Ambiguous)) => error_response(
            StatusCode::CONFLICT,
            "ambiguous_run",
            "Multiple runs have this trigger key and attempt",
        ),
        Ok(Err(RunSummaryError::Storage(e))) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "Run lookup failed",
        ),
    }
}

async fn list_runs(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<RunsQuery>,
) -> Response {
    let status = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let workspace_id = query
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match state.db.list_workflow_runs_filtered(status, workspace_id) {
        Ok(runs) => Json(runs).into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

async fn start_run(
    State(state): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(body): Json<StartRunBody>,
) -> Response {
    if let Err(message) = model_policy::validate_selection(&body.provider_id, &body.model_id) {
        return model_policy_error(message);
    }
    let header_idem = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let body_idem = body
        .idempotency_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let (Some(header), Some(key)) = (header_idem.as_deref(), body_idem) {
        if header != key {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_request",
                "Idempotency-Key and idempotency_key disagree.",
            );
        }
    }
    let idempotency_key = body_idem.map(String::from).or(header_idem);
    if idempotency_key
        .as_deref()
        .is_some_and(|key| key.starts_with("local-stack:"))
    {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request",
            "This request key prefix is reserved for plan stacks.",
        );
    }

    let trigger_payload_json = body
        .payload
        .as_ref()
        .and_then(|v| serde_json::to_string_pretty(v).ok());

    let req = StartWorkflowRequest {
        session_id: body.session_id.unwrap_or_default(),
        workspace_id: body.workspace_id,
        workflow_id: body.workflow_id,
        expected_scope: body.expected_scope,
        expected_definition_sha256: body.expected_definition_sha256,
        provider_id: body.provider_id,
        model_id: body.model_id,
        lock_provider: body.lock_provider,
        codex_fast_until: body.codex_fast_until,
        codex_standard_speed: body.codex_standard_speed,
        provider_roles: body.provider_roles,
        user_goal: body.user_goal,
        approved_plan_md: body.approved_plan_md,
        idempotency_key,
        reasoning_effort: body.reasoning_effort,
        check_commands: body.check_commands,
        skip_checks: body.skip_checks,
        trigger_payload_json,
        worktree: body.worktree,
        ..Default::default()
    };

    let workflows = state.workflows.clone();
    let res = match tokio::task::spawn_blocking(move || {
        workflows.start_run_with_orchestration(
            req,
            body.milestone_id,
            body.permission_profile,
            body.timeouts,
        )
    })
    .await
    {
        Ok(r) => r,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                format!("Workflow start task panicked: {e}"),
            )
        }
    };

    match res {
        Ok(res) => {
            let status = if res.replayed {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            (status, Json(to_run_detail(&state, res.run))).into_response()
        }
        Err(err) => map_workflow_error(&state, err),
    }
}

async fn get_run(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    let run = match state.db.get_workflow_run(&id) {
        Ok(Some(r)) => r,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Workflow run '{id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };

    Json(to_run_detail(&state, run)).into_response()
}

async fn get_run_artifact(
    State(state): State<Arc<DaemonState>>,
    Path((run_id, rel_path)): Path<(String, String)>,
) -> Response {
    let clean_rel = rel_path.trim_start_matches('/');
    if let Err(msg) = validate_safe_rel_path(clean_rel) {
        return error_response(StatusCode::BAD_REQUEST, "invalid_artifact_path", msg);
    }

    let run = match state.db.get_workflow_run(&run_id) {
        Ok(Some(r)) => r,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Workflow run '{run_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };

    let run_dir = run
        .run_dir
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| run_dir_for(state.workflows.data_dir(), &run_id));

    let resolved = match resolve_run_artifact_path(&run_dir, clean_rel) {
        Ok(p) => p,
        Err(msg) if msg.contains("outside") => {
            return error_response(StatusCode::FORBIDDEN, "artifact_path_forbidden", msg);
        }
        Err(msg) => {
            return error_response(StatusCode::NOT_FOUND, "artifact_not_found", msg);
        }
    };

    let bytes = match tokio::fs::read(&resolved).await {
        Ok(b) => b,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "artifact_read_error",
                format!("Failed to read artifact '{clean_rel}': {e}"),
            );
        }
    };

    let content_type = match resolved
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("json") => "application/json",
        Some("md") | Some("markdown") => "text/markdown; charset=utf-8",
        Some("txt") | Some("log") => "text/plain; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    };

    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, content_type)],
        bytes,
    )
        .into_response()
}

async fn list_gates(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<GatesQuery>,
) -> Response {
    if let Some(status) = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if status != "open" {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_query",
                format!("Unsupported gate status filter '{status}'; only 'open' is supported."),
            );
        }
    }

    let open_records = match state.db.list_open_gates() {
        Ok(r) => r,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };

    let mut envelopes = Vec::with_capacity(open_records.len());
    for rec in open_records {
        if let Ok(Some(run)) = state.db.get_workflow_run(&rec.run_id) {
            if let Some(gate) = run.steps.iter().find(|s| s.id == rec.gate_id) {
                envelopes.push(open_gate_envelope_from_run(&run, gate, rec.workspace_name));
                continue;
            }
        }
        envelopes.push(open_gate_envelope_from_record(&rec));
    }

    Json(envelopes).into_response()
}

async fn decide_gate(
    State(state): State<Arc<DaemonState>>,
    Path((run_id, gate_id)): Path<(String, String)>,
    Json(body): Json<GateDecisionBody>,
) -> Response {
    let Some(expected_revision) = body.gate_revision else {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_gate_answer",
            "gate_revision is required.",
        );
    };

    match state
        .workflows
        .decide_gate_with_answer(&run_id, &gate_id, expected_revision, body.answer)
    {
        Ok(run) => (StatusCode::OK, Json(to_run_detail(&state, run))).into_response(),
        Err(err) => map_workflow_error(&state, err),
    }
}

async fn abort_run(
    State(state): State<Arc<DaemonState>>,
    Path(run_id): Path<String>,
    body: Bytes,
) -> Response {
    let note = if body.is_empty() {
        None
    } else {
        match serde_json::from_slice::<AbortRunBody>(&body) {
            Ok(parsed) => parsed.note,
            Err(e) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_json",
                    format!("Invalid abort payload: {e}"),
                )
            }
        }
    };

    match state.workflows.abort_run(&run_id, note.as_deref()) {
        Ok(run) => (StatusCode::OK, Json(to_run_detail(&state, run))).into_response(),
        Err(err) => map_workflow_error(&state, err),
    }
}

async fn resume_run(
    State(state): State<Arc<DaemonState>>,
    Path(run_id): Path<String>,
    body: Bytes,
) -> Response {
    let confirm_unknown = if body.is_empty() {
        false
    } else {
        match serde_json::from_slice::<ResumeRunBody>(&body) {
            Ok(parsed) => parsed.confirm_unknown,
            Err(e) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_json",
                    format!("Invalid resume payload: {e}"),
                )
            }
        }
    };

    match state.workflows.resume_run(&run_id, confirm_unknown) {
        Ok(run) => (StatusCode::OK, Json(to_run_detail(&state, run))).into_response(),
        Err(err) => map_workflow_error(&state, err),
    }
}

async fn list_triggers(State(state): State<Arc<DaemonState>>) -> impl IntoResponse {
    Json(state.workflows.list_trigger_summaries())
}

async fn get_trigger(
    State(state): State<Arc<DaemonState>>,
    Path(trigger_id): Path<String>,
) -> Response {
    let clean_id = match validate_workflow_id(&trigger_id) {
        Ok(v) => v,
        Err(msg) => return error_response(StatusCode::BAD_REQUEST, "invalid_trigger_id", msg),
    };

    let gdir = global_workflows_dir(&state);
    let triggers_dir = gdir.join("triggers");
    let Some(resolved) = load_triggers(Some(&gdir))
        .into_iter()
        .find(|t| t.trigger_id == clean_id)
    else {
        return error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Trigger '{clean_id}' not found."),
        );
    };

    let is_inline = !StdPath::new(&resolved.source).starts_with(&triggers_dir);
    let raw_toml = std::fs::read_to_string(&resolved.source).unwrap_or_default();

    Json(TriggerDetailResponse {
        trigger_id: resolved.trigger_id,
        title: resolved.title,
        workflow_id: resolved.default_workflow_id,
        source: resolved.source,
        is_inline,
        trigger: resolved.trigger,
        raw_toml,
    })
    .into_response()
}

async fn save_trigger(
    State(state): State<Arc<DaemonState>>,
    Path(trigger_id): Path<String>,
    Json(body): Json<SaveTriggerBody>,
) -> Response {
    let clean_id = match validate_workflow_id(&trigger_id) {
        Ok(v) => v,
        Err(msg) => return error_response(StatusCode::BAD_REQUEST, "invalid_trigger_id", msg),
    };

    let gdir = global_workflows_dir(&state);
    let standalone_existing = find_standalone_trigger_file(&gdir, &clean_id);
    if standalone_existing.is_none() {
        let triggers_dir = gdir.join("triggers");
        if let Some(existing) = load_triggers(Some(&gdir))
            .into_iter()
            .find(|t| t.trigger_id == clean_id)
        {
            if !StdPath::new(&existing.source).starts_with(&triggers_dir) {
                return error_response(
                    StatusCode::CONFLICT,
                    "inline_trigger",
                    format!(
                        "Trigger '{clean_id}' is defined inline in workflow '{clean_id}'. Edit that workflow's [trigger] section instead."
                    ),
                );
            }
        }
    }

    let (standalone, final_toml) = if let Some(raw) = body.raw_toml {
        let parsed = match StandaloneTriggerDef::parse_toml(&raw) {
            Ok(d) => d,
            Err(e) => {
                return error_response(StatusCode::UNPROCESSABLE_ENTITY, "invalid_trigger", e);
            }
        };
        if parsed.id.trim() != clean_id {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_trigger",
                format!(
                    "Trigger TOML id '{}' must match route id '{clean_id}'.",
                    parsed.id
                ),
            );
        }
        (parsed, raw)
    } else if let Some(trig) = body.trigger {
        let standalone = StandaloneTriggerDef {
            id: clean_id.clone(),
            title: body
                .title
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            workflow_id: body
                .workflow_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            trigger: trig,
        };
        let formatted = match standalone.to_pretty_toml() {
            Ok(t) => t,
            Err(e) => {
                return error_response(StatusCode::UNPROCESSABLE_ENTITY, "invalid_trigger", e)
            }
        };
        let formatted = crate::editor_toml::with_comments(formatted, body.source_toml.as_deref());
        (standalone, formatted)
    } else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Provide either 'trigger' or 'raw_toml'.",
        );
    };

    if let Err(err) = standalone
        .trigger
        .validate(&clean_id, standalone.workflow_id.as_deref())
    {
        return error_response(StatusCode::UNPROCESSABLE_ENTITY, "invalid_trigger", err);
    }

    let target_path = standalone_existing
        .unwrap_or_else(|| gdir.join("triggers").join(format!("{clean_id}.toml")));
    if let Err(response) = save_editor_toml(&target_path, &final_toml, body.create_only) {
        return response;
    }

    Json(TriggerDetailResponse {
        trigger_id: clean_id.clone(),
        title: standalone.title.unwrap_or(clean_id),
        workflow_id: standalone.workflow_id,
        source: target_path.display().to_string(),
        is_inline: false,
        trigger: standalone.trigger,
        raw_toml: final_toml,
    })
    .into_response()
}

async fn delete_trigger(
    State(state): State<Arc<DaemonState>>,
    Path(trigger_id): Path<String>,
) -> Response {
    let clean_id = match validate_workflow_id(&trigger_id) {
        Ok(v) => v,
        Err(msg) => return error_response(StatusCode::BAD_REQUEST, "invalid_trigger_id", msg),
    };

    let gdir = global_workflows_dir(&state);
    if let Some(path) = find_standalone_trigger_file(&gdir, &clean_id) {
        return match std::fs::remove_file(&path) {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "io_error",
                format!("Failed to delete '{}': {e}", path.display()),
            ),
        };
    }

    let triggers_dir = gdir.join("triggers");
    if load_triggers(Some(&gdir))
        .into_iter()
        .any(|t| t.trigger_id == clean_id && !StdPath::new(&t.source).starts_with(&triggers_dir))
    {
        return error_response(
            StatusCode::CONFLICT,
            "inline_trigger",
            format!(
                "Trigger '{clean_id}' is inline inside workflow '{clean_id}'. Clear [trigger] in that workflow instead."
            ),
        );
    }

    error_response(
        StatusCode::NOT_FOUND,
        "not_found",
        format!("Trigger '{clean_id}' not found."),
    )
}

async fn tick_trigger(
    State(state): State<Arc<DaemonState>>,
    Path(trigger_id): Path<String>,
) -> Response {
    match state.workflows.tick_trigger(&trigger_id).await {
        Ok(outcome) => (StatusCode::OK, Json(outcome)).into_response(),
        Err(err) => map_workflow_error(&state, err),
    }
}

async fn get_provider_snapshot(State(state): State<Arc<DaemonState>>) -> Response {
    let cfg = state.config.read().unwrap().clone();
    Json(provider_snapshot(&state, &cfg, ReadMode::Refresh).await).into_response()
}

async fn provider_snapshot(
    state: &DaemonState,
    cfg: &cockpit_core::config::Config,
    mode: ReadMode,
) -> Vec<ProviderBootstrap> {
    let backends: Vec<(
        String,
        ProviderConfig,
        Option<Arc<dyn cockpit_core::Backend>>,
    )> = {
        let reg = state.registry.read().unwrap();
        cfg.providers
            .iter()
            .filter(|(id, _)| !model_policy::retired_provider(id))
            .map(|(id, pcfg)| {
                let backend = reg.get(id);
                (id.clone(), pcfg.clone(), backend)
            })
            .collect()
    };

    let results = crate::provider_probes::read(
        state,
        mode,
        backends.iter().filter_map(|(id, cfg, backend)| {
            backend
                .as_ref()
                .filter(|_| cfg.enabled)
                .map(|b| (id.as_str(), cfg, b))
        }),
    )
    .await;
    backends
        .into_iter()
        .map(|(id, pcfg, backend)| {
            let capabilities = backend.as_ref().map(|b| b.capabilities());
            let reading = results.get(&id);
            let refreshing = reading.is_some_and(|r| r.refreshing);
            let snapshot = reading.and_then(|r| r.value.as_deref());
            let checked_at = snapshot.and_then(|s| s.checked_at.clone());
            let enabled = pcfg.enabled && backend.is_some();
            let stale = mode == ReadMode::Cached || refreshing;
            let health_stale = enabled && (stale || snapshot.is_none_or(|s| s.health_stale));
            let models_stale = enabled && (stale || snapshot.is_none_or(|s| s.models_stale));
            let (health, mut models) = match snapshot {
                Some(s) => (s.health.clone(), s.models.clone()),
                None => {
                    let message = if !pcfg.enabled {
                        "Provider disabled"
                    } else if backend.is_none() {
                        "Adapter not enabled"
                    } else {
                        "Checking provider"
                    };
                    (crate::provider_probes::unavailable(message), Vec::new())
                }
            };
            let registry = state.registry.read().unwrap();
            models.retain(|m| {
                model_policy::allowed_model(m) && registry.validate_model(&id, &m.model_id).is_ok()
            });
            let display_name = pcfg.display_label(&id);
            let billing_mode = pcfg.resolved_billing_mode().to_string();
            let is_builtin = is_builtin_provider(&id);
            ProviderBootstrap {
                id: id.clone(),
                display_name,
                enabled: pcfg.enabled,
                is_builtin,
                transport: pcfg.transport,
                billing_mode,
                binary: pcfg.binary.map(|p| p.display().to_string()),
                base_url: pcfg.base_url,
                api_key_env: pcfg.api_key_env,
                api_key_file: pcfg.api_key_file,
                default_effort: pcfg.default_effort,
                model_catalog: pcfg
                    .model_catalog
                    .into_iter()
                    .filter(|m| registry.validate_model(&id, m).is_ok())
                    .collect(),
                credits_balance_usd: pcfg.credits_balance_usd,
                input_price_per_mtok: pcfg.input_price_per_mtok,
                output_price_per_mtok: pcfg.output_price_per_mtok,
                timeouts: pcfg.timeouts,
                tool_limits: pcfg.tool_limits,
                capabilities,
                health,
                models,
                checked_at,
                refreshing,
                health_stale,
                models_stale,
            }
        })
        .collect()
}

#[derive(Default, Deserialize)]
struct BootstrapQuery {
    #[serde(default)]
    compact: bool,
}

async fn get_bootstrap(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<BootstrapQuery>,
) -> Response {
    let workspaces = match state.db.list_workspaces() {
        Ok(v) => v,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let cfg = state.config.read().unwrap().clone();
    let mode = if query.compact {
        ReadMode::Cached
    } else {
        ReadMode::Background
    };
    let providers = provider_snapshot(&state, &cfg, mode).await;
    let quotas = state.quotas.snapshot(&cfg);
    // Never cache transcripts. Reconnects must see turns completed since the last request.
    let raw_sessions = match state.db.list_sessions() {
        Ok(v) => v,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let sessions = raw_sessions
        .into_iter()
        .map(|s| build_session_view(&state, &cfg, s))
        .collect();
    let usage_events = match state.db.list_usage_events() {
        Ok(v) => v,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };

    let workflows = state.workflows.list_available();
    let active_runs = if query.compact {
        match state
            .db
            .run_summaries(&cockpit_core::store::RunSummaryQuery {
                active: Some(true),
                limit: Some(100),
                ..Default::default()
            }) {
            Ok(page) => Some(page),
            Err(_) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage_error",
                    "Could not load active workflows",
                )
            }
        }
    } else {
        None
    };
    let workflow_runs = match if query.compact {
        Ok(Vec::new())
    } else {
        state.db.list_workflow_runs()
    } {
        Ok(v) => v,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let skill_dirs: Vec<String> = cfg
        .skill_dirs
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let first_ws_root = workspaces.first().map(|w| PathBuf::from(&w.root_path));
    let skills = state.workflows.list_skills(first_ws_root.as_deref());
    let permission_profiles = cfg.effective_permission_profiles();
    let default_permission_profile = cfg
        .default_permission_profile
        .clone()
        .or_else(|| Some("workspace_edit_supervised".into()));

    Json(BootstrapPayload {
        workspaces,
        sessions,
        usage_events,
        providers,
        quotas,
        workflows,
        workflow_runs,
        active_runs,
        skill_dirs,
        skills,
        timeouts: cfg.timeouts,
        permission_profiles,
        default_permission_profile,
        continuation: cfg.continuation,
        budgets: cfg.budgets,
        tool_limits: cfg.tool_limits,
    })
    .into_response()
}

async fn get_session(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
) -> Response {
    let session = match state.db.get_session(&session_id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Session '{session_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let cfg = state.config.read().unwrap().clone();
    Json(build_session_view(&state, &cfg, session)).into_response()
}

async fn create_session(
    State(state): State<Arc<DaemonState>>,
    Json(body): Json<CreateSessionBody>,
) -> Response {
    if let Err(message) = check_choice(
        &state,
        body.active_provider.as_deref().unwrap_or_default(),
        body.active_model.as_deref().unwrap_or_default(),
    ) {
        return model_policy_error(message);
    }
    if let Some(ref eff) = body.reasoning_effort {
        if !is_valid_reasoning_effort(eff) {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_reasoning_effort",
                format!(
                    "Invalid reasoning_effort '{eff}'. Expected 'low', 'medium', 'high', or 'xhigh'."
                ),
            );
        }
    }
    let wants_worktree = body.worktree.as_ref().is_some_and(|w| w.enabled);
    if !wants_worktree {
        return match state.db.create_session_with_effort(
            None,
            body.workspace_id.as_deref(),
            body.mode,
            &body.title,
            body.active_provider.as_deref(),
            body.active_model.as_deref(),
            body.reasoning_effort.as_deref(),
        ) {
            Ok(session) => {
                if body.mode == Mode::Work {
                    if let Some(ws) = session.workspace_id.as_deref()
                        .and_then(|id| state.db.get_workspace(id).ok().flatten())
                    {
                        warm_workspace(&state, &ws, StdPath::new(&ws.root_path));
                    }
                }
                let cfg = state.config.read().unwrap().clone();
                (StatusCode::CREATED, Json(build_session_view(&state, &cfg, session)))
                    .into_response()
            }
            Err(e) => error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            ),
        };
    }

    if body.mode != Mode::Work {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "work_mode_required",
            "Session worktrees are only supported in Work mode.",
        );
    }
    let Some(ws_id) = body
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workspace_required",
            "Session worktrees require a workspace_id.",
        );
    };
    let ws = match state.db.get_workspace(ws_id) {
        Ok(Some(w)) => w,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Workspace '{ws_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };

    let wt_req = body.worktree.unwrap_or_default();
    let session_id = new_id();
    let (wt_root, branch_prefix) = {
        let cfg = state.config.read().unwrap();
        (
            cfg.worktrees
                .resolve_root_dir(&state.data_dir, &state.home_dir),
            cfg.worktrees.branch_prefix.clone(),
        )
    };
    let target_path = match WorktreeManager::session_worktree_path(&wt_root, &ws.id, &session_id) {
        Ok(p) => p,
        Err(e) => {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_worktree",
                e.to_string(),
            )
        }
    };
    let base_ref = wt_req
        .base_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("HEAD")
        .to_string();
    let branch = if wt_req.detached {
        None
    } else {
        Some(
            wt_req
                .branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| {
                    WorktreeManager::default_session_branch(&branch_prefix, &session_id)
                }),
        )
    };

    let repo_root = PathBuf::from(&ws.root_path);
    let prov = match state
        .worktrees
        .create_worktree(
            repo_root.clone(),
            wt_root,
            target_path,
            base_ref.clone(),
            branch,
            wt_req.detached,
            wt_req.fetch_before_create,
        )
        .await
    {
        Ok(p) => p,
        Err(e) => {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "worktree_create_failed",
                e.to_string(),
            )
        }
    };

    let mut session = match state.db.create_session_with_effort(
        Some(&session_id),
        Some(&ws.id),
        body.mode,
        &body.title,
        body.active_provider.as_deref(),
        body.active_model.as_deref(),
        body.reasoning_effort.as_deref(),
    ) {
        Ok(s) => s,
        Err(e) => {
            let _ = state
                .worktrees
                .cleanup_worktree(
                    repo_root,
                    prov.path,
                    prov.branch,
                    Some(base_ref),
                    WorktreeCleanupOptions {
                        check_dirty: false,
                        delete_branch: true,
                        delete_if_unmodified: true,
                    },
                )
                .await;
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            );
        }
    };

    let wt_path_str = prov.path.display().to_string();
    if let Err(e) = state.db.set_session_worktree(
        &session.id,
        &wt_path_str,
        prov.branch.as_deref(),
        &base_ref,
        "active",
    ) {
        let _ = state.db.delete_session(&session.id);
        let _ = state
            .worktrees
            .cleanup_worktree(
                repo_root,
                prov.path,
                prov.branch,
                Some(base_ref),
                WorktreeCleanupOptions {
                    check_dirty: false,
                    delete_branch: true,
                    delete_if_unmodified: true,
                },
            )
            .await;
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        );
    }

    warm_workspace(&state, &ws, StdPath::new(&wt_path_str));
    session.worktree_path = Some(wt_path_str);
    session.worktree_branch = prov.branch;
    session.worktree_base_ref = Some(base_ref);
    session.worktree_status = Some("active".into());
    let cfg = state.config.read().unwrap().clone();
    (StatusCode::CREATED, Json(build_session_view(&state, &cfg, session))).into_response()
}

async fn attach_session_worktree(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
    body: Option<Json<SessionWorktreeRequest>>,
) -> Response {
    let wt_req = body.map(|b| b.0).unwrap_or(SessionWorktreeRequest {
        enabled: true,
        ..Default::default()
    });
    let session = match state.db.get_session_meta(&session_id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Session '{session_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };

    if session.mode != "work" {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "work_mode_required",
            "Session worktrees are only supported in Work mode.",
        );
    }
    if session.worktree_path.is_some() && session.worktree_status.as_deref() != Some("cleaned") {
        return error_response(
            StatusCode::CONFLICT,
            "worktree_already_active",
            format!("Session '{session_id}' already has an active worktree."),
        );
    }
    if session.message_count > 0
        || state.turns.active_turn_id(&session_id).is_some()
        || state
            .db
            .has_blocking_workflow_run(&session_id)
            .unwrap_or(false)
    {
        return error_response(
            StatusCode::CONFLICT,
            "session_not_idle_empty",
            "A worktree can only be attached to an idle Work session before its first turn.",
        );
    }
    let Some(ws_id) = session.workspace_id.as_deref() else {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workspace_required",
            "Attach a workspace before enabling a worktree on this session.",
        );
    };
    let ws = match state.db.get_workspace(ws_id) {
        Ok(Some(w)) => w,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Workspace '{ws_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };

    let (wt_root, branch_prefix) = {
        let cfg = state.config.read().unwrap();
        (
            cfg.worktrees
                .resolve_root_dir(&state.data_dir, &state.home_dir),
            cfg.worktrees.branch_prefix.clone(),
        )
    };
    let target_path = match WorktreeManager::session_worktree_path(&wt_root, &ws.id, &session_id) {
        Ok(p) => p,
        Err(e) => {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_worktree",
                e.to_string(),
            )
        }
    };
    let base_ref = wt_req
        .base_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("HEAD")
        .to_string();
    let branch = if wt_req.detached {
        None
    } else {
        Some(
            wt_req
                .branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| {
                    WorktreeManager::default_session_branch(&branch_prefix, &session_id)
                }),
        )
    };

    let prov = match state
        .worktrees
        .create_worktree(
            PathBuf::from(&ws.root_path),
            wt_root,
            target_path,
            base_ref.clone(),
            branch,
            wt_req.detached,
            wt_req.fetch_before_create,
        )
        .await
    {
        Ok(p) => p,
        Err(e) => {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "worktree_create_failed",
                e.to_string(),
            )
        }
    };

    let wt_path_str = prov.path.display().to_string();
    if let Err(e) = state.db.set_session_worktree(
        &session_id,
        &wt_path_str,
        prov.branch.as_deref(),
        &base_ref,
        "active",
    ) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        );
    }

    match state.db.get_session(&session_id) {
        Ok(Some(updated)) => (StatusCode::OK, Json(updated)).into_response(),
        Ok(None) => error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Session '{session_id}' not found."),
        ),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

async fn cleanup_session_worktree(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
    body: Option<Json<WorktreeCleanupBody>>,
) -> Response {
    let opts_body = body.map(|b| b.0).unwrap_or_default();
    let session = match state.db.get_session_meta(&session_id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Session '{session_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };

    let Some(wt_path) = session.worktree_path.as_deref() else {
        return error_response(
            StatusCode::NOT_FOUND,
            "worktree_not_found",
            format!("Session '{session_id}' does not have a worktree."),
        );
    };

    if state.turns.active_turn_id(&session_id).is_some()
        || state
            .db
            .has_blocking_workflow_run(&session_id)
            .unwrap_or(false)
    {
        return error_response(
            StatusCode::CONFLICT,
            "session_busy",
            "Cannot clean up worktree while a turn or workflow run is active on this session.",
        );
    }

    let ws_root = session
        .workspace_id
        .as_deref()
        .and_then(|wid| state.db.get_workspace(wid).ok().flatten())
        .map(|w| PathBuf::from(w.root_path))
        .unwrap_or_else(|| PathBuf::from(wt_path));

    let outcome = state
        .worktrees
        .cleanup_worktree(
            ws_root,
            PathBuf::from(wt_path),
            session.worktree_branch.clone(),
            session.worktree_base_ref.clone(),
            WorktreeCleanupOptions {
                check_dirty: !opts_body.force,
                delete_branch: opts_body.delete_branch,
                delete_if_unmodified: false,
            },
        )
        .await;

    match outcome {
        WorktreeCleanupOutcome::Cleaned => {
            let cleaned_at = now_iso();
            let _ =
                state
                    .db
                    .update_session_worktree_status(&session_id, "cleaned", Some(&cleaned_at));
            match state.db.get_session(&session_id) {
                Ok(Some(updated)) => (StatusCode::OK, Json(updated)).into_response(),
                _ => StatusCode::NO_CONTENT.into_response(),
            }
        }
        WorktreeCleanupOutcome::RetainedDirty => {
            let _ = state
                .db
                .update_session_worktree_status(&session_id, "retained_dirty", None);
            error_response(
                StatusCode::CONFLICT,
                "worktree_dirty",
                "Session worktree has uncommitted changes. Re-run with force=true to remove it anyway.",
            )
        }
        WorktreeCleanupOutcome::Failed(err) => {
            let _ = state
                .db
                .update_session_worktree_status(&session_id, "cleanup_failed", None);
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "worktree_cleanup_failed",
                err,
            )
        }
    }
}

async fn patch_session(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
    Json(body): Json<PatchSessionBody>,
) -> Response {
    if let Err(message) = check_choice(
        &state,
        body.provider_id.as_deref().unwrap_or_default(),
        body.model_id.as_deref().unwrap_or_default(),
    ) {
        return model_policy_error(message);
    }
    if let Some(ref effort_opt) = body.reasoning_effort {
        if let Some(ref eff) = effort_opt {
            if !is_valid_reasoning_effort(eff) {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_reasoning_effort",
                    format!(
                        "Invalid reasoning_effort '{eff}'. Expected 'low', 'medium', 'high', or 'xhigh'."
                    ),
                );
            }
        }
    }

    if body.mode.is_some() || body.workspace_id.is_some() {
        if let Ok(Some(meta)) = state.db.get_session_meta(&session_id) {
            let has_active_wt =
                meta.worktree_path.is_some() && meta.worktree_status.as_deref() != Some("cleaned");
            if has_active_wt {
                let switching_to_chat = body.mode == Some(Mode::Chat);
                let changing_ws = body.workspace_id.is_some()
                    && body.workspace_id.as_deref() != meta.workspace_id.as_deref();
                if switching_to_chat || changing_ws {
                    return error_response(
                        StatusCode::CONFLICT,
                        "worktree_active",
                        "Cannot switch mode to Chat or change workspace while a session worktree is active.",
                    );
                }
            }
        }
    }

    if let Some(title) = body.title {
        if let Err(e) = state.db.rename_session(&session_id, &title) {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            );
        }
    }
    if let (Some(provider_id), Some(model_id)) = (body.provider_id, body.model_id) {
        if let Err(e) = state
            .db
            .update_session_model(&session_id, &provider_id, &model_id)
        {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            );
        }
    }
    if let Some(mode) = body.mode {
        if let Err(e) =
            state
                .db
                .update_session_mode(&session_id, mode, body.workspace_id.as_deref())
        {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            );
        }
    }
    if let Some(effort_opt) = body.reasoning_effort {
        if let Err(e) = state
            .db
            .update_session_effort(&session_id, effort_opt.as_deref())
        {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            );
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn delete_session(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
    Query(query): Query<DeleteSessionQuery>,
) -> Response {
    let maybe_meta = match state.db.get_session_meta(&session_id) {
        Ok(m) => m,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };

    if query.cleanup_worktree {
        if let Some(ref meta) = maybe_meta {
            if let Some(ref wt_path) = meta.worktree_path {
                if meta.worktree_status.as_deref() != Some("cleaned")
                    && StdPath::new(wt_path).is_dir()
                {
                    if !query.force
                        && cockpit_core::is_worktree_dirty(StdPath::new(wt_path)).unwrap_or(false)
                    {
                        return error_response(
                            StatusCode::CONFLICT,
                            "worktree_dirty",
                            "Session worktree has uncommitted changes. Pass force=true to delete anyway or cleanup_worktree=false to keep the worktree on disk.",
                        );
                    }
                    state.workflows.stop_session_for_delete(&session_id).await;
                    state.turns.cancel_session(&session_id);
                    let ws_root = meta
                        .workspace_id
                        .as_deref()
                        .and_then(|wid| state.db.get_workspace(wid).ok().flatten())
                        .map(|w| PathBuf::from(w.root_path))
                        .unwrap_or_else(|| PathBuf::from(wt_path));
                    let outcome = state
                        .worktrees
                        .cleanup_worktree(
                            ws_root,
                            PathBuf::from(wt_path),
                            meta.worktree_branch.clone(),
                            meta.worktree_base_ref.clone(),
                            WorktreeCleanupOptions {
                                check_dirty: !query.force,
                                delete_branch: query.delete_branch,
                                delete_if_unmodified: true,
                            },
                        )
                        .await;
                    if let WorktreeCleanupOutcome::RetainedDirty = outcome {
                        return error_response(
                            StatusCode::CONFLICT,
                            "worktree_dirty",
                            "Session worktree has uncommitted changes. Pass force=true to delete anyway or cleanup_worktree=false to keep the worktree on disk.",
                        );
                    }
                }
            }
        }
    }

    state.workflows.stop_session_for_delete(&session_id).await;
    state.turns.cancel_session(&session_id);
    match state.db.delete_session(&session_id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

async fn invalidate_binding(
    State(state): State<Arc<DaemonState>>,
    Path(binding_id): Path<String>,
) -> Response {
    match state.db.invalidate_binding(&binding_id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

fn local_response<T: Serialize>(result: Result<T, String>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) if error.starts_with("model_policy:") => model_policy_error(error),
        Err(error) => error_response(StatusCode::BAD_REQUEST, "invalid_edit", error),
    }
}

async fn read_wiki(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    local_response(state.db.wiki(&id))
}
async fn edit_wiki(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Json(edit): Json<cockpit_core::store::knowledge::WikiEdit>,
) -> Response {
    local_response(state.db.edit_wiki(&id, edit))
}
async fn board_version(
    State(state): State<Arc<DaemonState>>,
    Path((driver, id, version)): Path<(String, String, u32)>,
) -> Response {
    local_response(
        state
            .db
            .board_version(&driver, cockpit_core::store::plan::Pin { id, version }),
    )
}

async fn edit_plan(
    State(state): State<Arc<DaemonState>>,
    Path(driver): Path<String>,
    Json(edit): Json<cockpit_core::store::plan::Change>,
) -> Response {
    let job = match state.db.change_plan(&driver, edit) {
        Ok(job) => job,
        Err(e) => return error_response(StatusCode::CONFLICT, "plan_conflict", e),
    };
    if let Some(job) = job {
        // The daemon owns a claimed task even if the viewing window closes.
        let owner = state.clone();
        let id = driver.clone();
        tokio::spawn(async move {
            let result = run_plan_task(owner.clone(), &id, &job).await;
            if owner.db.finish_plan_task(&id, &job, result).is_err() {
                eprintln!("Unable to persist Board task completion");
            }
        });
    }
    board_response(&state, &driver)
}

async fn run_plan_task(
    state: Arc<DaemonState>,
    driver: &str,
    job: &cockpit_core::store::plan::Dispatch,
) -> Result<String, String> {
    let body = ConsultBody {
        driver_id: Some(driver.into()),
        thread: None,
        agent: Some(job.role.name.clone()),
        session_policy: cockpit_core::store::consultations::Policy::Fresh,
        preview: false,
        reply_only: true,
        provider_id: job.role.provider.clone(),
        model_id: job.role.model.clone(),
        user_text: job.prompt.clone(),
        workspace_access: Some(job.role.workspace_access),
        workspace_root: None,
        permission_profile: job.role.permission_profile.clone(),
        fresh_context: true,
        exclude_implementer_conclusions: false,
        timeouts: None,
        tool_limits: None,
        milestone_id: None,
        delegation_id: None,
    };
    adviser_reply(
        consult_inner(
            state,
            body,
            Some(&job.role),
            None,
            Some(&job.id),
            ConsultInvocationContext::default(),
        ),
        None,
    )
    .await
}

// Keep the same error, accounting and cancellation behavior for dispatched jobs,
// explicit wakeups and Board revisions. Only worker jobs have an assignment.
async fn adviser_reply(
    call: impl std::future::Future<Output = Response>,
    mut guard: Option<collaboration::Assignment>,
) -> Result<String, String> {
    let response = tokio::select! {
        r = call => r,
        _ = collaboration::stopped(&guard) => return Err("Worker stopped".into()),
    };
    let ok = response.status().is_success();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .map_err(|_| "Result too large.")?;
    let data: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "Malformed adviser reply.")?;
    if let Some(g) = &mut guard {
        g.finish(&data, ok)?;
    }
    if !ok {
        return Err(data["error"]["message"]
            .as_str()
            .unwrap_or("Consultation failed")
            .into());
    }
    if let Some(error) = data["failure"].as_str() {
        if data["tool_limit_reached"].as_bool() == Some(true) {
            if let Some(answer) = data["answer"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Err(format!("{error}\n\n{answer}"));
            }
        }
        return Err(error.into());
    }
    data["answer"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "No answer returned.".into())
}

async fn read_board_artifact(
    State(state): State<Arc<DaemonState>>,
    Path((id, card)): Path<(String, String)>,
) -> Response {
    local_response(state.db.board_artifact(&id, &card))
}

fn board_response(state: &DaemonState, id: &str) -> Response {
    match state.db.board(id) {
        Ok(board) => {
            let val = serde_json::to_value(&board).unwrap_or(serde_json::Value::Null);
            Json(augment_board_or_progress(state, id, val)).into_response()
        }
        Err(error) if error.starts_with("model_policy:") => model_policy_error(error),
        Err(error) => error_response(StatusCode::BAD_REQUEST, "invalid_edit", error),
    }
}

async fn read_board(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    board_response(&state, &id)
}
async fn edit_board(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Json(edit): Json<cockpit_core::store::knowledge::BoardEdit>,
) -> Response {
    if let cockpit_core::store::knowledge::BoardEdit::Role { role } = &edit {
        if let Err(message) = check_choice(&state, &role.provider, &role.model) {
            return model_policy_error(message);
        }
    }
    match state.db.edit_board(&id, edit) {
        Ok(board) => {
            let val = serde_json::to_value(&board).unwrap_or(serde_json::Value::Null);
            Json(augment_board_or_progress(&state, &id, val)).into_response()
        }
        Err(error) => error_response(StatusCode::BAD_REQUEST, "invalid_edit", error),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConsultBody {
    driver_id: Option<String>,
    thread: Option<String>,
    agent: Option<String>,
    #[serde(default)]
    session_policy: cockpit_core::store::consultations::Policy,
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    reply_only: bool,
    provider_id: String,
    model_id: String,
    user_text: String,
    #[serde(default)]
    workspace_access: Option<RoleWorkspaceAccess>,
    #[serde(default)]
    workspace_root: Option<String>,
    #[serde(default)]
    permission_profile: Option<String>,
    #[serde(default)]
    fresh_context: bool,
    #[serde(default)]
    exclude_implementer_conclusions: bool,
    #[serde(default)]
    timeouts: Option<DeadlineConfig>,
    #[serde(default)]
    tool_limits: Option<ToolLimitPolicy>,
    #[serde(default)]
    milestone_id: Option<String>,
    #[serde(default)]
    delegation_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ConsultInvocationContext {
    pub parent_profile: Option<PermissionProfile>,
    pub parent_delegation_id: Option<String>,
    pub delegation_depth: u32,
    pub timeout_source: Option<TimeoutSource>,
    pub stage: Option<String>,
    pub is_retry: bool,
    pub force_no_continuation: bool,
}

// A disconnected client or deadline must only cancel this specific turn.
struct ConsultGuard(Arc<cockpit_core::TurnExecutor>, String, String);

impl Drop for ConsultGuard {
    fn drop(&mut self) {
        self.0.cancel_turn(&self.1, &self.2);
    }
}

struct ThreadGuard(Arc<DaemonState>, String);

impl Drop for ThreadGuard {
    fn drop(&mut self) {
        self.0.consult_locks.lock().unwrap().remove(&self.1);
    }
}

mod collaboration;
mod configure;
struct DriverTeam {
    acp: bool,
    state: Arc<DaemonState>,
    driver: String,
    roles: Vec<cockpit_core::store::knowledge::Role>,
    primary: (String, String),
    parent_profile: PermissionProfile,
    milestone_id: Option<String>,
    parent_delegation_id: Option<String>,
    delegation_depth: u32,
    tool_limits: ToolLimitsConfig,
}

impl cockpit_core::team::Adviser for DriverTeam {
    fn target(&self, role: &str) -> Option<(&str, &str)> {
        if role == "@driver" {
            return Some((&self.primary.0, &self.primary.1));
        }
        self.roles
            .iter()
            .find(|r| r.name == role)
            .map(|r| (r.provider.as_str(), r.model.as_str()))
    }
    fn ask(&self, mut job: cockpit_core::team::Job) -> cockpit_core::BackendFuture<'_, String> {
        Box::pin(async move {
            if self.acp && !self.state.db.acp_roles(&self.driver)? {
                return Err("Board delegation was disabled.".into());
            }
            let role = if job.worker.is_some() && job.role == "@driver" {
                None
            } else {
                Some(
                    self.roles
                        .iter()
                        .find(|r| r.name == job.role)
                        .ok_or("Unassigned role")?,
                )
            };
            let (provider, model) = role
                .map(|r| (&r.provider, &r.model))
                .unwrap_or((&self.primary.0, &self.primary.1));
            let call = collaboration::Call {
                provider: provider.clone(),
                model: model.clone(),
                role: role.cloned(),
                worker: job.worker.take(),
                job,
                milestone_id: self.milestone_id.clone(),
                parent_delegation_id: self.parent_delegation_id.clone(),
                delegation_depth: self.delegation_depth + 1,
                parent_profile: Some(self.parent_profile.clone()),
                tool_limits: None,
            };
            Ok(call
                .prepare(self.state.clone(), self.driver.clone(), false)?
                .await?)
        })
    }
}

fn worker_context(agent: &str, worker: &cockpit_core::team::Worker) -> String {
    let access = match (&worker.root, worker.readonly) {
        (None, _) => "Chat only. No project access.",
        (_, true) => "Read only. Use available baseline files and supplied diffs. Never edit.",
        (_, false) => "Edit only your Git worktree. No branch switches, merges, pushes or changes to other checkouts. Leave edits for manual review.",
    };
    let mut text = format!("You are {agent}. Own task only. No delegation. {access} Report only observed evidence and gaps. Conclude with an explicit status line: STATUS: completed (or STATUS: incomplete / STATUS: blocked if unfinished). Other assignments are context only:\n{}\n\n",worker.board);
    if !worker.worktree_targets.is_empty()
        || !worker.approved_checks.is_empty()
        || worker.independent_review
    {
        if worker.independent_review {
            text.push_str("Independent verification mode: form conclusions directly from the worktrees and acceptance criteria.\n");
        }
        if !worker.approved_checks.is_empty() {
            text.push_str(&format!("Approved checks: {}\n", json!(worker.approved_checks)));
        }
        if !worker.worktree_targets.is_empty() {
            let summaries: Vec<_> = worker
                .worktree_targets
                .iter()
                .map(|t| {
                    json!({
                        "worker_name": t.worker_name,
                        "worktree_path": t.worktree_path,
                        "branch": t.branch,
                        "base_commit": t.base_commit,
                    })
                })
                .collect();
            text.push_str(&format!("Worktree targets: {}\n", json!(summaries)));
        }
        text.push('\n');
    }
    text
}

async fn consult(State(state): State<Arc<DaemonState>>, Json(body): Json<ConsultBody>) -> Response {
    consult_inner(
        state,
        body,
        None,
        None,
        None,
        ConsultInvocationContext::default(),
    )
    .await
}

fn replays_http_history(transport: &str) -> bool {
    matches!(
        transport,
        "openai_compat" | "chatgpt_plan" | "grok_oauth" | "grok_api"
    )
}

async fn consult_inner(
    state: Arc<DaemonState>,
    body: ConsultBody,
    expected: Option<&cockpit_core::store::knowledge::Role>,
    worker: Option<cockpit_core::team::Worker>,
    plan_task: Option<&str>,
    ctx: ConsultInvocationContext,
) -> Response {
    if let Err(message) =
        model_policy::validate_explicit_selection(&body.provider_id, &body.model_id)
    {
        return model_policy_error(message);
    }
    use cockpit_core::store::{consultations::Thread, sha256_hex};
    let ConsultBody {
        driver_id,
        thread,
        agent,
        mut session_policy,
        preview,
        reply_only,
        provider_id,
        model_id,
        mut user_text,
        workspace_access,
        workspace_root,
        permission_profile: req_permission_profile,
        fresh_context,
        exclude_implementer_conclusions,
        timeouts: req_timeouts,
        tool_limits: req_tool_limits,
        milestone_id: req_milestone_id,
        delegation_id: req_delegation_id,
    } = body;
    if model_id.trim().is_empty() || user_text.trim().is_empty() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_consult",
            "Model and prompt required",
        );
    }
    let agent = agent.unwrap_or_else(|| "default".into());
    if agent.trim().is_empty()
        || agent.len() > 80
        || agent.chars().any(char::is_control)
        || (driver_id.is_some() && thread.is_some())
        || thread
            .as_ref()
            .is_some_and(|t| t.len() < 16 || t.len() > 128)
    {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "Invalid adviser name or conversation scope",
        );
    }
    if fresh_context || exclude_implementer_conclusions {
        session_policy = cockpit_core::store::consultations::Policy::Fresh;
    }
    if exclude_implementer_conclusions {
        user_text = strip_implementer_conclusions(&user_text);
    }

    let cfg_snapshot = state.config.read().unwrap().clone();
    let Some(provider_cfg) = cfg_snapshot.providers.get(&provider_id).filter(|p| p.enabled) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "provider_disabled",
            "Unknown or disabled provider",
        );
    };
    let Some(backend) = state.registry.read().unwrap().get(&provider_id) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "provider_unavailable",
            "Provider unavailable",
        );
    };

    if let Err(message) = backend.validate_model(&model_id) {
        return model_policy_error(message);
    }
    let mut adviser_context = String::new();
    let mut scope = serde_json::Value::Null;
    let mut effective_workspace_access = workspace_access.unwrap_or(RoleWorkspaceAccess::None);
    let mut child_profile: Option<PermissionProfile> = None;
    let mut child_overrides: Option<PermissionOverride> = None;
    let mut resolved_role_name: Option<String> = None;

    if let Some(ref parent) = driver_id {
        let Ok(Some(parent_meta)) = state.db.get_session_meta(parent) else {
            return error_response(
                StatusCode::NOT_FOUND,
                "driver_missing",
                "Driver session not found",
            );
        };
        let parent_mode = parent_meta.mode.clone();
        let Ok(wiki) = state.db.wiki(parent) else {
            return error_response(
                StatusCode::NOT_FOUND,
                "driver_missing",
                "Driver session not found",
            );
        };
        let Ok(roles) = state.db.roles(parent) else {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "roles_unavailable",
                "Cannot load adviser roles",
            );
        };
        let role = if worker.is_some() {
            expected.and_then(|e| roles.iter().find(|r| r.name == e.name))
        } else {
            roles.iter().find(|r| r.name == agent)
        };
        if expected.is_some_and(|snapshot| Some(snapshot) != role) {
            return error_response(
                StatusCode::CONFLICT,
                "role_changed",
                "Role changed during this turn. Review the board and retry.",
            );
        }
        if let Some(r) = role {
            if r.provider != provider_id || r.model != model_id {
                return error_response(
                    StatusCode::CONFLICT,
                    "role_mismatch",
                    "Choose the model assigned to this role or another adviser name.",
                );
            }
            resolved_role_name = Some(r.name.clone());
            adviser_context = format!("Assigned role: {}\n{}\n\n", r.name, r.instructions);
        }

        if let Some(w) = &worker {
            effective_workspace_access = if w.root.is_none() {
                RoleWorkspaceAccess::None
            } else if w.readonly {
                RoleWorkspaceAccess::ReadOnly
            } else {
                RoleWorkspaceAccess::WorkspaceWrite
            };
        } else if workspace_access.is_none() {
            effective_workspace_access = role
                .map(|r| r.workspace_access)
                .unwrap_or(RoleWorkspaceAccess::None);
        }

        let parent_profile = if let Some(ref p) = ctx.parent_profile {
            p.clone()
        } else {
            match resolve_session_permissions(&cfg_snapshot, &state.db, parent, None, None) {
                Ok((p, ovr, _)) => {
                    child_overrides = ovr;
                    p
                }
                Err((status, code, msg)) => return error_response(status, code, msg),
            }
        };

        if effective_workspace_access == RoleWorkspaceAccess::WorkspaceWrite
            && (parent_profile.workspace_write == PolicyAction::Deny || parent_mode == "chat")
        {
            return error_response(
                StatusCode::FORBIDDEN,
                "permission_escalation_denied",
                "Child assignment cannot escalate to workspace_write from a read-only or chat parent session.",
            );
        }

        let requested_profile_name = req_permission_profile
            .as_deref()
            .or_else(|| role.and_then(|r| r.permission_profile.as_deref()));
        let base_child = if let Some(name) = requested_profile_name.map(str::trim).filter(|s| !s.is_empty()) {
            let profiles = cfg_snapshot.effective_permission_profiles();
            let Some(found) = profiles.get(name) else {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "unknown_permission_profile",
                    format!("Unknown permission profile '{name}'."),
                );
            };
            found.clone()
        } else if effective_workspace_access == RoleWorkspaceAccess::WorkspaceWrite {
            parent_profile.clone()
        } else {
            PermissionProfile::read_only()
        };

        let mut clamped = clamp_child_permission_profile(&parent_profile, &base_child);
        if effective_workspace_access != RoleWorkspaceAccess::WorkspaceWrite {
            clamped = clamp_child_permission_profile(&PermissionProfile::read_only(), &clamped);
        }
        child_profile = Some(clamped);

        scope = json!([wiki.workspace_id, wiki.enabled && wiki.advisers, role]);
        if let Some(id) = plan_task {
            scope = json!([scope, "plan", id]);
        }
        if let Some(w) = &worker {
            scope = json!([scope, w.run, w.root, w.readonly, w.independent_review]);
            adviser_context.push_str(&worker_context(&agent, w));
        }
        if exclude_implementer_conclusions {
            adviser_context.push_str(
                "Independent review mode: implementer narrative conclusions have been withheld. Assess only directly observed files, diffs, and objective evidence.\n\n",
            );
        } else {
            adviser_context.push_str(&wiki.recall(&user_text, true));
        }
    } else if effective_workspace_access != RoleWorkspaceAccess::None {
        let base = if let Some(name) = req_permission_profile.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let profiles = cfg_snapshot.effective_permission_profiles();
            let Some(found) = profiles.get(name) else {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "unknown_permission_profile",
                    format!("Unknown permission profile '{name}'."),
                );
            };
            found.clone()
        } else if effective_workspace_access == RoleWorkspaceAccess::ReadOnly {
            PermissionProfile::read_only()
        } else {
            cfg_snapshot.resolve_permission_profile(None)
        };
        let clamped = if effective_workspace_access == RoleWorkspaceAccess::ReadOnly {
            clamp_child_permission_profile(&PermissionProfile::read_only(), &base)
        } else {
            base
        };
        child_profile = Some(clamped);
    }

    let validated_workspace_root = if effective_workspace_access != RoleWorkspaceAccess::None {
        let requested = workspace_root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| worker.as_ref().and_then(|w| w.root.as_ref().map(|p| p.display().to_string())));
        let root_path = match validate_workspace_root_path(
            &state,
            driver_id.as_deref(),
            requested.as_deref(),
            worker.as_ref(),
        ) {
            Ok(p) => p,
            Err(resp) => return resp,
        };
        if let Some(w) = &worker {
            for target in &w.worktree_targets {
                let t_str = target.worktree_path.display().to_string();
                if let Err(resp) = validate_workspace_root_path(
                    &state,
                    driver_id.as_deref(),
                    Some(&t_str),
                    Some(w),
                ) {
                    return resp;
                }
            }
        }
        if effective_workspace_access == RoleWorkspaceAccess::ReadOnly
            && !backend.capabilities().supports_readonly_sandbox
        {
            return error_response(
                StatusCode::FORBIDDEN,
                "readonly_sandbox_unsupported",
                format!(
                    "Provider '{provider_id}' does not support read-only sandbox enforcement."
                ),
            );
        }
        if let Some(ref prof) = child_profile {
            let eff = match child_overrides {
                Some(ref ovr) => prof.with_overrides(ovr),
                None => prof.clone(),
            };
            if let Err(gaps) = check_enforcement(&eff, &backend.capabilities().sandbox) {
                return error_response(
                    StatusCode::FORBIDDEN,
                    "sandbox_enforcement_failed",
                    format!(
                        "Strict permission enforcement failed for profile '{}': {}",
                        eff.name,
                        gaps.join("; ")
                    ),
                );
            }
        }
        Some(root_path)
    } else {
        if let Some(ref prof) = child_profile {
            if let Err(gaps) = check_enforcement(prof, &backend.capabilities().sandbox) {
                return error_response(
                    StatusCode::FORBIDDEN,
                    "sandbox_enforcement_failed",
                    format!(
                        "Strict permission enforcement failed for profile '{}': {}",
                        prof.name,
                        gaps.join("; ")
                    ),
                );
            }
        }
        None
    };

    if effective_workspace_access != RoleWorkspaceAccess::None {
        scope = json!([
            scope,
            effective_workspace_access.as_str(),
            validated_workspace_root.as_ref().map(|p| p.display().to_string())
        ]);
    }

    let transport = provider_cfg.transport.clone();
    let profile = sha256_hex(
        json!([
            provider_id,
            model_id,
            provider_cfg.transport,
            provider_cfg.base_url,
            provider_cfg.binary,
            provider_cfg.api_key_env,
            provider_cfg.api_key_file,
            provider_cfg.auth_source,
            provider_cfg.default_effort,
            provider_cfg.permission_mode,
            provider_cfg.allowed_tools
        ])
        .to_string()
        .as_bytes(),
    );
    let tuning = cfg_snapshot
        .consultation
        .get(&format!("{provider_id}:{model_id}"))
        .or_else(|| cfg_snapshot.consultation.get(&provider_id))
        .cloned()
        .unwrap_or_default();

    // Unscoped calls remain independent. An external client can carry the returned
    // opaque thread token across bridge restarts instead of sharing a global alias.
    let external = driver_id.is_none().then(|| thread.unwrap_or_else(new_id));
    let key = sha256_hex(
        json!([driver_id, external, agent, profile, scope])
            .to_string()
            .as_bytes(),
    );
    if !state.consult_locks.lock().unwrap().insert(key.clone()) {
        return error_response(
            StatusCode::CONFLICT,
            "consult_busy",
            "Adviser already in use",
        );
    }
    let _thread_guard = ThreadGuard(state.clone(), key.clone());
    let adviser = Thread {
        key,
        profile,
        driver_id: driver_id.clone(),
        transport: transport.clone(),
        provider: provider_id.clone(),
        model: model_id.clone(),
    };
    let plan = match state
        .db
        .plan_consult(&adviser, session_policy, &user_text, &tuning)
    {
        Ok(plan) => plan,
        Err(e) => return error_response(StatusCode::CONFLICT, "consult_unavailable", e),
    };
    let decision = plan.decision;
    if preview {
        return Json(json!({"decision":decision})).into_response();
    }

    let timeout_source = ctx.timeout_source.clone().unwrap_or_else(|| {
        if worker.is_some() {
            TimeoutSource::SwarmWorker
        } else {
            TimeoutSource::BoardConsultation
        }
    });
    let deadline = cfg_snapshot.timeouts.resolve_deadline(
        &timeout_source,
        req_timeouts.as_ref(),
        provider_cfg.timeouts.as_ref(),
    );
    let watchdog = Arc::new(ActivityWatchdog::from_deadline(&deadline));

    let delegation_kind = match timeout_source {
        TimeoutSource::SwarmVerifier => DelegationKind::SwarmVerifier,
        TimeoutSource::SwarmWorker => DelegationKind::SwarmWorker,
        TimeoutSource::SwarmPlanning => DelegationKind::Swarm,
        _ => DelegationKind::Consultation,
    };
    let stage_name = ctx.stage.clone().unwrap_or_else(|| match delegation_kind {
        DelegationKind::SwarmVerifier => "review".into(),
        DelegationKind::SwarmWorker => "implementation".into(),
        DelegationKind::Swarm => "planning".into(),
        _ => "consultation".into(),
    });
    let role_for_accounting = resolved_role_name.clone().unwrap_or_else(|| agent.clone());

    let session_id = if decision.action == "resume" {
        decision.previous_session_id.clone().unwrap()
    } else {
        match state.db.create_session(
            None,
            Mode::Chat,
            &format!(
                "{} · {agent} · {provider_id} / {model_id}",
                if worker.is_some() { "Swarm" } else { "Consult" }
            ),
            Some(&provider_id),
            Some(&model_id),
        ) {
            Ok(s) => s.id,
            Err(e) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage_error",
                    e.to_string(),
                )
            }
        }
    };

    let should_track_delegation =
        adviser.driver_id.is_some() || ctx.parent_delegation_id.is_some() || req_delegation_id.is_some();
    let delegation_record = if should_track_delegation {
        let new_del = NewDelegation {
            id: req_delegation_id,
            milestone_id: req_milestone_id.clone(),
            parent_session_id: adviser.driver_id.clone(),
            parent_delegation_id: ctx.parent_delegation_id.clone(),
            child_session_id: Some(session_id.clone()),
            kind: delegation_kind,
            role_name: Some(role_for_accounting.clone()),
            stage: Some(stage_name.clone()),
            depth: ctx.delegation_depth,
            status: DelegationStatus::Running,
        };
        match state.db.create_delegation(new_del) {
            Ok(rec) => {
                state.sink.emit_delegation("created", rec.clone());
                Some(rec)
            }
            Err(_) => None,
        }
    } else {
        None
    };

    // Reserve budget for standalone milestone consultations (worker/verifier reservations happen in collaboration::Call).
    let reservation_id = if worker.is_none() {
        if let Some(ref mid) = req_milestone_id {
            match reserve_milestone_budget(
                &state,
                mid,
                delegation_record.as_ref().map(|d| d.id.as_str()),
                adviser.driver_id.as_deref(),
                &format!("consult:{session_id}:{agent}"),
            ) {
                Ok(res_id) => res_id,
                Err(resp) => {
                    if let Some(ref del) = delegation_record {
                        if let Ok(Some(updated)) = state.db.update_delegation_status(
                            &del.id,
                            DelegationCompletion {
                                status: DelegationStatus::Failed,
                                error_message: Some("Milestone budget exhausted".into()),
                                ..Default::default()
                            },
                        ) {
                            state.sink.emit_delegation("failed", updated);
                        }
                    }
                    return resp;
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    let mut input = TurnInput::new(
        &session_id,
        provider_id.clone(),
        transport.clone(),
        model_id.clone(),
        Mode::Chat,
        plan.prompt,
    );
    if let Some(ws_root) = validated_workspace_root {
        input.mode = Mode::Work;
        input.workspace_root_override = Some(ws_root);
        input.sandbox_policy = Some(match effective_workspace_access {
            RoleWorkspaceAccess::WorkspaceWrite => cockpit_core::SandboxPolicy::WorkspaceWrite,
            _ => cockpit_core::SandboxPolicy::ReadOnly,
        });
    }
    let resolved_tool_limit = cfg_snapshot.tool_limits.resolve_policy(
        &provider_id,
        &stage_name,
        provider_cfg.tool_limits.as_ref(),
        req_tool_limits.as_ref(),
    );
    input.is_subagent = true;
    input.adviser_context = adviser_context;
    input.timeouts = Some(deadline);
    input.tool_limits = Some(ToolLimitPolicy {
        max_rounds: Some(resolved_tool_limit.max_rounds),
        on_limit: Some(resolved_tool_limit.on_limit),
    });
    input.permission_profile = child_profile;
    input.permission_overrides = child_overrides;
    input.milestone_id = req_milestone_id.clone();
    input.delegation_id = delegation_record.as_ref().map(|d| d.id.clone());
    input.delegation_depth = ctx.delegation_depth;
    input.role_name = Some(role_for_accounting.clone());
    input.stage = Some(stage_name.clone());
    input.env.insert("COCKPIT_CONSULT".into(), "1".into());

    let began = std::time::Instant::now();
    let mut first_text_ms = None;
    let mut stale = false;
    let mut started = match state.turns.start_turn(backend.clone(), input) {
        Ok(turn) => turn,
        Err(e) => {
            if let Some(ref res_id) = reservation_id {
                let _ = state.db.release_budget_reservation(res_id);
            }
            if let Some(ref del) = delegation_record {
                if let Ok(Some(updated)) = state.db.update_delegation_status(
                    &del.id,
                    DelegationCompletion {
                        status: DelegationStatus::Failed,
                        error_message: Some(e.to_string()),
                        ..Default::default()
                    },
                ) {
                    state.sink.emit_delegation("failed", updated);
                }
            }
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "turn_start_error",
                e.to_string(),
            );
        }
    };
    let _guard = ConsultGuard(
        state.turns.clone(),
        session_id.clone(),
        started.assistant_message.id.clone(),
    );
    if let Some(driver) = &adviser.driver_id {
        if let Err(err) = state.db.track_consult(
            driver,
            &agent,
            &user_text,
            &session_id,
            &started.assistant_message.id,
        ) {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "board_error", err);
        }
    }

    let mut timed_out_kind: Option<TimeoutKind> = None;
    let mut latest_usage: Option<TurnUsageSnapshot> = None;
    let mut streamed_partial = String::new();
    loop {
        tokio::select! {
            kind = watchdog.wait_expired() => {
                timed_out_kind = Some(kind);
                state.turns.cancel_turn(&session_id, &started.assistant_message.id);
                break;
            }
            maybe_env = started.events.recv() => {
                let Some(env) = maybe_env else {
                    break;
                };
                match &env.event {
                    TurnEvent::TextDelta { text } => {
                        watchdog.record_progress();
                        if !text.is_empty() {
                            first_text_ms.get_or_insert(began.elapsed().as_millis() as u64);
                            streamed_partial.push_str(text);
                        }
                    }
                    TurnEvent::ReasoningDelta { .. }
                    | TurnEvent::ToolCallStart { .. }
                    | TurnEvent::ToolCallResult { .. } => {
                        watchdog.record_progress();
                    }
                    TurnEvent::UsageReport {
                        input,
                        output,
                        cache_read,
                        cache_write,
                        reasoning,
                        ..
                    } => {
                        watchdog.record_progress();
                        latest_usage = Some(TurnUsageSnapshot {
                            input: *input,
                            output: *output,
                            cache_read: *cache_read,
                            cache_write: *cache_write,
                            reasoning: *reasoning,
                        });
                    }
                    TurnEvent::ToolApprovalsChanged => {
                        let has_pending = state
                            .turns
                            .pending_approvals()
                            .iter()
                            .any(|a| a.session_id == session_id);
                        if has_pending && !watchdog.is_inactivity_paused() {
                            watchdog.pause_inactivity();
                        } else if !has_pending && watchdog.is_inactivity_paused() {
                            watchdog.resume_inactivity();
                        }
                    }
                    TurnEvent::Warning { code, .. } if code == "stale_acp_session" => {
                        stale = true;
                    }
                    _ => {}
                }
            }
        }
    }

    let outcome_opt = if timed_out_kind.is_some() {
        tokio::time::timeout(Duration::from_secs(3), started.completion)
            .await
            .ok()
            .and_then(Result::ok)
    } else {
        match started.completion.await {
            Ok(o) => Some(o),
            Err(_) => {
                if let Some(ref res_id) = reservation_id {
                    let _ = state.db.release_budget_reservation(res_id);
                }
                if let Some(ref del) = delegation_record {
                    if let Ok(Some(updated)) = state.db.update_delegation_status(
                        &del.id,
                        DelegationCompletion {
                            status: DelegationStatus::Failed,
                            error_message: Some("Turn lost".into()),
                            ..Default::default()
                        },
                    ) {
                        state.sink.emit_delegation("failed", updated);
                    }
                }
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "turn_lost", "Turn lost");
            }
        }
    };

    let elapsed_ms = began.elapsed().as_millis() as u64;
    let effective_timeout_kind = timed_out_kind.or_else(|| outcome_opt.as_ref().and_then(|o| o.timeout_kind));
    let effective_timeout_source = effective_timeout_kind.map(|_| {
        outcome_opt
            .as_ref()
            .and_then(|o| o.timeout_source.clone())
            .unwrap_or_else(|| timeout_source.as_tag())
    });

    let record_opt = state.db.get_session(&session_id).ok().flatten();
    let msg_opt = record_opt
        .as_ref()
        .and_then(|r| r.messages.iter().find(|m| m.id == started.assistant_message.id));

    let msg_usage = msg_opt.and_then(|m| m.usage.as_ref()).map(|u| TurnUsageSnapshot {
        input: u.input_tokens,
        output: u.output_tokens,
        cache_read: u.cache_read_tokens,
        cache_write: u.cache_write_tokens,
        reasoning: u.reasoning_tokens,
    });
    let final_usage = msg_usage.or(latest_usage);
    let partial_or_final_text = msg_opt
        .map(|m| m.content_md.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            outcome_opt
                .as_ref()
                .map(|o| o.content_md.clone())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(streamed_partial);

    let actual = json!({
        "resumed": false,
        "first_text_ms": first_text_ms,
        "cache_read_tokens": final_usage.as_ref().and_then(|u| u.cache_read),
        "cache_write_tokens": final_usage.as_ref().and_then(|u| u.cache_write),
        "reasoning_tokens": final_usage.as_ref().and_then(|u| u.reasoning),
        "output_tokens": final_usage.as_ref().and_then(|u| u.output),
        "input_tokens": final_usage.as_ref().and_then(|u| u.input),
        "latency_ms": elapsed_ms,
    });

    if let Some(kind) = effective_timeout_kind {
        let src_tag = effective_timeout_source
            .clone()
            .unwrap_or_else(|| timeout_source.as_tag());
        let timeout_err_msg = format!("{} timed out ({} timeout)", src_tag, kind.as_str());
        if let Some(ref mid) = req_milestone_id {
            let cost = record_turn_milestone_usage(
                &state,
                mid,
                delegation_record.as_ref().map(|d| d.id.as_str()),
                ctx.parent_delegation_id.as_deref(),
                &session_id,
                Some(&started.assistant_message.id),
                &provider_id,
                &model_id,
                &role_for_accounting,
                &stage_name,
                AttemptStatus::TimedOut,
                ctx.is_retry,
                final_usage.as_ref(),
                backend.capabilities().usage_granularity,
                elapsed_ms,
            );
            if let Some(ref res_id) = reservation_id {
                let total_tok = final_usage.as_ref().map(|u| u.total_tokens());
                let _ = state.db.settle_budget_reservation(
                    res_id,
                    total_tok,
                    cost,
                    final_usage.is_some(),
                );
            }
        }
        if let Some(ref del) = delegation_record {
            if let Ok(Some(updated)) = state.db.update_delegation_status(
                &del.id,
                DelegationCompletion {
                    status: DelegationStatus::TimedOut,
                    timeout_kind: Some(kind.as_str().into()),
                    timeout_source: Some(src_tag.clone()),
                    partial_output: (!partial_or_final_text.is_empty())
                        .then_some(partial_or_final_text.clone()),
                    result_summary: None,
                    error_message: Some(timeout_err_msg.clone()),
                },
            ) {
                state.sink.emit_delegation("timed_out", updated.clone());
                state.sink.emit_notification(
                    NotificationEvent::new(
                        NotificationKind::Failure,
                        NotificationSeverity::Error,
                        format!("{} timed out", role_for_accounting),
                        timeout_err_msg.clone(),
                    )
                    .with_context(
                        adviser.driver_id.clone().or_else(|| Some(session_id.clone())),
                        Some(updated.id.clone()),
                        req_milestone_id.clone(),
                    ),
                );
                if !ctx.force_no_continuation {
                    try_trigger_continuation(state.clone(), &updated, false);
                }
            }
        }
        let mut timeout_payload = json!({
            "error": {
                "code": "consult_timeout",
                "message": timeout_err_msg,
            },
            "timeout_kind": kind.as_str(),
            "timeout_source": src_tag,
            "message_id": started.assistant_message.id,
            "session_id": session_id,
            "failure": timeout_err_msg,
            "decision": decision,
            "actual": actual,
            "thread": external,
            "tool_limit_reached": false,
            "stop_reason": serde_json::Value::Null,
            "partial_output": partial_or_final_text,
            "answer": partial_or_final_text,
        });
        if !reply_only {
            if let Some(rec) = record_opt {
                timeout_payload["session"] = json!(rec);
            }
        }
        return (StatusCode::GATEWAY_TIMEOUT, Json(timeout_payload)).into_response();
    }

    let outcome = outcome_opt.expect("non-timeout must have outcome");
    let tool_limit_reached = outcome.tool_limit_reached
        || matches!(
            outcome.stop_reason.as_deref(),
            Some("tool_round_limit" | "tool_round_limit_synthesized")
        );
    let failure = if tool_limit_reached {
        Some(
            if outcome.stop_reason.as_deref() == Some("tool_round_limit_synthesized") {
                "Reached tool call limit (final synthesis captured)".to_string()
            } else {
                outcome
                    .error_message
                    .clone()
                    .unwrap_or_else(|| "Reached tool call limit".to_string())
            },
        )
    } else {
        match outcome.status {
            cockpit_core::TurnFinalStatus::Completed if !outcome.content_md.trim().is_empty() => {
                None
            }
            cockpit_core::TurnFinalStatus::Cancelled => Some("Consultation cancelled".to_string()),
            _ => Some(
                outcome
                    .error_message
                    .clone()
                    .unwrap_or_else(|| "No answer returned".into()),
            ),
        }
    };
    let Some(record) = record_opt else {
        if let Some(ref res_id) = reservation_id {
            let _ = state.db.release_budget_reservation(res_id);
        }
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "Could not read consultation",
        );
    };
    let Some(message) = record
        .messages
        .iter()
        .find(|m| m.id == started.assistant_message.id)
    else {
        if let Some(ref res_id) = reservation_id {
            let _ = state.db.release_budget_reservation(res_id);
        }
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "Consultation message missing",
        );
    };
    let resumed = decision.action == "resume"
        && !stale
        && (replays_http_history(&adviser.transport)
            || (plan.binding.is_some() && plan.binding == outcome.provider_session_id));
    if failure.is_none() {
        if let Err(e) = state
            .db
            .save_consult(&adviser, &decision, message, first_text_ms, resumed)
        {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "consult_save",
                e.to_string(),
            );
        }
    }

    if let Some(ref mid) = req_milestone_id {
        let attempt_status = match outcome.status {
            cockpit_core::TurnFinalStatus::Completed if failure.is_none() => AttemptStatus::Completed,
            cockpit_core::TurnFinalStatus::Cancelled => AttemptStatus::Cancelled,
            _ => AttemptStatus::Failed,
        };
        let cost = record_turn_milestone_usage(
            &state,
            mid,
            delegation_record.as_ref().map(|d| d.id.as_str()),
            ctx.parent_delegation_id.as_deref(),
            &session_id,
            Some(&message.id),
            &provider_id,
            &model_id,
            &role_for_accounting,
            &stage_name,
            attempt_status,
            ctx.is_retry,
            final_usage.as_ref(),
            backend.capabilities().usage_granularity,
            elapsed_ms,
        );
        if let Some(ref res_id) = reservation_id {
            if attempt_status == AttemptStatus::Cancelled && final_usage.is_none() {
                let _ = state.db.release_budget_reservation(res_id);
            } else {
                let total_tok = final_usage.as_ref().map(|u| u.total_tokens());
                let _ = state.db.settle_budget_reservation(
                    res_id,
                    total_tok,
                    cost,
                    final_usage.is_some(),
                );
            }
        }
    }

    if let Some(ref del) = delegation_record {
        let del_status = match outcome.status {
            cockpit_core::TurnFinalStatus::Completed if failure.is_none() => {
                DelegationStatus::Completed
            }
            cockpit_core::TurnFinalStatus::Cancelled => DelegationStatus::Cancelled,
            _ => DelegationStatus::Failed,
        };
        let action = del_status.as_str();
        let summary_text = if failure.is_none() {
            Some(truncate_summary(&message.content_md, 1500))
        } else {
            None
        };
        if let Ok(Some(updated)) = state.db.update_delegation_status(
            &del.id,
            DelegationCompletion {
                status: del_status,
                timeout_kind: None,
                timeout_source: None,
                partial_output: (failure.is_some() && !message.content_md.is_empty())
                    .then(|| message.content_md.clone()),
                result_summary: summary_text,
                error_message: failure.clone(),
            },
        ) {
            state.sink.emit_delegation(action, updated.clone());
            if worker.is_none() {
                let (n_kind, n_sev, n_title, n_body) = if failure.is_none() {
                    (
                        NotificationKind::Completion,
                        NotificationSeverity::Info,
                        format!("Consultation '{agent}' completed"),
                        truncate_summary(&message.content_md, 240),
                    )
                } else {
                    (
                        NotificationKind::Failure,
                        NotificationSeverity::Error,
                        format!("Consultation '{agent}' failed"),
                        failure.clone().unwrap_or_default(),
                    )
                };
                state.sink.emit_notification(
                    NotificationEvent::new(n_kind, n_sev, n_title, n_body).with_context(
                        adviser.driver_id.clone().or_else(|| Some(session_id.clone())),
                        Some(updated.id.clone()),
                        req_milestone_id.clone(),
                    ),
                );
            }
            if !ctx.force_no_continuation {
                try_trigger_continuation(state.clone(), &updated, false);
            }
        }
    }

    let mut actual_final = actual;
    actual_final["resumed"] = json!(resumed);
    let partial_output = if tool_limit_reached || failure.is_some() {
        Some(message.content_md.clone()).filter(|s| !s.is_empty())
    } else {
        None
    };
    let mut result = json!({
        "message_id": message.id,
        "session_id": session_id,
        "failure": failure,
        "tool_limit_reached": tool_limit_reached,
        "stop_reason": outcome.stop_reason,
        "partial_output": partial_output,
        "decision": decision,
        "actual": actual_final,
        "thread": external,
        "timeout_kind": serde_json::Value::Null,
        "timeout_source": serde_json::Value::Null,
    });
    if reply_only || tool_limit_reached {
        result["answer"] = json!(message.content_md);
    }
    if !reply_only {
        result["session"] = json!(record);
    }
    Json(result).into_response()
}

async fn preview_context(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Json(body): Json<SendTurnBody>,
) -> Response {
    if let Err(message) =
        model_policy::validate_explicit_selection(&body.provider_id, &body.model_id)
    {
        return model_policy_error(message);
    }
    let transport = state
        .config
        .read()
        .unwrap()
        .providers
        .get(&body.provider_id)
        .map(|p| p.transport.clone())
        .unwrap_or_default();
    let Ok(mut wiki) = state.db.wiki(&id) else {
        return error_response(
            StatusCode::NOT_FOUND,
            "session_missing",
            "Session not found",
        );
    };
    if body.mode == Mode::Chat {
        wiki.pages.retain(|p| !p.project);
    }
    let after = if replays_http_history(&transport) {
        0
    } else {
        state
            .db
            .get_active_binding(&id, &body.provider_id, &transport, &body.model_id)
            .ok()
            .flatten()
            .map(|b| b.last_synced_msg_seq)
            .unwrap_or(0)
    };
    let (Ok((history, truncated)), Ok(roles)) = (
        state.db.driver_history_preview(&id, after, i64::MAX),
        state.db.roles(&id),
    ) else {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "context_error",
            "Cannot inspect history",
        );
    };
    Json(json!({"history":history,"history_truncated":truncated,"synced":after,"memory":wiki.recall(&body.user_text,false),"roles":roles,"share":wiki.enabled&&wiki.advisers})).into_response()
}

async fn send_turn(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
    Json(body): Json<SendTurnBody>,
) -> Response {
    send_turn_with_parent_delegation(state, session_id, body, None).await
}

async fn send_turn_with_parent_delegation(
    state: Arc<DaemonState>,
    session_id: String,
    body: SendTurnBody,
    parent_delegation_id: Option<String>,
) -> Response {
    if let Err(message) =
        model_policy::validate_explicit_selection(&body.provider_id, &body.model_id)
    {
        return model_policy_error(message);
    }
    match state.db.has_blocking_workflow_run(&session_id) {
        Ok(true) => {
            return error_response(
                StatusCode::CONFLICT,
                "workflow_blocking",
                "Session has an active workflow run or pending decision gate. Resolve or abort the workflow first.",
            )
        }
        Ok(false) => {}
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    }

    let cfg_snapshot = state.config.read().unwrap().clone();
    let provider_cfg = cfg_snapshot.providers.get(&body.provider_id).cloned();
    let is_enabled = provider_cfg.as_ref().map(|p| p.enabled).unwrap_or(true);
    if !is_enabled {
        return error_response(
            StatusCode::BAD_REQUEST,
            "provider_disabled",
            format!("Provider '{}' is disabled.", body.provider_id),
        );
    }

    let backend = match state.registry.read().unwrap().get(&body.provider_id) {
        Some(b) => b,
        None => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "provider_unavailable",
                format!(
                    "Provider '{}' is not yet wired for live execution.",
                    body.provider_id
                ),
            )
        }
    };

    if let Err(message) = backend.validate_model(&body.model_id) {
        return model_policy_error(message);
    }
    let transport_kind = provider_cfg
        .as_ref()
        .map(|p| p.transport.clone())
        .unwrap_or_else(|| body.provider_id.clone());

    let has_active_binding = !matches!(transport_kind.as_str(), "grok_oauth" | "grok_api")
        && state
            .db
            .get_active_binding(
                &session_id,
                &body.provider_id,
                &transport_kind,
                &body.model_id,
            )
            .ok()
            .flatten()
            .is_some();

    let (mut effective_profile, effective_overrides, _) = match resolve_session_permissions(
        &cfg_snapshot,
        &state.db,
        &session_id,
        body.permission_profile.as_deref(),
        body.permission_overrides.as_ref(),
    ) {
        Ok(v) => v,
        Err((status, code, msg)) => return error_response(status, code, msg),
    };
    if body.approval_policy == ApprovalPolicy::Yolo
        && body.permission_profile.is_none()
        && state
            .db
            .get_session_permission_override(&session_id)
            .ok()
            .flatten()
            .is_none()
    {
        effective_profile = cfg_snapshot.resolve_permission_profile(Some("yolo"));
    }

    if let Some(ref eff) = body.reasoning_effort {
        if !is_valid_reasoning_effort(eff) {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_reasoning_effort",
                format!(
                    "Invalid reasoning_effort '{eff}'. Expected 'low', 'medium', 'high', or 'xhigh'."
                ),
            );
        }
        if let Err(e) = state.db.update_session_effort(&session_id, Some(eff)) {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            );
        }
    }

    let mut effective_ws_root: Option<PathBuf> = None;
    let mut session_env: BTreeMap<String, String> = BTreeMap::new();
    let mut session_saved_effort: Option<String> = None;
    if let Ok(Some(meta)) = state.db.get_session_meta(&session_id) {
        session_saved_effort = meta.reasoning_effort.clone();
        if let Some(ws_id) = meta.workspace_id.as_deref() {
            if let Ok(Some(ws)) = state.db.get_workspace(ws_id) {
                let active_wt = meta
                    .worktree_path
                    .as_deref()
                    .filter(|_| meta.worktree_status.as_deref() != Some("cleaned"));
                let effective_root = active_wt
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(&ws.root_path));
                effective_ws_root = Some(effective_root.clone());
                let mut env = resolve_workspace_env(
                    &cfg_snapshot,
                    &ws,
                    &state.home_dir,
                    &state.data_dir,
                    &effective_root,
                );
                env.insert(
                    "COCKPIT_WORKSPACE_ROOT".into(),
                    effective_root.display().to_string(),
                );
                env.insert("COCKPIT_BASE_REPO_ROOT".into(), ws.root_path.clone());
                if let Some(wt_path) = active_wt {
                    env.insert("COCKPIT_WORKTREE_PATH".into(), wt_path.to_string());
                    if let Some(ref b) = meta.worktree_branch {
                        env.insert("COCKPIT_WORKTREE_BRANCH".into(), b.clone());
                    }
                    if let Some(ref base) = meta.worktree_base_ref {
                        env.insert("COCKPIT_WORKTREE_BASE_REF".into(), base.clone());
                    }
                }
                session_env = env;
            }
        }
    }

    let mut input = TurnInput::new(
        session_id.clone(),
        body.provider_id.clone(),
        transport_kind.clone(),
        body.model_id.clone(),
        body.mode,
        body.user_text,
    );
    input.approval_policy = body.approval_policy;
    if matches!(input.transport_kind.as_str(), "codex_cli" | "opencode_cli") {
        input
            .env
            .insert("COCKPIT_DRIVER_SESSION_ID".into(), session_id.clone());
    }
    input.env.extend(session_env);
    input.catch_up = true;
    input.interactive = true;

    let provider_timeouts = provider_cfg.as_ref().and_then(|p| p.timeouts.as_ref());
    let resolved_deadline = cfg_snapshot.timeouts.resolve_provider_deadline(
        &body.provider_id,
        provider_timeouts,
        body.timeouts.as_ref(),
    );
    input.timeouts = Some(resolved_deadline);

    let mut resolved_milestone_id = body.milestone_id.clone();
    let swarm = cockpit_core::team::command(&input.user_text).map(str::to_owned);
    let acp = swarm.is_none()
        && input.transport_kind == "agy_acp"
        && state.db.acp_roles(&session_id).unwrap_or(false);
    let mut swarm_delegation: Option<DelegationRecord> = None;

    if acp || swarm.is_some() || replays_http_history(&input.transport_kind) {
        let Ok(roles) = state.db.roles(&session_id) else {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "roles_unavailable",
                "Cannot read board",
            );
        };
        if let Some(task) = &swarm {
            if task.is_empty() || task == "board" {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "swarm_setup",
                    "Type /swarm followed by a task, or open the Board in the desktop app.",
                );
            }
        }
        if swarm.is_some() || !roles.is_empty() {
            let wt_root = cfg_snapshot
                .worktrees
                .resolve_root_dir(&state.data_dir, &state.home_dir);
            let mut team_placeholder_del_id = None;
            if swarm.is_some() {
                team_placeholder_del_id = Some(new_id());
            }
            let driver = Arc::new(DriverTeam {
                acp,
                primary: (input.provider_id.clone(), input.model_id.clone()),
                state: state.clone(),
                driver: session_id.clone(),
                roles,
                parent_profile: effective_profile.clone(),
                milestone_id: resolved_milestone_id.clone(),
                parent_delegation_id: team_placeholder_del_id
                    .clone()
                    .or_else(|| parent_delegation_id.clone()),
                delegation_depth: 0,
                tool_limits: cfg_snapshot.tool_limits.clone(),
            });
            let mut team = cockpit_core::team::Team::new(&driver.roles, swarm, driver.clone());
            team.timeouts = cfg_snapshot.timeouts.clone();
            team.tool_limits = cfg_snapshot.tool_limits.clone();
            team.require_explicit_status = cfg_snapshot.tool_limits.require_explicit_worker_status;
            team.isolation = Some((state.worktrees.clone(), wt_root));
            team.workspace_root = effective_ws_root.clone();
            team.permission_profile = Some(effective_profile.name.clone());
            team.milestone_id = resolved_milestone_id.clone();

            if team.swarm.is_some() {
                let Ok((limit, _)) = state.db.limits(&session_id) else {
                    return error_response(StatusCode::CONFLICT, "budget", "Budget unavailable");
                };
                team.worker_limit = limit;
                match team.configure_swarm() {
                    Ok(true) => input.sandbox_policy = Some(cockpit_core::SandboxPolicy::ReadOnly),
                    Ok(false) => {}
                    Err(e) => return error_response(StatusCode::BAD_REQUEST, "swarm_setup", e),
                }
                if let Some(ref swarm_prof_name) = team.permission_profile {
                    let profiles = cfg_snapshot.effective_permission_profiles();
                    let Some(swarm_prof) = profiles.get(swarm_prof_name) else {
                        return error_response(
                            StatusCode::BAD_REQUEST,
                            "unknown_permission_profile",
                            format!("Unknown permission profile '{swarm_prof_name}'."),
                        );
                    };
                    effective_profile =
                        clamp_child_permission_profile(&effective_profile, swarm_prof);
                }
                if team.readonly {
                    effective_profile = clamp_child_permission_profile(
                        &PermissionProfile::read_only(),
                        &effective_profile,
                    );
                }
                if team.milestone_id.is_some() {
                    resolved_milestone_id = team.milestone_id.clone();
                }
                if let Ok(history) = state.db.driver_history(&session_id, 0, i64::MAX) {
                    let recent: Vec<_> = history
                        .iter()
                        .rev()
                        .take(8)
                        .rev()
                        .map(|m| {
                            json!({"role":m.role,"content":m.content.chars().take(2000).collect::<String>()})
                        })
                        .collect();
                    team.recent = json!(recent).to_string();
                }
                let del_id = team_placeholder_del_id.unwrap_or_else(new_id);
                if let Ok(del) = state.db.create_delegation(NewDelegation {
                    id: Some(del_id.clone()),
                    milestone_id: resolved_milestone_id.clone(),
                    parent_session_id: Some(session_id.clone()),
                    parent_delegation_id: parent_delegation_id.clone(),
                    child_session_id: Some(session_id.clone()),
                    kind: DelegationKind::Swarm,
                    role_name: team.coordinator.clone(),
                    stage: Some("swarm".into()),
                    depth: team.delegation_depth,
                    status: DelegationStatus::Running,
                }) {
                    state.sink.emit_delegation("created", del.clone());
                    swarm_delegation = Some(del);
                }
                // Recreate driver Arc with updated milestone/profile if --milestone or --permission-profile changed them.
                if team.milestone_id != driver.milestone_id
                    || effective_profile.name != driver.parent_profile.name
                    || team.tool_limits != driver.tool_limits
                {
                    let updated_driver = Arc::new(DriverTeam {
                        acp: driver.acp,
                        state: driver.state.clone(),
                        driver: driver.driver.clone(),
                        roles: driver.roles.clone(),
                        primary: driver.primary.clone(),
                        parent_profile: effective_profile.clone(),
                        milestone_id: resolved_milestone_id.clone(),
                        parent_delegation_id: swarm_delegation
                            .as_ref()
                            .map(|d| d.id.clone())
                            .or_else(|| parent_delegation_id.clone()),
                        delegation_depth: team.delegation_depth,
                        tool_limits: team.tool_limits.clone(),
                    });
                    let roles_for_rebuild = updated_driver.roles.clone();
                    let mut rebuilt = cockpit_core::team::Team::new(
                        &roles_for_rebuild,
                        team.swarm.clone(),
                        updated_driver,
                    );
                    rebuilt.recent = team.recent;
                    rebuilt.worker_limit = team.worker_limit;
                    rebuilt.isolation = team.isolation;
                    rebuilt.coordinator = team.coordinator;
                    rebuilt.independent_review = team.independent_review;
                    rebuilt.permission_profile = Some(effective_profile.name.clone());
                    rebuilt.milestone_id = resolved_milestone_id.clone();
                    rebuilt.delegation_depth = team.delegation_depth;
                    rebuilt.max_delegation_depth = team.max_delegation_depth;
                    rebuilt.timeouts = team.timeouts;
                    rebuilt.tool_limits = team.tool_limits;
                    rebuilt.require_explicit_status = team.require_explicit_status;
                    rebuilt.tool_limit_override = team.tool_limit_override;
                    rebuilt.readonly = team.readonly;
                    rebuilt.workspace_root = team.workspace_root;
                    let _ = rebuilt.configure_swarm();
                    team = rebuilt;
                }
            }
            input.team = Some(team);
        }
    }

    let profile_for_enforcement = match effective_overrides {
        Some(ref ovr) => effective_profile.with_overrides(ovr),
        None => effective_profile.clone(),
    };
    if let Err(gaps) = check_enforcement(&profile_for_enforcement, &backend.capabilities().sandbox) {
        if let Some(ref del) = swarm_delegation {
            if let Ok(Some(updated)) = state.db.update_delegation_status(
                &del.id,
                DelegationCompletion {
                    status: DelegationStatus::Failed,
                    error_message: Some(gaps.join("; ")),
                    ..Default::default()
                },
            ) {
                state.sink.emit_delegation("failed", updated);
            }
        }
        return error_response(
            StatusCode::FORBIDDEN,
            "sandbox_enforcement_failed",
            format!(
                "Strict permission enforcement failed for profile '{}': {}",
                profile_for_enforcement.name,
                gaps.join("; ")
            ),
        );
    }

    let reservation_id = if let Some(ref mid) = resolved_milestone_id {
        match reserve_milestone_budget(
            &state,
            mid,
            swarm_delegation
                .as_ref()
                .map(|d| d.id.as_str())
                .or(parent_delegation_id.as_deref()),
            Some(&session_id),
            &format!("turn:{session_id}"),
        ) {
            Ok(id) => id,
            Err(resp) => {
                if let Some(ref del) = swarm_delegation {
                    if let Ok(Some(updated)) = state.db.update_delegation_status(
                        &del.id,
                        DelegationCompletion {
                            status: DelegationStatus::Failed,
                            error_message: Some("Milestone budget exhausted".into()),
                            ..Default::default()
                        },
                    ) {
                        state.sink.emit_delegation("failed", updated);
                    }
                }
                return resp;
            }
        }
    } else {
        None
    };

    input.permission_profile = Some(effective_profile);
    input.permission_overrides = effective_overrides;
    input.milestone_id = resolved_milestone_id.clone();
    input.delegation_id = swarm_delegation
        .as_ref()
        .map(|d| d.id.clone())
        .or_else(|| parent_delegation_id.clone());
    let turn_stage = if swarm_delegation.is_some() {
        "synthesis"
    } else {
        "driver"
    };
    let resolved_tool_limit = cfg_snapshot.tool_limits.resolve_policy(
        &body.provider_id,
        turn_stage,
        provider_cfg.as_ref().and_then(|p| p.tool_limits.as_ref()),
        body.tool_limits.as_ref(),
    );
    input.tool_limits = Some(ToolLimitPolicy {
        max_rounds: Some(resolved_tool_limit.max_rounds),
        on_limit: Some(resolved_tool_limit.on_limit),
    });
    input.role_name = Some("driver".into());
    input.stage = Some(turn_stage.into());
    input.reasoning_effort = body.reasoning_effort.or(session_saved_effort);
    input.attachments = body.attachments.unwrap_or_default();

    // Inject global instructions + per-project LLM wiki on fresh provider sessions (and stateless HTTP APIs)
    // so every backend shares the same context while keeping provider prompt caches intact on resume.
    if !has_active_binding || transport_kind == "openai_compat" {
        let ws_root = if body.mode == Mode::Work {
            effective_ws_root.as_deref()
        } else {
            None
        };
        input.seed_prefix = cockpit_core::assemble_workspace_context(&state.home_dir, ws_root);
    }

    let usage_granularity = backend.capabilities().usage_granularity;
    let mut started = match state.turns.start_turn(backend, input) {
        Ok(s) => s,
        Err(err) => {
            if let Some(ref res_id) = reservation_id {
                let _ = state.db.release_budget_reservation(res_id);
            }
            if let Some(ref del) = swarm_delegation {
                if let Ok(Some(updated)) = state.db.update_delegation_status(
                    &del.id,
                    DelegationCompletion {
                        status: DelegationStatus::Failed,
                        error_message: Some(err.to_string()),
                        ..Default::default()
                    },
                ) {
                    state.sink.emit_delegation("failed", updated);
                }
            }
            let status = match err {
                cockpit_core::TurnStartError::SessionNotFound(_) => StatusCode::NOT_FOUND,
                cockpit_core::TurnStartError::SessionBusy(_) => StatusCode::CONFLICT,
                cockpit_core::TurnStartError::ModelPolicy(_) => StatusCode::UNPROCESSABLE_ENTITY,
                cockpit_core::TurnStartError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
            };
            return error_response(status, "turn_start_error", err.to_string());
        }
    };

    let state_bg = state.clone();
    let session_id_bg = session_id.clone();
    let provider_id_bg = body.provider_id;
    let model_id_bg = body.model_id;
    let began = std::time::Instant::now();
    tokio::spawn(async move {
        let mut latest_usage: Option<TurnUsageSnapshot> = None;
        while let Some(env) = started.events.recv().await {
            match &env.event {
                TurnEvent::UsageReport {
                    input,
                    output,
                    cache_read,
                    cache_write,
                    reasoning,
                    ..
                } => {
                    latest_usage = Some(TurnUsageSnapshot {
                        input: *input,
                        output: *output,
                        cache_read: *cache_read,
                        cache_write: *cache_write,
                        reasoning: *reasoning,
                    });
                }
                TurnEvent::ToolApprovalsChanged => {
                    if state_bg
                        .turns
                        .pending_approvals()
                        .iter()
                        .any(|a| a.session_id == session_id_bg)
                    {
                        state_bg.sink.emit_notification(
                            NotificationEvent::new(
                                NotificationKind::ApprovalRequest,
                                NotificationSeverity::Warning,
                                "Tool approval requested",
                                "A tool execution is waiting for your approval.",
                            )
                            .with_context(
                                Some(session_id_bg.clone()),
                                swarm_delegation
                                    .as_ref()
                                    .map(|d| d.id.clone())
                                    .or_else(|| parent_delegation_id.clone()),
                                resolved_milestone_id.clone(),
                            ),
                        );
                    }
                }
                _ => {}
            }
            let _ = state_bg
                .events_tx
                .send(DaemonBroadcastEvent::TurnEvent(env));
        }

        let elapsed_ms = began.elapsed().as_millis() as u64;
        if let Ok(outcome) = started.completion.await {
            let attempt_status = if outcome.timeout_kind.is_some() {
                AttemptStatus::TimedOut
            } else {
                match outcome.status {
                    cockpit_core::TurnFinalStatus::Completed => AttemptStatus::Completed,
                    cockpit_core::TurnFinalStatus::Cancelled => AttemptStatus::Cancelled,
                    cockpit_core::TurnFinalStatus::Failed => AttemptStatus::Failed,
                }
            };
            if let Some(ref mid) = resolved_milestone_id {
                let stage = if swarm_delegation.is_some() {
                    "synthesis"
                } else {
                    "driver"
                };
                let cost = record_turn_milestone_usage(
                    &state_bg,
                    mid,
                    swarm_delegation
                        .as_ref()
                        .map(|d| d.id.as_str())
                        .or(parent_delegation_id.as_deref()),
                    parent_delegation_id.as_deref(),
                    &session_id_bg,
                    Some(&outcome.message_id),
                    &provider_id_bg,
                    &model_id_bg,
                    "driver",
                    stage,
                    attempt_status,
                    false,
                    latest_usage.as_ref(),
                    usage_granularity,
                    elapsed_ms,
                );
                if let Some(ref res_id) = reservation_id {
                    if attempt_status == AttemptStatus::Cancelled && latest_usage.is_none() {
                        let _ = state_bg.db.release_budget_reservation(res_id);
                    } else {
                        let total_tok = latest_usage.as_ref().map(|u| u.total_tokens());
                        let _ = state_bg.db.settle_budget_reservation(
                            res_id,
                            total_tok,
                            cost,
                            latest_usage.is_some(),
                        );
                    }
                }
            }

            let del_status = if outcome.timeout_kind.is_some() {
                DelegationStatus::TimedOut
            } else {
                match outcome.status {
                    cockpit_core::TurnFinalStatus::Completed => DelegationStatus::Completed,
                    cockpit_core::TurnFinalStatus::Cancelled => DelegationStatus::Cancelled,
                    cockpit_core::TurnFinalStatus::Failed => DelegationStatus::Failed,
                }
            };
            let completion = DelegationCompletion {
                status: del_status,
                timeout_kind: outcome.timeout_kind.map(|k| k.as_str().into()),
                timeout_source: outcome.timeout_source.clone(),
                partial_output: (del_status != DelegationStatus::Completed
                    && !outcome.content_md.is_empty())
                .then(|| outcome.content_md.clone()),
                result_summary: (del_status == DelegationStatus::Completed)
                    .then(|| truncate_summary(&outcome.content_md, 1500)),
                error_message: outcome.error_message.clone(),
            };

            if let Some(ref del) = swarm_delegation {
                if let Ok(Some(updated)) =
                    state_bg.db.update_delegation_status(&del.id, completion.clone())
                {
                    state_bg
                        .sink
                        .emit_delegation(del_status.as_str(), updated.clone());
                    if parent_delegation_id.is_none() {
                        try_trigger_continuation(state_bg.clone(), &updated, false);
                    }
                }
            }
            if let Some(ref bg_del_id) = parent_delegation_id {
                if let Ok(Some(updated)) = state_bg.db.update_delegation_status(bg_del_id, completion)
                {
                    state_bg
                        .sink
                        .emit_delegation(del_status.as_str(), updated.clone());
                    try_trigger_continuation(state_bg.clone(), &updated, false);
                }
            }

            if outcome.status == cockpit_core::TurnFinalStatus::Failed
                || swarm_delegation.is_some()
                || parent_delegation_id.is_some()
            {
                let (kind, sev, title, body_text) = match outcome.status {
                    cockpit_core::TurnFinalStatus::Completed => (
                        NotificationKind::Completion,
                        NotificationSeverity::Info,
                        "Swarm turn completed".to_string(),
                        truncate_summary(&outcome.content_md, 240),
                    ),
                    cockpit_core::TurnFinalStatus::Cancelled => (
                        NotificationKind::Failure,
                        NotificationSeverity::Warning,
                        "Turn cancelled".to_string(),
                        "Execution was cancelled.".to_string(),
                    ),
                    cockpit_core::TurnFinalStatus::Failed => (
                        NotificationKind::Failure,
                        NotificationSeverity::Error,
                        "Turn failed".to_string(),
                        outcome
                            .error_message
                            .unwrap_or_else(|| "Turn execution failed".into()),
                    ),
                };
                state_bg.sink.emit_notification(
                    NotificationEvent::new(kind, sev, title, body_text).with_context(
                        Some(session_id_bg),
                        swarm_delegation
                            .as_ref()
                            .map(|d| d.id.clone())
                            .or(parent_delegation_id),
                        resolved_milestone_id,
                    ),
                );
            }
        } else if let Some(ref res_id) = reservation_id {
            let _ = state_bg.db.release_budget_reservation(res_id);
        }
    });

    (
        StatusCode::OK,
        Json(SendTurnAck {
            session_title: started.session_title,
            user_message: started.user_message,
            assistant_message: started.assistant_message,
        }),
    )
        .into_response()
}

async fn list_worktrees(State(state): State<Arc<DaemonState>>) -> Response {
    let sessions = match state.db.list_session_worktrees() {
        Ok(rows) => rows
            .into_iter()
            .map(WorktreeStatusView::from_entry)
            .collect(),
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let runs = match state.db.list_run_worktrees() {
        Ok(rows) => rows
            .into_iter()
            .map(WorktreeStatusView::from_entry)
            .collect(),
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let wt_root = {
        let cfg = state.config.read().unwrap();
        cfg.worktrees
            .resolve_root_dir(&state.data_dir, &state.home_dir)
    };
    let orphans = state
        .worktrees
        .scan_orphans(state.db.clone(), wt_root)
        .await;
    Json(WorktreeListResponse {
        sessions,
        runs,
        orphans,
    })
    .into_response()
}

async fn cleanup_run_worktree(
    State(state): State<Arc<DaemonState>>,
    Path(run_id): Path<String>,
    body: Option<Json<WorktreeCleanupBody>>,
) -> Response {
    let opts_body = body.map(|b| b.0).unwrap_or_default();
    let run = match state.db.get_workflow_run(&run_id) {
        Ok(Some(r)) => r,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Workflow run '{run_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };

    let Some(wt_path) = run.worktree_path.as_deref() else {
        return error_response(
            StatusCode::NOT_FOUND,
            "worktree_not_found",
            format!("Workflow run '{run_id}' does not have a dedicated worktree."),
        );
    };

    if matches!(
        run.status.as_str(),
        "running" | "awaiting_decision" | "interrupted" | "unknown"
    ) {
        return error_response(
            StatusCode::CONFLICT,
            "run_not_terminal",
            format!(
                "Cannot clean up worktree while workflow run '{run_id}' is in '{}' state.",
                run.status
            ),
        );
    }

    let ws_root = state
        .db
        .get_workspace(&run.workspace_id)
        .ok()
        .flatten()
        .map(|w| PathBuf::from(w.root_path))
        .unwrap_or_else(|| PathBuf::from(wt_path));

    let outcome = state
        .worktrees
        .cleanup_worktree(
            ws_root,
            PathBuf::from(wt_path),
            run.worktree_branch.clone(),
            run.worktree_base_ref.clone(),
            WorktreeCleanupOptions {
                check_dirty: !opts_body.force,
                delete_branch: opts_body.delete_branch,
                delete_if_unmodified: run.status == "aborted",
            },
        )
        .await;

    match outcome {
        WorktreeCleanupOutcome::Cleaned => {
            let cleaned_at = now_iso();
            let _ =
                state
                    .db
                    .update_workflow_run_worktree_status(&run_id, "cleaned", Some(&cleaned_at));
            match state.db.get_workflow_run(&run_id) {
                Ok(Some(updated)) => {
                    (StatusCode::OK, Json(to_run_detail(&state, updated))).into_response()
                }
                _ => StatusCode::NO_CONTENT.into_response(),
            }
        }
        WorktreeCleanupOutcome::RetainedDirty => {
            let _ = state
                .db
                .update_workflow_run_worktree_status(&run_id, "retained_dirty", None);
            error_response(
                StatusCode::CONFLICT,
                "worktree_dirty",
                "Run worktree has uncommitted changes. Re-run with force=true to remove it anyway.",
            )
        }
        WorktreeCleanupOutcome::Failed(err) => {
            let _ = state
                .db
                .update_workflow_run_worktree_status(&run_id, "cleanup_failed", None);
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "worktree_cleanup_failed",
                err,
            )
        }
    }
}

async fn prune_worktrees(State(state): State<Arc<DaemonState>>) -> Response {
    let (wt_root, default_ttl) = {
        let cfg = state.config.read().unwrap();
        (
            cfg.worktrees
                .resolve_root_dir(&state.data_dir, &state.home_dir),
            cfg.worktrees.default_ttl_hours,
        )
    };
    let summary = state
        .worktrees
        .reap_expired_worktrees(state.db.clone(), wt_root, default_ttl)
        .await;
    Json(summary).into_response()
}

async fn list_tool_approvals(State(state): State<Arc<DaemonState>>) -> Response {
    Json(state.turns.pending_approvals()).into_response()
}

async fn answer_tool_approval(
    State(state): State<Arc<DaemonState>>,
    Path((session, request)): Path<(String, String)>,
    Json(decision): Json<cockpit_core::store::approvals::Decision>,
) -> Response {
    match state.turns.answer_approval(&session, &request, decision) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => error_response(
            StatusCode::CONFLICT,
            "approval_expired",
            "This approval is no longer pending.",
        ),
        Err(message) => error_response(StatusCode::BAD_REQUEST, "approval_failed", message),
    }
}

async fn clear_tool_approvals(
    State(state): State<Arc<DaemonState>>,
    Path(session): Path<String>,
) -> Response {
    match state.db.clear_tool_approvals(&session) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "approval_failed",
            "Could not clear saved approvals.",
        ),
    }
}

async fn cancel_turn(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.turns.cancel_session(&session_id) {
        let _ = state.db.set_session_status(&session_id, "idle");
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct QuotaQuery {
    #[serde(default)]
    mode: cockpit_core::quota::Refresh,
}

async fn get_provider_quotas(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<QuotaQuery>,
) -> impl IntoResponse {
    let cfg = state.config.read().unwrap().clone();
    Json(state.quotas.refresh(&cfg, query.mode).await)
}

async fn check_provider_health(
    State(state): State<Arc<DaemonState>>,
    Path(provider_id): Path<String>,
) -> Response {
    if let Err(message) = model_policy::validate_selection(&provider_id, "") {
        return model_policy_error(message);
    }
    let is_enabled = state
        .config
        .read()
        .unwrap()
        .providers
        .get(&provider_id)
        .map(|p| p.enabled)
        .unwrap_or(true);
    if !is_enabled {
        return Json(BackendHealth {
            reachable: false,
            authenticated: None,
            version: None,
            message: Some("Provider disabled".into()),
        })
        .into_response();
    }
    let backend = state.registry.read().unwrap().get(&provider_id);
    match backend {
        Some(b) => {
            let result = b.health_check().await;
            state.provider_probes.invalidate(&provider_id);
            match result {
                Ok(h) => Json(h).into_response(),
                Err(e) => error_response(
                    StatusCode::BAD_GATEWAY,
                    "health_check_failed",
                    e.to_string(),
                ),
            }
        }
        None => Json(BackendHealth {
            reachable: false,
            authenticated: None,
            version: None,
            message: Some("Adapter not enabled".into()),
        })
        .into_response(),
    }
}

async fn refresh_provider_models(
    State(state): State<Arc<DaemonState>>,
    Path(provider_id): Path<String>,
) -> Response {
    if let Err(message) = model_policy::validate_selection(&provider_id, "") {
        return model_policy_error(message);
    }
    let backend = state.registry.read().unwrap().get(&provider_id);
    match backend {
        Some(b) => {
            let result = b.list_models().await;
            state.provider_probes.invalidate(&provider_id);
            match result {
                Ok(mut models) => {
                    models.retain(model_policy::allowed_model);
                    Json(models).into_response()
                }
                Err(e) => {
                    error_response(StatusCode::BAD_GATEWAY, "list_models_failed", e.to_string())
                }
            }
        }
        None => Json(Vec::<ModelSpec>::new()).into_response(),
    }
}

async fn inspect_workspace(
    State(state): State<Arc<DaemonState>>,
    Path(workspace_id): Path<String>,
) -> Response {
    let ws = match state.db.get_workspace(&workspace_id) {
        Ok(Some(w)) => w,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Workspace '{workspace_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let root = PathBuf::from(&ws.root_path);
    warm_workspace(&state, &ws, &root);
    match tokio::task::spawn_blocking(move || {
        let snapshot = cockpit_core::inspect_workspace(&state.home_dir, &root);
        let index = &state.turns.code_index;
        let mut result = json!(snapshot);
        result["code_index"] = json!({
            "enabled": index.config.enabled,
            "persistent": index.persistent(),
            "auto_context": index.config.enabled && index.config.auto_context && index.config.context_tokens > 0,
            "stats": index.stats(&root),
            "usage": state.db.index_usage(&workspace_id).unwrap_or_default(),
        });
        result
    }).await {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "inspect_workspace_failed",
            e.to_string(),
        ),
    }
}

async fn save_wiki_page(
    State(state): State<Arc<DaemonState>>,
    Path((workspace_id, slug)): Path<(String, String)>,
    Json(body): Json<SaveWikiPageBody>,
) -> Response {
    let ws = match state.db.get_workspace(&workspace_id) {
        Ok(Some(w)) => w,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Workspace '{workspace_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let home = state.home_dir.clone();
    let root = PathBuf::from(ws.root_path);
    let content = body.content;
    match tokio::task::spawn_blocking(move || {
        cockpit_core::save_wiki_page(&root, &slug, &content)?;
        Ok::<WorkspaceSnapshot, String>(cockpit_core::inspect_workspace(&home, &root))
    })
    .await
    {
        Ok(Ok(snapshot)) => Json(snapshot).into_response(),
        Ok(Err(msg)) => error_response(StatusCode::BAD_REQUEST, "wiki_save_failed", msg),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "wiki_save_failed",
            e.to_string(),
        ),
    }
}

async fn delete_wiki_page(
    State(state): State<Arc<DaemonState>>,
    Path((workspace_id, slug)): Path<(String, String)>,
) -> Response {
    let ws = match state.db.get_workspace(&workspace_id) {
        Ok(Some(w)) => w,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Workspace '{workspace_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let home = state.home_dir.clone();
    let root = PathBuf::from(ws.root_path);
    match tokio::task::spawn_blocking(move || {
        cockpit_core::delete_wiki_page(&root, &slug)?;
        Ok::<WorkspaceSnapshot, String>(cockpit_core::inspect_workspace(&home, &root))
    })
    .await
    {
        Ok(Ok(snapshot)) => Json(snapshot).into_response(),
        Ok(Err(msg)) => error_response(StatusCode::BAD_REQUEST, "wiki_delete_failed", msg),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "wiki_delete_failed",
            e.to_string(),
        ),
    }
}

async fn save_global_instruction(
    State(state): State<Arc<DaemonState>>,
    Path(filename): Path<String>,
    Json(body): Json<SaveGlobalInstructionBody>,
) -> Response {
    let ws_root = match body.workspace_id {
        Some(id) if !id.trim().is_empty() => match state.db.get_workspace(&id) {
            Ok(Some(w)) => Some(PathBuf::from(w.root_path)),
            Ok(None) => None,
            Err(e) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage_error",
                    e.to_string(),
                )
            }
        },
        _ => None,
    };
    let home = state.home_dir.clone();
    let content = body.content;
    match tokio::task::spawn_blocking(move || {
        cockpit_core::save_global_instruction(&home, &filename, &content)?;
        Ok::<Vec<InstructionDoc>, String>(cockpit_core::discover_instructions(
            &home,
            ws_root.as_deref(),
        ))
    })
    .await
    {
        Ok(Ok(docs)) => Json(docs).into_response(),
        Ok(Err(msg)) => error_response(StatusCode::BAD_REQUEST, "instruction_save_failed", msg),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "instruction_save_failed",
            e.to_string(),
        ),
    }
}

fn save_provider_config(
    state: &DaemonState,
    live: &mut Config,
    updated: Config,
    provider_id: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    updated.save(&state.config_path)?;
    state
        .registry
        .write()
        .unwrap()
        .configure(provider_id, updated.providers.get(provider_id));
    *live = updated;
    Ok(())
}

async fn update_provider_config(
    State(state): State<Arc<DaemonState>>,
    Path(provider_id): Path<String>,
    Json(patch): Json<ProviderConfigPatch>,
) -> Response {
    let clean_id = provider_id.trim().to_string();
    if clean_id.is_empty() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_provider_id",
            "provider_id cannot be empty.",
        );
    }
    {
        let mut live = state.config.write().unwrap();
        let mut cfg = live.clone();
        let entry = cfg
            .providers
            .entry(clean_id.clone())
            .or_insert_with(|| ProviderConfig {
                enabled: patch.enabled.unwrap_or(true),
                transport: patch
                    .transport
                    .clone()
                    .unwrap_or_else(|| "openai_compat".into()),
                ..Default::default()
            });
        if let Some(name) = patch.display_name {
            entry.display_name = if name.trim().is_empty() {
                None
            } else {
                Some(name.trim().to_string())
            };
        }
        if let Some(en) = patch.enabled {
            entry.enabled = en;
        }
        if let Some(t) = patch.transport {
            entry.transport = t;
        }
        if let Some(bm) = patch.billing_mode {
            entry.billing_mode = if bm.trim().is_empty() {
                None
            } else {
                Some(bm.trim().to_string())
            };
        }
        if let Some(b) = patch.binary {
            entry.binary = if b.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(b.trim()))
            };
        }
        if let Some(u) = patch.base_url {
            entry.base_url = if u.trim().is_empty() {
                None
            } else {
                Some(u.trim().to_string())
            };
        }
        if let Some(k) = patch.api_key_env {
            entry.api_key_env = if k.trim().is_empty() {
                None
            } else {
                Some(k.trim().to_string())
            };
        }
        if let Some(f) = patch.api_key_file {
            entry.api_key_file = if f.trim().is_empty() {
                None
            } else {
                Some(f.trim().to_string())
            };
        }
        if let Some(e) = patch.default_effort {
            entry.default_effort = if e.trim().is_empty() {
                None
            } else {
                Some(e.trim().to_string())
            };
        }
        let editing_catalog = patch.model_catalog.is_some();
        if let Some(catalog) = patch.model_catalog {
            entry.model_catalog = catalog
                .into_iter()
                .map(|m| m.trim().to_string())
                .filter(|m| !m.is_empty())
                .collect();
        }
        if let Some(credits) = patch.credits_balance_usd {
            entry.credits_balance_usd = if credits < 0.0 || !credits.is_finite() {
                None
            } else {
                Some(credits)
            };
        }
        if let Some(in_price) = patch.input_price_per_mtok {
            entry.input_price_per_mtok = if in_price < 0.0 || !in_price.is_finite() {
                None
            } else {
                Some(in_price)
            };
        }
        if let Some(out_price) = patch.output_price_per_mtok {
            entry.output_price_per_mtok = if out_price < 0.0 || !out_price.is_finite() {
                None
            } else {
                Some(out_price)
            };
        }
        if let Some(t) = patch.timeouts {
            entry.timeouts = t.filter(|d| !d.is_empty());
        }
        if let Some(tl) = patch.tool_limits {
            entry.tool_limits = tl.filter(|p| !p.is_empty()).map(|mut p| {
                p.max_rounds = p.max_rounds.map(|n| n.max(1));
                p
            });
        }
        if let Err(message) = model_policy::validate_provider(&clean_id, entry) {
            return model_policy_error(message);
        }
        if editing_catalog {
            for model in &entry.model_catalog {
                if let Err(message) = check_choice(&state, &clean_id, model) {
                    return model_policy_error(message);
                }
            }
        }
        if let Err(e) = save_provider_config(&state, &mut live, cfg, &clean_id) {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "config_save_failed",
                e.to_string(),
            );
        }
    }
    state.quotas.invalidate(&clean_id).await;
    state.provider_probes.invalidate(&clean_id);
    StatusCode::NO_CONTENT.into_response()
}

async fn remove_provider(
    State(state): State<Arc<DaemonState>>,
    Path(provider_id): Path<String>,
) -> Response {
    if is_builtin_provider(&provider_id) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "builtin_provider",
            "Built-in providers cannot be deleted; disable them instead.",
        );
    }
    {
        let mut live = state.config.write().unwrap();
        let mut cfg = live.clone();
        cfg.providers.remove(&provider_id);
        if let Err(e) = save_provider_config(&state, &mut live, cfg, &provider_id) {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "config_save_failed",
                e.to_string(),
            );
        }
    }
    state.quotas.invalidate(&provider_id).await;
    state.provider_probes.invalidate(&provider_id);
    StatusCode::NO_CONTENT.into_response()
}

async fn update_skill_dirs(
    State(state): State<Arc<DaemonState>>,
    Json(body): Json<UpdateSkillDirsBody>,
) -> Response {
    let cleaned: Vec<PathBuf> = body
        .skill_dirs
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    let updated_cfg = {
        let mut cfg = state.config.write().unwrap();
        cfg.skill_dirs = cleaned;
        cfg.clone()
    };
    if let Err(e) = updated_cfg.save(&state.config_path) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "config_save_failed",
            e.to_string(),
        );
    }

    let ws_root = match body.workspace_id {
        Some(id) if !id.trim().is_empty() => match state.db.get_workspace(&id) {
            Ok(Some(w)) => Some(PathBuf::from(w.root_path)),
            Ok(None) => None,
            Err(e) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage_error",
                    e.to_string(),
                )
            }
        },
        _ => None,
    };
    Json(state.workflows.list_skills(ws_root.as_deref())).into_response()
}

fn provider_resync() -> Event {
    Event::default()
        .event("resync_required")
        .data(r#"{"skipped":0}"#)
}

async fn events_sse(
    State(state): State<Arc<DaemonState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    use futures_util::StreamExt;
    let rx = state.events_tx.subscribe();
    // The desktop opens its first stream concurrently with bootstrap. If a
    // provider finished before it subscribed, cover that gap on this stream.
    let initial = state
        .provider_probes
        .has_results()
        .then(|| Ok(provider_resync()));
    let shutdown_rx = state.shutdown_tx.subscribe();
    let stream = stream::unfold((rx, shutdown_rx), |(mut rx, mut shutdown_rx)| async move {
        loop {
            if *shutdown_rx.borrow() {
                return None;
            }
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        return None;
                    }
                }
                msg = rx.recv() => {
                    match msg {
                        Ok(DaemonBroadcastEvent::TurnEvent(env)) => {
                            if let Ok(ev) = Event::default().event("turn_event").json_data(&env) {
                                return Some((Ok(ev), (rx, shutdown_rx)));
                            }
                        }
                        Ok(DaemonBroadcastEvent::WorkflowEvent(wev)) => {
                            if let Ok(ev) = Event::default().event("workflow_event").json_data(&wev) {
                                return Some((Ok(ev), (rx, shutdown_rx)));
                            }
                        }
                        Ok(DaemonBroadcastEvent::DelegationEvent(dev)) => {
                            if let Ok(ev) = Event::default().event("delegation").json_data(&dev) {
                                return Some((Ok(ev), (rx, shutdown_rx)));
                            }
                        }
                        Ok(DaemonBroadcastEvent::NotificationEvent(nev)) => {
                            if let Ok(ev) = Event::default().event("notification").json_data(&nev) {
                                return Some((Ok(ev), (rx, shutdown_rx)));
                            }
                        }
                        Ok(DaemonBroadcastEvent::ProvidersRefreshed) => {
                            return Some((Ok(provider_resync()), (rx, shutdown_rx)));
                        }
                        Err(RecvError::Lagged(skipped)) => {
                            if let Ok(ev) = Event::default()
                                .event("resync_required")
                                .json_data(json!({ "skipped": skipped }))
                            {
                                return Some((Ok(ev), (rx, shutdown_rx)));
                            }
                        }
                        Err(RecvError::Closed) => return None,
                    }
                }
            }
        }
    });

    Sse::new(stream::iter(initial).chain(stream)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}

// ============================================================================
// Orchestration Helpers & Endpoints (Features 1-9)
// ============================================================================

#[derive(Clone, Debug)]
struct TurnUsageSnapshot {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    reasoning: Option<u64>,
}

impl TurnUsageSnapshot {
    fn total_tokens(&self) -> u64 {
        self.input
            .unwrap_or(0)
            .saturating_add(self.output.unwrap_or(0))
            .saturating_add(self.cache_read.unwrap_or(0))
            .saturating_add(self.cache_write.unwrap_or(0))
            .saturating_add(self.reasoning.unwrap_or(0))
    }
}

fn truncate_summary(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

fn normalize_path_for_compare(path: &StdPath) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canonical.to_string_lossy().replace('\\', "/");
    let s = s.strip_prefix("//?/").unwrap_or(&s);
    let trimmed = s.trim_end_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

fn resolve_workspace_override_profile(
    cfg: &Config,
    ws: &WorkspaceRecord,
    home_dir: &StdPath,
) -> Option<String> {
    let ws_norm = normalize_path_for_compare(StdPath::new(&ws.root_path));
    let mut exact_match: Option<&WorkspaceOverrideConfig> = None;
    let mut name_match: Option<&WorkspaceOverrideConfig> = None;
    for (key, entry) in &cfg.workspaces {
        if key == &ws.id {
            exact_match = Some(entry);
            break;
        }
        if let Some(ref cfg_root) = entry.root_path {
            let expanded = if cfg_root == StdPath::new("~") {
                home_dir.to_path_buf()
            } else {
                cfg_root.clone()
            };
            if normalize_path_for_compare(&expanded) == ws_norm {
                exact_match = Some(entry);
                break;
            }
        }
        if (key.contains('/') || key.contains('\\'))
            && normalize_path_for_compare(StdPath::new(key)) == ws_norm
        {
            exact_match = Some(entry);
            break;
        }
        if key == &ws.name && name_match.is_none() {
            name_match = Some(entry);
        }
    }
    exact_match
        .or(name_match)
        .and_then(|e| e.permission_profile.clone())
}

fn resolve_session_permissions(
    cfg: &Config,
    db: &CockpitDb,
    session_id: &str,
    explicit_profile: Option<&str>,
    explicit_override: Option<&PermissionOverride>,
) -> Result<
    (
        PermissionProfile,
        Option<PermissionOverride>,
        Option<SessionPermissionOverrideRecord>,
    ),
    (StatusCode, &'static str, String),
> {
    let meta = db
        .get_session_meta(session_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, "storage_error", e.to_string()))?;
    let ws_profile = meta
        .as_ref()
        .and_then(|m| m.workspace_id.as_deref())
        .and_then(|ws_id| db.get_workspace(ws_id).ok().flatten())
        .and_then(|ws| resolve_workspace_override_profile(cfg, &ws, StdPath::new(".")));
    let session_rec = db
        .get_session_permission_override_record(session_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, "storage_error", e.to_string()))?;

    let profiles = cfg.effective_permission_profiles();
    let chosen_name = explicit_profile
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| {
            session_rec
                .as_ref()
                .and_then(|r| r.profile_name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        })
        .or(ws_profile);

    let base_profile = if let Some(ref name) = chosen_name {
        profiles.get(name).cloned().ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                "unknown_permission_profile",
                format!("Unknown permission profile '{name}'."),
            )
        })?
    } else {
        cfg.resolve_permission_profile(None)
    };

    let merged_override = match (
        session_rec.as_ref().map(|r| &r.overrides),
        explicit_override,
    ) {
        (None, None) => None,
        (Some(s), None) => Some(s.clone()),
        (None, Some(e)) => Some(e.clone()),
        (Some(s), Some(e)) => {
            let mut m = s.clone();
            if let Some(v) = e.workspace_read {
                m.workspace_read = Some(v);
            }
            if let Some(v) = e.workspace_write {
                m.workspace_write = Some(v);
            }
            if let Some(v) = e.workspace_delete_move {
                m.workspace_delete_move = Some(v);
            }
            if let Some(v) = e.out_of_workspace {
                m.out_of_workspace = Some(v);
            }
            if let Some(v) = e.shell {
                m.shell = Some(v);
            }
            if let Some(v) = e.network {
                m.network = Some(v);
            }
            if let Some(v) = e.external_mcp {
                m.external_mcp = Some(v);
            }
            if let Some(v) = e.git_read {
                m.git_read = Some(v);
            }
            if let Some(v) = e.git_write {
                m.git_write = Some(v);
            }
            for c in &e.extra_allowed_commands {
                if !m.extra_allowed_commands.contains(c) {
                    m.extra_allowed_commands.push(c.clone());
                }
            }
            for p in &e.extra_protected_paths {
                if !m.extra_protected_paths.contains(p) {
                    m.extra_protected_paths.push(p.clone());
                }
            }
            Some(m)
        }
    };

    Ok((base_profile, merged_override, session_rec))
}

fn clamp_child_permission_profile(
    parent: &PermissionProfile,
    child: &PermissionProfile,
) -> PermissionProfile {
    let mut protected_paths = parent.protected_paths.clone();
    for p in &child.protected_paths {
        if !protected_paths.contains(p) {
            protected_paths.push(p.clone());
        }
    }
    let allowed_commands = match parent.shell {
        PolicyAction::Deny => Vec::new(),
        PolicyAction::Allow => child.allowed_commands.clone(),
        PolicyAction::Ask => child
            .allowed_commands
            .iter()
            .filter(|cmd| parent.allowed_commands.contains(cmd))
            .cloned()
            .collect(),
    };
    PermissionProfile {
        name: child.name.clone(),
        description: child.description.clone(),
        workspace_read: parent.workspace_read.strictest(child.workspace_read),
        workspace_write: parent.workspace_write.strictest(child.workspace_write),
        workspace_delete_move: parent
            .workspace_delete_move
            .strictest(child.workspace_delete_move),
        out_of_workspace: parent.out_of_workspace.strictest(child.out_of_workspace),
        shell: parent.shell.strictest(child.shell),
        network: parent.network.strictest(child.network),
        external_mcp: parent.external_mcp.strictest(child.external_mcp),
        git_read: parent.git_read.strictest(child.git_read),
        git_write: parent.git_write.strictest(child.git_write),
        allowed_commands,
        protected_paths,
        strict_enforcement: parent.strict_enforcement || child.strict_enforcement,
    }
}

fn build_session_view(state: &DaemonState, cfg: &Config, session: SessionRecord) -> SessionView {
    let ovr = state
        .db
        .get_session_permission_override_record(&session.id)
        .ok()
        .flatten();
    let ws_profile = session
        .workspace_id
        .as_deref()
        .and_then(|ws_id| state.db.get_workspace(ws_id).ok().flatten())
        .and_then(|ws| resolve_workspace_override_profile(cfg, &ws, &state.home_dir));
    let effective_profile_name = ovr
        .as_ref()
        .and_then(|r| r.profile_name.clone())
        .or(ws_profile)
        .or_else(|| cfg.default_permission_profile.clone())
        .or_else(|| Some("workspace_edit_supervised".into()));
    let approval_policy = if effective_profile_name.as_deref() == Some("yolo") {
        ApprovalPolicy::Yolo
    } else {
        ApprovalPolicy::Manual
    };
    SessionView {
        session,
        approval_policy,
        permission_profile: effective_profile_name,
        permission_overrides: ovr,
    }
}

fn validate_workspace_root_path(
    state: &DaemonState,
    driver_id: Option<&str>,
    requested_root: Option<&str>,
    worker: Option<&cockpit_core::team::Worker>,
) -> Result<PathBuf, Response> {
    let candidate = if let Some(raw) = requested_root.map(str::trim).filter(|s| !s.is_empty()) {
        PathBuf::from(raw)
    } else if let Some(parent_id) = driver_id {
        let meta = state
            .db
            .get_session_meta(parent_id)
            .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "storage_error", e.to_string()))?
            .ok_or_else(|| error_response(StatusCode::NOT_FOUND, "driver_missing", "Driver session not found"))?;
        if let Some(wt_path) = meta
            .worktree_path
            .as_deref()
            .filter(|_| meta.worktree_status.as_deref() != Some("cleaned"))
        {
            PathBuf::from(wt_path)
        } else if let Some(ws_id) = meta.workspace_id.as_deref() {
            let ws = state
                .db
                .get_workspace(ws_id)
                .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "storage_error", e.to_string()))?
                .ok_or_else(|| error_response(StatusCode::NOT_FOUND, "workspace_missing", "Workspace not found"))?;
            PathBuf::from(ws.root_path)
        } else {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                "workspace_required",
                "Driver session has no workspace or worktree attached for workspace-enabled consultation.",
            ));
        }
    } else {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "workspace_required",
            "workspace_root is required for workspace-enabled consultation without a driver session.",
        ));
    };

    if !candidate.is_dir() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "invalid_workspace_root",
            format!(
                "Workspace root '{}' does not exist or is not a directory.",
                candidate.display()
            ),
        ));
    }

    let cand_norm = normalize_path_for_compare(&candidate);
    let mut allowed = Vec::new();
    if let Ok(workspaces) = state.db.list_workspaces() {
        for ws in workspaces {
            allowed.push(normalize_path_for_compare(StdPath::new(&ws.root_path)));
        }
    }
    if let Ok(wt_sessions) = state.db.list_session_worktrees() {
        for wt in wt_sessions {
            if wt.worktree_status != "cleaned" {
                allowed.push(normalize_path_for_compare(StdPath::new(&wt.worktree_path)));
            }
        }
    }
    if let Ok(wt_runs) = state.db.list_run_worktrees() {
        for wt in wt_runs {
            if wt.worktree_status != "cleaned" {
                allowed.push(normalize_path_for_compare(StdPath::new(&wt.worktree_path)));
            }
        }
    }
    if let Some(w) = worker {
        if let Some(ref r) = w.root {
            allowed.push(normalize_path_for_compare(r));
        }
        for target in &w.worktree_targets {
            allowed.push(normalize_path_for_compare(&target.worktree_path));
        }
    }

    let swarm_wt_prefix = {
        let cfg = state.config.read().unwrap();
        let wt_root = cfg.worktrees.resolve_root_dir(&state.data_dir, &state.home_dir);
        normalize_path_for_compare(&wt_root.join("swarms"))
    };

    let matches_known = allowed.iter().any(|a| a == &cand_norm)
        || (cand_norm.starts_with(&swarm_wt_prefix) && cand_norm.len() > swarm_wt_prefix.len());
    if !matches_known {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "invalid_workspace_root",
            "Requested workspace_root does not match any registered workspace or active worktree.",
        ));
    }

    Ok(candidate)
}

fn strip_implementer_conclusions(text: &str) -> String {
    let mut kept = Vec::new();
    let mut skipping_section = false;
    for line in text.lines() {
        let lower = line.trim().to_ascii_lowercase();
        if lower.starts_with("## implementer conclusion")
            || lower.starts_with("### implementer conclusion")
            || lower.starts_with("implementer conclusion:")
            || lower.starts_with("implementer summary:")
        {
            skipping_section = true;
            continue;
        }
        if skipping_section {
            if line.trim_start().starts_with('#') {
                skipping_section = false;
            } else {
                continue;
            }
        }
        if lower.contains("\"test_results\"") {
            continue;
        }
        kept.push(line);
    }
    let out = kept.join("\n").trim().to_string();
    if out.is_empty() {
        "Perform an independent review from direct workspace and diff inspection.".to_string()
    } else {
        out
    }
}

pub(super) fn augment_board_or_progress(
    state: &DaemonState,
    session_id: &str,
    mut value: serde_json::Value,
) -> serde_json::Value {
    let delegations = state
        .db
        .list_delegations(DelegationFilter {
            parent_session_id: Some(session_id.to_string()),
            ..Default::default()
        })
        .unwrap_or_default();
    let coordinator = delegations
        .iter()
        .rev()
        .find(|d| d.kind == DelegationKind::Swarm)
        .and_then(|d| d.role_name.clone());
    let continuation = state
        .db
        .get_continuation_policy(session_id)
        .ok()
        .flatten();
    let verifier_coverage = compute_verifier_coverage(state, session_id);
    let worker_statuses = compute_worker_statuses(state, session_id);
    if let Some(obj) = value.as_object_mut() {
        obj.insert("coordinator".into(), json!(coordinator));
        obj.insert("delegations".into(), json!(delegations));
        obj.insert("continuation".into(), json!(continuation));
        obj.insert("verifier_coverage".into(), json!(verifier_coverage));
        obj.insert("worker_statuses".into(), json!(worker_statuses));
    }
    value
}

fn compute_worker_statuses(state: &DaemonState, session_id: &str) -> Vec<serde_json::Value> {
    let Some(session) = state.db.get_session(session_id).ok().flatten() else {
        return Vec::new();
    };
    let require_explicit = state
        .config
        .read()
        .unwrap()
        .tool_limits
        .require_explicit_worker_status;
    for msg in session.messages.iter().rev() {
        let swarm_calls: Vec<_> = msg
            .tool_invocations
            .iter()
            .filter(|inv| inv.tool_name.starts_with("swarm/@"))
            .collect();
        if swarm_calls.is_empty() {
            continue;
        }
        return swarm_calls
            .into_iter()
            .map(|inv| {
                let name = inv.tool_name.trim_start_matches("swarm/@");
                let role = inv.args_json.get("role").and_then(|v| v.as_str());
                let is_verifier = inv
                    .args_json
                    .get("checks")
                    .and_then(|v| v.as_array())
                    .is_some_and(|a| !a.is_empty());
                let depends_on = inv
                    .args_json
                    .get("depends_on")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let missing_prerequisites = inv
                    .args_json
                    .get("missing_prerequisites")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let (status_str, failed) = if inv.ended_at.is_none() {
                    ("running".to_string(), false)
                } else if inv.args_json.get("status").and_then(|v| v.as_str())
                    == Some("skipped_missing_prereqs")
                {
                    ("skipped_missing_prereqs".to_string(), true)
                } else if is_verifier {
                    let raw = inv.result_text.as_deref().unwrap_or("");
                    if raw.contains("tool_round_limit") || raw.contains("Reached tool call limit") {
                        ("tool_limit_reached".to_string(), true)
                    } else if inv.is_error {
                        ("failed".to_string(), true)
                    } else {
                        ("completed".to_string(), false)
                    }
                } else {
                    let raw = inv.result_text.as_deref().unwrap_or("");
                    if raw.contains("[status: unreported]") {
                        ("unreported".to_string(), true)
                    } else {
                        let (st, _) = cockpit_core::team::parse_worker_status(
                            raw,
                            inv.is_error,
                            false,
                            require_explicit,
                        );
                        (
                            st.as_str().to_string(),
                            st != cockpit_core::team::WorkerStatus::Completed,
                        )
                    }
                };
                let mut entry = json!({
                    "name": name,
                    "role": role,
                    "status": status_str,
                    "failed": failed,
                    "is_verifier": is_verifier,
                });
                if !depends_on.is_empty() {
                    entry["depends_on"] = json!(depends_on);
                }
                if !missing_prerequisites.is_empty() {
                    entry["missing_prerequisites"] = json!(missing_prerequisites);
                }
                entry
            })
            .collect();
    }
    Vec::new()
}

fn compute_verifier_coverage(state: &DaemonState, session_id: &str) -> Option<serde_json::Value> {
    let session = state.db.get_session(session_id).ok().flatten()?;
    let mut inspected_files: Vec<String> = Vec::new();
    let mut omitted_files: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut complete = true;
    let mut found_verifier = false;

    for msg in session.messages.iter().rev() {
        let mut msg_had_verifier = false;
        for inv in &msg.tool_invocations {
            if !inv.tool_name.starts_with("swarm/@") {
                continue;
            }
            let is_verifier = inv
                .args_json
                .get("checks")
                .and_then(|v| v.as_array())
                .is_some_and(|a| !a.is_empty());
            if !is_verifier {
                continue;
            }
            msg_had_verifier = true;
            found_verifier = true;
            if inv.is_error {
                complete = false;
                warnings.push(format!("{} reported an error", inv.tool_name));
            }
            if let Some(ref raw) = inv.result_text {
                let cleaned = raw
                    .trim()
                    .trim_start_matches("```json")
                    .trim_start_matches("```")
                    .trim_end_matches("```")
                    .trim();
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(cleaned) {
                    if let Some(cov) = parsed.get("coverage") {
                        if cov["complete"].as_bool() == Some(false) {
                            complete = false;
                        }
                        if let Some(reason) = cov["reason"].as_str().filter(|s| !s.trim().is_empty()) {
                            warnings.push(reason.to_string());
                        }
                        if let Some(arr) = cov["inspected_files"].as_array() {
                            for item in arr.iter().filter_map(|v| v.as_str()) {
                                if !inspected_files.contains(&item.to_string()) {
                                    inspected_files.push(item.to_string());
                                }
                            }
                        }
                        if let Some(arr) = cov["omitted_files"].as_array() {
                            for item in arr.iter().filter_map(|v| v.as_str()) {
                                if !omitted_files.contains(&item.to_string()) {
                                    omitted_files.push(item.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
        if msg_had_verifier {
            break;
        }
    }

    if !found_verifier {
        return None;
    }
    if !omitted_files.is_empty() {
        complete = false;
    }
    Some(json!({
        "complete": complete,
        "inspected_files": inspected_files,
        "omitted_files": omitted_files,
        "warnings": warnings,
    }))
}

#[allow(clippy::too_many_arguments)]
fn record_turn_milestone_usage(
    state: &DaemonState,
    milestone_id: &str,
    delegation_id: Option<&str>,
    parent_delegation_id: Option<&str>,
    session_id: &str,
    message_id: Option<&str>,
    provider_id: &str,
    model_id: &str,
    role_name: &str,
    stage: &str,
    attempt_status: AttemptStatus,
    is_retry: bool,
    usage: Option<&TurnUsageSnapshot>,
    granularity: UsageGranularity,
    duration_ms: u64,
) -> Option<f64> {
    let pcfg = state.config.read().unwrap().providers.get(provider_id).cloned();
    let has_tokens = usage.is_some_and(|u| {
        u.input.is_some()
            || u.output.is_some()
            || u.cache_read.is_some()
            || u.cache_write.is_some()
            || u.reasoning.is_some()
    });
    let usage_available = granularity != UsageGranularity::None && has_tokens;
    let billing_mode = if !usage_available {
        MilestoneBillingMode::Unavailable
    } else {
        match pcfg.as_ref().map(|p| p.resolved_billing_mode()) {
            Some("payg") => MilestoneBillingMode::MeasuredPayg,
            Some("local") => MilestoneBillingMode::Local,
            _ => MilestoneBillingMode::Subscription,
        }
    };
    let estimated_cost_usd = match billing_mode {
        MilestoneBillingMode::Local => Some(0.0),
        MilestoneBillingMode::MeasuredPayg | MilestoneBillingMode::Subscription => {
            if let (Some(u), Some(p)) = (usage, pcfg.as_ref()) {
                match (p.input_price_per_mtok, p.output_price_per_mtok) {
                    (Some(in_p), Some(out_p)) => Some(
                        (u.input.unwrap_or(0) as f64 * in_p
                            + u.output.unwrap_or(0) as f64 * out_p)
                            / 1_000_000.0,
                    ),
                    _ => None,
                }
            } else {
                None
            }
        }
        MilestoneBillingMode::Unavailable => None,
    };
    let _ = state.db.record_milestone_usage(NewMilestoneUsageEntry {
        id: None,
        milestone_id: milestone_id.to_string(),
        delegation_id: delegation_id.map(String::from),
        parent_delegation_id: parent_delegation_id.map(String::from),
        session_id: Some(session_id.to_string()),
        message_id: message_id.map(String::from),
        provider_id: provider_id.to_string(),
        model_id: model_id.to_string(),
        role_name: role_name.to_string(),
        stage: stage.to_string(),
        attempt_status,
        is_retry,
        billing_mode,
        usage_available,
        input_tokens: usage.and_then(|u| u.input),
        output_tokens: usage.and_then(|u| u.output),
        cache_read_tokens: usage.and_then(|u| u.cache_read),
        cache_write_tokens: usage.and_then(|u| u.cache_write),
        reasoning_tokens: usage.and_then(|u| u.reasoning),
        estimated_cost_usd,
        duration_ms,
    });
    estimated_cost_usd
}

fn reserve_milestone_budget(
    state: &DaemonState,
    milestone_id: &str,
    delegation_id: Option<&str>,
    session_id: Option<&str>,
    label: &str,
) -> Result<Option<String>, Response> {
    match state
        .db
        .reserve_budget_capacity(milestone_id, delegation_id, label, 0, 0.0)
    {
        Ok(BudgetReservationOutcome::Allowed {
            reservation_id,
            warning,
            ..
        }) => {
            if let Some(w) = warning {
                state.sink.emit_notification(
                    NotificationEvent::new(
                        NotificationKind::BudgetWarning,
                        NotificationSeverity::Warning,
                        "Milestone budget warning",
                        w,
                    )
                    .with_context(
                        session_id.map(String::from),
                        delegation_id.map(String::from),
                        Some(milestone_id.to_string()),
                    ),
                );
            }
            Ok(Some(reservation_id))
        }
        Ok(BudgetReservationOutcome::Blocked { reason }) => {
            state.sink.emit_notification(
                NotificationEvent::new(
                    NotificationKind::BudgetExhausted,
                    NotificationSeverity::Error,
                    "Milestone budget exhausted",
                    reason.clone(),
                )
                .with_context(
                    session_id.map(String::from),
                    delegation_id.map(String::from),
                    Some(milestone_id.to_string()),
                ),
            );
            Err(error_response(
                StatusCode::PAYMENT_REQUIRED,
                "budget_exhausted",
                reason,
            ))
        }
        Err(e) => Err(error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "budget_error",
            e.to_string(),
        )),
    }
}

fn try_trigger_continuation(
    state: Arc<DaemonState>,
    delegation: &DelegationRecord,
    requires_human_decision: bool,
) {
    let Ok(decision) = state
        .db
        .try_claim_continuation(&delegation.id, requires_human_decision)
    else {
        return;
    };
    match decision {
        ContinuationDecision::Continue {
            delegation_id,
            parent_session_id,
            iteration,
            summary,
            partial_output,
        } => {
            let del_clone = delegation.clone();
            tokio::spawn(async move {
                // Give a closing parent turn a brief window to finish releasing its active slot.
                for _ in 0..10 {
                    if state.turns.active_turn_id(&parent_session_id).is_none() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                if state.turns.active_turn_id(&parent_session_id).is_some() {
                    return;
                }
                let Ok(Some(meta)) = state.db.get_session_meta(&parent_session_id) else {
                    return;
                };
                let cfg = state.config.read().unwrap().clone();
                let provider_id = meta.active_provider.unwrap_or_else(|| "codex".into());
                let Some(model_id) = meta.active_model.or_else(|| {
                    cfg.providers
                        .get(&provider_id)?
                        .tiers
                        .resolve("medium")
                        .map(str::to_owned)
                }) else {
                    return;
                };
                if model_policy::validate_explicit_selection(&provider_id, &model_id).is_err() {
                    return;
                }
                let mode = if meta.mode == "work" {
                    Mode::Work
                } else {
                    Mode::Chat
                };
                let prompt = format!(
                    "[Automated Continuation #{iteration} for delegation {delegation_id}]\nResult summary:\n{}\n{}",
                    summary.as_deref().unwrap_or("(no summary)"),
                    partial_output
                        .as_deref()
                        .filter(|p| !p.is_empty())
                        .map(|p| format!("\nPartial output:\n{p}"))
                        .unwrap_or_default()
                );
                state.sink.emit_delegation("continued", del_clone.clone());
                let body = SendTurnBody {
                    provider_id,
                    model_id,
                    mode,
                    approval_policy: ApprovalPolicy::Manual,
                    user_text: prompt,
                    reasoning_effort: None,
                    attachments: None,
                    timeouts: None,
                    tool_limits: None,
                    permission_profile: None,
                    permission_overrides: None,
                    milestone_id: del_clone.milestone_id.clone(),
                };
                let _ = send_turn_with_parent_delegation(state, parent_session_id, body, None).await;
            });
        }
        ContinuationDecision::Pause { reason } => {
            state.sink.emit_notification(
                NotificationEvent::new(
                    NotificationKind::ApprovalRequest,
                    NotificationSeverity::Warning,
                    "Automated continuation paused",
                    reason,
                )
                .with_context(
                    delegation.parent_session_id.clone(),
                    Some(delegation.id.clone()),
                    delegation.milestone_id.clone(),
                ),
            );
        }
        ContinuationDecision::Skip { .. } => {}
    }
}

async fn update_timeouts_config(
    State(state): State<Arc<DaemonState>>,
    Json(body): Json<TimeoutsConfig>,
) -> Response {
    let updated_cfg = {
        let mut cfg = state.config.write().unwrap();
        cfg.timeouts = body;
        cfg.clone()
    };
    if let Err(e) = updated_cfg.save(&state.config_path) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "config_save_failed",
            e.to_string(),
        );
    }
    Json(updated_cfg.timeouts).into_response()
}

async fn get_tool_limits_config(State(state): State<Arc<DaemonState>>) -> Response {
    let cfg = state.config.read().unwrap();
    Json(cfg.tool_limits.clone()).into_response()
}

async fn update_tool_limits_config(
    State(state): State<Arc<DaemonState>>,
    Json(mut body): Json<ToolLimitsConfig>,
) -> Response {
    body.default_max_rounds = body.default_max_rounds.max(1);
    body.board_consultation_max_rounds = body.board_consultation_max_rounds.max(1);
    body.swarm_worker_max_rounds = body.swarm_worker_max_rounds.max(1);
    body.swarm_verifier_max_rounds = body.swarm_verifier_max_rounds.max(1);
    for policy in body.providers.values_mut() {
        policy.max_rounds = policy.max_rounds.map(|n| n.max(1));
    }
    body.providers.retain(|_, p| !p.is_empty());
    let updated_cfg = {
        let mut cfg = state.config.write().unwrap();
        cfg.tool_limits = body;
        cfg.clone()
    };
    if let Err(e) = updated_cfg.save(&state.config_path) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "config_save_failed",
            e.to_string(),
        );
    }
    Json(updated_cfg.tool_limits).into_response()
}

#[derive(Deserialize)]
struct UpdatePermissionProfilesBody {
    #[serde(default)]
    profiles: Option<BTreeMap<String, PermissionProfile>>,
    #[serde(default)]
    delete: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    default_profile: Option<Option<String>>,
}

async fn list_permission_profiles(State(state): State<Arc<DaemonState>>) -> Response {
    let cfg = state.config.read().unwrap();
    Json(json!({
        "profiles": cfg.effective_permission_profiles(),
        "default_profile": cfg
            .default_permission_profile
            .clone()
            .or_else(|| Some("workspace_edit_supervised".into())),
    }))
    .into_response()
}

async fn update_permission_profiles(
    State(state): State<Arc<DaemonState>>,
    Json(body): Json<UpdatePermissionProfilesBody>,
) -> Response {
    let builtins = PermissionProfile::builtins();
    for name in &body.delete {
        if builtins.contains_key(name) {
            let is_overridden = state
                .config
                .read()
                .unwrap()
                .permission_profiles
                .contains_key(name);
            if !is_overridden {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "builtin_profile",
                    format!("Built-in permission profile '{name}' cannot be deleted."),
                );
            }
        }
    }
    if let Some(ref profiles) = body.profiles {
        for name in profiles.keys() {
            let trimmed = name.trim();
            if trimmed.is_empty() || trimmed.len() > 120 || trimmed.chars().any(char::is_control) {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_profile_name",
                    format!("Invalid permission profile name '{name}'."),
                );
            }
        }
    }

    let updated_cfg = {
        let mut cfg = state.config.write().unwrap();
        let prev = cfg.clone();
        for name in &body.delete {
            cfg.permission_profiles.remove(name);
        }
        if let Some(profiles) = body.profiles {
            for (name, mut profile) in profiles {
                let clean = name.trim().to_string();
                profile.name = clean.clone();
                cfg.permission_profiles.insert(clean, profile);
            }
        }
        if let Some(def_opt) = body.default_profile {
            if let Some(ref def_name) = def_opt {
                let clean = def_name.trim();
                let effective = cfg.effective_permission_profiles();
                if !clean.is_empty() && !effective.contains_key(clean) {
                    *cfg = prev;
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "unknown_permission_profile",
                        format!("Default profile '{clean}' does not exist."),
                    );
                }
                cfg.default_permission_profile = (!clean.is_empty()).then(|| clean.to_string());
            } else {
                cfg.default_permission_profile = None;
            }
        }
        cfg.clone()
    };

    if let Err(e) = updated_cfg.save(&state.config_path) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "config_save_failed",
            e.to_string(),
        );
    }

    Json(json!({
        "profiles": updated_cfg.effective_permission_profiles(),
        "default_profile": updated_cfg
            .default_permission_profile
            .clone()
            .or_else(|| Some("workspace_edit_supervised".into())),
    }))
    .into_response()
}

fn build_session_permissions_response(
    state: &DaemonState,
    cfg: &Config,
    session_id: &str,
) -> Response {
    match resolve_session_permissions(cfg, &state.db, session_id, None, None) {
        Ok((profile, _, rec)) => {
            let effective = match rec.as_ref() {
                Some(r) => profile.with_overrides(&r.overrides),
                None => profile,
            };
            Json(json!({
                "session_id": session_id,
                "profile_name": rec.as_ref().and_then(|r| r.profile_name.clone()),
                "effective_profile": effective,
                "overrides": rec.as_ref().map(|r| &r.overrides),
                "updated_at": rec.as_ref().map(|r| r.updated_at.clone()),
            }))
            .into_response()
        }
        Err((status, code, msg)) => error_response(status, code, msg),
    }
}

async fn get_session_permissions(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
) -> Response {
    match state.db.get_session_meta(&session_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Session '{session_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    }
    let cfg = state.config.read().unwrap().clone();
    build_session_permissions_response(&state, &cfg, &session_id)
}

#[derive(Deserialize)]
struct PutSessionPermissionsBody {
    #[serde(default)]
    profile_name: Option<String>,
    #[serde(default)]
    overrides: Option<PermissionOverride>,
}

async fn put_session_permissions(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
    Json(body): Json<PutSessionPermissionsBody>,
) -> Response {
    match state.db.get_session_meta(&session_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Session '{session_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    }
    let cfg = state.config.read().unwrap().clone();
    let clean_profile = body
        .profile_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if let Some(ref name) = clean_profile {
        if !cfg.effective_permission_profiles().contains_key(name) {
            return error_response(
                StatusCode::BAD_REQUEST,
                "unknown_permission_profile",
                format!("Unknown permission profile '{name}'."),
            );
        }
    }
    let overrides = body.overrides.unwrap_or_default();
    if let Err(e) = state.db.set_session_permission_override(
        &session_id,
        clean_profile.as_deref(),
        &overrides,
    ) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        );
    }
    build_session_permissions_response(&state, &cfg, &session_id)
}

async fn delete_session_permissions(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
) -> Response {
    match state.db.get_session_meta(&session_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Session '{session_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    }
    if let Err(e) = state.db.clear_session_permission_override(&session_id) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        );
    }
    let cfg = state.config.read().unwrap().clone();
    build_session_permissions_response(&state, &cfg, &session_id)
}

#[derive(Deserialize)]
struct DelegationsQuery {
    parent_session_id: Option<String>,
    milestone_id: Option<String>,
    parent_delegation_id: Option<String>,
    status: Option<String>,
}

async fn list_delegations(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<DelegationsQuery>,
) -> Response {
    let status = match query.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match raw {
            "queued" => Some(DelegationStatus::Queued),
            "running" => Some(DelegationStatus::Running),
            "completed" => Some(DelegationStatus::Completed),
            "failed" => Some(DelegationStatus::Failed),
            "cancelled" => Some(DelegationStatus::Cancelled),
            "timed_out" => Some(DelegationStatus::TimedOut),
            "paused" => Some(DelegationStatus::Paused),
            _ => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_status",
                    format!("Unsupported delegation status '{raw}'."),
                )
            }
        },
        None => None,
    };
    let filter = DelegationFilter {
        parent_session_id: query
            .parent_session_id
            .filter(|s| !s.trim().is_empty()),
        milestone_id: query.milestone_id.filter(|s| !s.trim().is_empty()),
        parent_delegation_id: query
            .parent_delegation_id
            .filter(|s| !s.trim().is_empty()),
        status,
    };
    match state.db.list_delegations(filter) {
        Ok(list) => Json(list).into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

async fn cancel_delegation(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
) -> Response {
    match state.db.get_delegation(&id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Delegation '{id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    }
    let cancelled = match state.db.cancel_delegation_tree(&id) {
        Ok(v) => v,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    for del in &cancelled {
        if let Some(ref child_sid) = del.child_session_id {
            state.turns.cancel_session(child_sid);
            if del.kind == DelegationKind::WorkflowRun {
                state.workflows.stop_session_for_delete(child_sid).await;
            }
        }
        if let (Some(ref parent_sid), Some(ref role)) = (&del.parent_session_id, &del.role_name) {
            if matches!(
                del.kind,
                DelegationKind::SwarmWorker | DelegationKind::SwarmVerifier
            ) {
                let worker_name = role.trim_start_matches('@');
                if let Ok(prog) = state.db.progress(parent_sid) {
                    if let Some(tasks) = prog.get("tasks").and_then(|v| v.as_array()) {
                        for t in tasks {
                            if t["name"].as_str() == Some(worker_name)
                                && t["status"].as_str() == Some("running")
                            {
                                if let Some(run_id) = t["run"].as_str() {
                                    let _ = state.db.end_assignment(
                                        parent_sid,
                                        run_id,
                                        worker_name,
                                        "stopping",
                                        0,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        state.sink.emit_delegation("cancelled", del.clone());
    }
    Json(json!({ "cancelled": cancelled })).into_response()
}

async fn get_session_continuation(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
) -> Response {
    match state.db.get_session_meta(&session_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Session '{session_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    }
    match state.db.get_continuation_policy(&session_id) {
        Ok(Some(rec)) => Json(rec).into_response(),
        Ok(None) => {
            let defaults = state.config.read().unwrap().continuation.clone();
            Json(ContinuationPolicyRecord {
                session_id,
                enabled: defaults.enabled,
                max_iterations: defaults.max_iterations,
                max_duration_secs: defaults.max_duration_secs,
                max_tokens: defaults.max_tokens,
                max_cost_usd: defaults.max_cost_usd,
                max_consecutive_failures: defaults.max_consecutive_failures,
                pause_on_human_decision: defaults.pause_on_human_decision,
                iterations_used: 0,
                consecutive_failures: 0,
                started_at: None,
                updated_at: now_iso(),
            })
            .into_response()
        }
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct PutContinuationBody {
    enabled: bool,
    max_iterations: u32,
    max_duration_secs: u64,
    max_tokens: Option<u64>,
    max_cost_usd: Option<f64>,
    max_consecutive_failures: u32,
    pause_on_human_decision: bool,
}

impl Default for PutContinuationBody {
    fn default() -> Self {
        let d = ContinuationPolicyInput::default();
        Self {
            enabled: d.enabled,
            max_iterations: d.max_iterations,
            max_duration_secs: d.max_duration_secs,
            max_tokens: d.max_tokens,
            max_cost_usd: d.max_cost_usd,
            max_consecutive_failures: d.max_consecutive_failures,
            pause_on_human_decision: d.pause_on_human_decision,
        }
    }
}

async fn put_session_continuation(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
    Json(body): Json<PutContinuationBody>,
) -> Response {
    match state.db.get_session_meta(&session_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Session '{session_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    }
    let input = ContinuationPolicyInput {
        enabled: body.enabled,
        max_iterations: body.max_iterations,
        max_duration_secs: body.max_duration_secs,
        max_tokens: body.max_tokens,
        max_cost_usd: body.max_cost_usd,
        max_consecutive_failures: body.max_consecutive_failures,
        pause_on_human_decision: body.pause_on_human_decision,
    };
    match state.db.upsert_continuation_policy(&session_id, input) {
        Ok(rec) => Json(rec).into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

#[derive(Deserialize)]
struct MilestonesQuery {
    workspace_id: Option<String>,
}

async fn list_milestones(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<MilestonesQuery>,
) -> Response {
    let ws = query
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match state.db.list_milestones(ws) {
        Ok(list) => Json(list).into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

#[derive(Deserialize)]
struct CreateMilestoneBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    root_session_id: Option<String>,
    title: String,
    #[serde(default)]
    budget: Option<MilestoneBudgetInput>,
}

async fn create_milestone(
    State(state): State<Arc<DaemonState>>,
    Json(body): Json<CreateMilestoneBody>,
) -> Response {
    let title = body.title.trim();
    if title.is_empty() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_milestone",
            "Milestone title is required.",
        );
    }
    let milestone = match state.db.create_milestone(
        body.workspace_id.as_deref().filter(|s| !s.trim().is_empty()),
        body.root_session_id
            .as_deref()
            .filter(|s| !s.trim().is_empty()),
        title,
    ) {
        Ok(m) => m,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let budget_to_apply = body.budget.or_else(|| {
        let cfg = state.config.read().unwrap();
        if cfg.budgets.max_tokens.is_some()
            || cfg.budgets.max_cost_usd.is_some()
            || cfg.budgets.max_elapsed_secs.is_some()
        {
            Some(MilestoneBudgetInput::from(&cfg.budgets))
        } else {
            None
        }
    });
    if let Some(budget) = budget_to_apply {
        if let Err(e) = state.db.set_milestone_budget(&milestone.id, budget) {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            );
        }
    }
    (StatusCode::CREATED, Json(milestone)).into_response()
}

#[derive(Deserialize)]
struct MilestoneUsageQuery {
    provider_id: Option<String>,
    model_id: Option<String>,
    role_name: Option<String>,
    stage: Option<String>,
    attempt_status: Option<String>,
    include_retries: Option<bool>,
    format: Option<String>,
}

fn parse_usage_filter(query: &MilestoneUsageQuery) -> Result<MilestoneUsageFilter, Response> {
    let attempt_status = match query
        .attempt_status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("completed") => Some(AttemptStatus::Completed),
        Some("failed") => Some(AttemptStatus::Failed),
        Some("cancelled") => Some(AttemptStatus::Cancelled),
        Some("timed_out") => Some(AttemptStatus::TimedOut),
        Some(other) => {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                "invalid_attempt_status",
                format!("Unsupported attempt_status '{other}'."),
            ))
        }
        None => None,
    };
    Ok(MilestoneUsageFilter {
        provider_id: query
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        model_id: query
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        role_name: query
            .role_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        stage: query
            .stage
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        attempt_status,
        include_retries: query.include_retries,
    })
}

async fn get_milestone_usage(
    State(state): State<Arc<DaemonState>>,
    Path(milestone_id): Path<String>,
    Query(query): Query<MilestoneUsageQuery>,
) -> Response {
    let filter = match parse_usage_filter(&query) {
        Ok(f) => f,
        Err(resp) => return resp,
    };
    match state.db.milestone_usage_report(&milestone_id, &filter) {
        Ok(Some(report)) => Json(report).into_response(),
        Ok(None) => error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Milestone '{milestone_id}' not found."),
        ),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

async fn export_milestone_usage(
    State(state): State<Arc<DaemonState>>,
    Path(milestone_id): Path<String>,
    Query(query): Query<MilestoneUsageQuery>,
) -> Response {
    let fmt = query
        .format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("json")
        .to_ascii_lowercase();
    if !matches!(fmt.as_str(), "csv" | "json") {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_format",
            "Export format must be 'csv' or 'json'.",
        );
    }
    let filter = match parse_usage_filter(&query) {
        Ok(f) => f,
        Err(resp) => return resp,
    };
    let report = match state.db.milestone_usage_report(&milestone_id, &filter) {
        Ok(Some(r)) => r,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Milestone '{milestone_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    if fmt == "csv" {
        let csv = export_milestone_usage_csv(&report);
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"milestone-{milestone_id}-usage.csv\""),
                ),
            ],
            csv,
        )
            .into_response()
    } else {
        let json_str = export_milestone_usage_json(&report);
        (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/json; charset=utf-8".to_string(),
                ),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"milestone-{milestone_id}-usage.json\""),
                ),
            ],
            json_str,
        )
            .into_response()
    }
}

async fn get_milestone_budget(
    State(state): State<Arc<DaemonState>>,
    Path(milestone_id): Path<String>,
) -> Response {
    let milestone = match state.db.get_milestone(&milestone_id) {
        Ok(Some(m)) => m,
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Milestone '{milestone_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    match state.db.get_milestone_budget(&milestone.id) {
        Ok(Some(summary)) => Json(summary).into_response(),
        Ok(None) => {
            let defaults = MilestoneBudgetInput::from(&state.config.read().unwrap().budgets);
            let report = state
                .db
                .milestone_usage_report(&milestone.id, &Default::default())
                .ok()
                .flatten();
            let spent_tokens = report.as_ref().map(|r| r.totals.total_tokens).unwrap_or(0);
            let spent_cost_usd = report.as_ref().map(|r| r.totals.total_cost_usd).unwrap_or(0.0);
            let missing = report
                .as_ref()
                .map(|r| r.totals.missing_usage_calls)
                .unwrap_or(0);
            Json(cockpit_core::budget::BudgetSummary {
                milestone_id: milestone.id,
                inherited_from_milestone_id: None,
                max_tokens: None,
                max_cost_usd: None,
                max_elapsed_secs: None,
                warning_threshold_pct: defaults.warning_threshold_pct,
                stop_threshold_pct: defaults.stop_threshold_pct,
                unavailable_telemetry_policy: defaults.unavailable_telemetry_policy,
                spent_tokens,
                spent_cost_usd,
                elapsed_secs: 0,
                active_reserved_tokens: 0,
                active_reserved_cost_usd: 0.0,
                pending_extensions: Vec::new(),
                exhausted: false,
                warning_emitted: false,
                missing_telemetry_count: missing,
                started_at: None,
                updated_at: milestone.updated_at,
            })
            .into_response()
        }
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

async fn put_milestone_budget(
    State(state): State<Arc<DaemonState>>,
    Path(milestone_id): Path<String>,
    Json(body): Json<MilestoneBudgetInput>,
) -> Response {
    match state.db.get_milestone(&milestone_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Milestone '{milestone_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    }
    if let Err(e) = state.db.set_milestone_budget(&milestone_id, body) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        );
    }
    match state.db.get_milestone_budget(&milestone_id) {
        Ok(Some(summary)) => Json(summary).into_response(),
        Ok(None) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "Budget missing after save.",
        ),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

#[derive(Deserialize)]
struct RequestBudgetExtensionBody {
    #[serde(default)]
    requested_add_tokens: Option<u64>,
    #[serde(default)]
    requested_add_cost_usd: Option<f64>,
    #[serde(default)]
    requested_add_elapsed_secs: Option<u64>,
    #[serde(default)]
    reason: Option<String>,
}

async fn request_milestone_budget_extension(
    State(state): State<Arc<DaemonState>>,
    Path(milestone_id): Path<String>,
    Json(body): Json<RequestBudgetExtensionBody>,
) -> Response {
    match state.db.get_milestone(&milestone_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Milestone '{milestone_id}' not found."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    }
    match state.db.request_budget_extension(
        &milestone_id,
        body.requested_add_tokens,
        body.requested_add_cost_usd,
        body.requested_add_elapsed_secs,
        body.reason.as_deref(),
    ) {
        Ok(ext) => {
            state.sink.emit_notification(
                NotificationEvent::new(
                    NotificationKind::ApprovalRequest,
                    NotificationSeverity::Warning,
                    "Budget extension requested",
                    body.reason
                        .unwrap_or_else(|| "Milestone budget extension requires approval.".into()),
                )
                .with_context(None, None, Some(milestone_id)),
            );
            (StatusCode::CREATED, Json(ext)).into_response()
        }
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

#[derive(Deserialize)]
struct DecideBudgetExtensionBody {
    approved: bool,
}

async fn decide_milestone_budget_extension(
    State(state): State<Arc<DaemonState>>,
    Path((milestone_id, ext_id)): Path<(String, String)>,
    Json(body): Json<DecideBudgetExtensionBody>,
) -> Response {
    let ext = match state.db.decide_budget_extension(&ext_id, body.approved) {
        Ok(Some(e)) if e.milestone_id == milestone_id => e,
        Ok(Some(_)) | Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Budget extension '{ext_id}' not found for milestone '{milestone_id}'."),
            )
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
    let budget = state.db.get_milestone_budget(&milestone_id).ok().flatten();
    Json(json!({
        "extension": ext,
        "budget": budget,
    }))
    .into_response()
}
