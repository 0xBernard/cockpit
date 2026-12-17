use crate::{
    auth::{require_bearer_auth, AuthToken},
    webhooks::{
        open_gate_envelope_from_record, open_gate_envelope_from_run, DaemonBroadcastEvent,
        OpenGateEnvelope,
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
use cockpit_core::{
    config::{is_builtin_provider, resolve_workspace_env, validate_env_map, ProviderConfig},
    store::{
        new_id, now_iso, MessageRecord, SessionRecord, UsageEventRecord, WorkflowRunRecord,
        WorkspaceRecord,
    },
    workflow::{
        artifacts::{resolve_run_artifact_path, run_dir_for, validate_safe_rel_path},
        default_workflows_dir, find_standalone_trigger_file, find_workflow_file, load_triggers,
        validate_workflow_id, workspace_workflows_dir, write_toml_atomic,
    },
    ApprovalPolicy, Attachment, BackendCapabilities, BackendHealth, BackendRegistry, GateAnswer,
    InstructionDoc, Mode, ModelSpec, ProviderQuota, SessionWorktreeRequest, SkillSummary,
    StandaloneTriggerDef, StartWorkflowRequest, TriggerDef, TurnInput, WorkflowDefinition,
    WorkflowError, WorkflowSummary, WorkflowValidationIssue, WorkspaceSnapshot,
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
    pub capabilities: Option<BackendCapabilities>,
    pub health: BackendHealth,
    pub models: Vec<ModelSpec>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BootstrapPayload {
    pub workspaces: Vec<WorkspaceRecord>,
    pub sessions: Vec<SessionRecord>,
    pub usage_events: Vec<UsageEventRecord>,
    pub providers: Vec<ProviderBootstrap>,
    pub quotas: Vec<ProviderQuota>,
    pub workflows: Vec<WorkflowSummary>,
    pub workflow_runs: Vec<WorkflowRunRecord>,
    pub skill_dirs: Vec<String>,
    pub skills: Vec<SkillSummary>,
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
    worktree: Option<SessionWorktreeRequest>,
}

#[derive(Clone, Debug, Deserialize)]
struct PatchSessionBody {
    title: Option<String>,
    provider_id: Option<String>,
    model_id: Option<String>,
    mode: Option<Mode>,
    workspace_id: Option<String>,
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

mod local_runs;

pub fn build_router(state: Arc<DaemonState>) -> Router {
    let auth_token = AuthToken(state.token.clone());

    let protected = Router::new()
        // Health & Capabilities
        .route("/api/capabilities", get(get_capabilities))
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
            patch(patch_session).delete(delete_session),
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

async fn get_capabilities() -> impl IntoResponse {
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
            "workflow_stacks_v1": true,
        }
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

async fn upsert_workspace(
    State(state): State<Arc<DaemonState>>,
    Json(body): Json<UpsertWorkspaceBody>,
) -> Response {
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
        Ok(ws) => (StatusCode::OK, Json(ws)).into_response(),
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
    let res = match tokio::task::spawn_blocking(move || workflows.start_run_idempotent(req)).await {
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

async fn get_bootstrap(State(state): State<Arc<DaemonState>>) -> Response {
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
    let backends: Vec<(
        String,
        ProviderConfig,
        Option<Arc<dyn cockpit_core::Backend>>,
    )> = {
        let reg = state.registry.read().unwrap();
        cfg.providers
            .iter()
            .map(|(id, pcfg)| {
                let backend = reg.get(id);
                (id.clone(), pcfg.clone(), backend)
            })
            .collect()
    };

    let provider_futs = backends.into_iter().map(|(id, pcfg, backend)| async move {
        let capabilities = backend.as_ref().map(|b| b.capabilities());
        let (health, models) = if !pcfg.enabled {
            (
                BackendHealth {
                    reachable: false,
                    authenticated: None,
                    version: None,
                    message: Some("Provider disabled".into()),
                },
                Vec::new(),
            )
        } else {
            match backend {
                Some(b) => {
                    let (h_res, m_res) = tokio::join!(b.health_check(), b.list_models());
                    let h = h_res.unwrap_or(BackendHealth {
                        reachable: false,
                        authenticated: None,
                        version: None,
                        message: Some("Health check failed".into()),
                    });
                    let m = m_res.unwrap_or_default();
                    (h, m)
                }
                None => (
                    BackendHealth {
                        reachable: false,
                        authenticated: None,
                        version: None,
                        message: Some("Adapter not enabled".into()),
                    },
                    Vec::new(),
                ),
            }
        };
        let display_name = pcfg.display_label(&id);
        let billing_mode = pcfg.resolved_billing_mode().to_string();
        let is_builtin = is_builtin_provider(&id);
        ProviderBootstrap {
            id,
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
            model_catalog: pcfg.model_catalog,
            credits_balance_usd: pcfg.credits_balance_usd,
            input_price_per_mtok: pcfg.input_price_per_mtok,
            output_price_per_mtok: pcfg.output_price_per_mtok,
            capabilities,
            health,
            models,
        }
    });

    let providers = join_all(provider_futs).await;
    let quotas = state.quotas.snapshot(&cfg);
    // Provider probes may take seconds. Read the transcript afterwards so a
    // reconnect during a completed turn observes the final SQLite state.
    let sessions = match state.db.list_sessions() {
        Ok(v) => v,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        }
    };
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
    let workflow_runs = match state.db.list_workflow_runs() {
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

    Json(BootstrapPayload {
        workspaces,
        sessions,
        usage_events,
        providers,
        quotas,
        workflows,
        workflow_runs,
        skill_dirs,
        skills,
    })
    .into_response()
}

async fn create_session(
    State(state): State<Arc<DaemonState>>,
    Json(body): Json<CreateSessionBody>,
) -> Response {
    let wants_worktree = body.worktree.as_ref().is_some_and(|w| w.enabled);
    if !wants_worktree {
        return match state.db.create_session(
            body.workspace_id.as_deref(),
            body.mode,
            &body.title,
            body.active_provider.as_deref(),
            body.active_model.as_deref(),
        ) {
            Ok(session) => (StatusCode::CREATED, Json(session)).into_response(),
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

    let mut session = match state.db.create_session_with_id(
        Some(&session_id),
        Some(&ws.id),
        body.mode,
        &body.title,
        body.active_provider.as_deref(),
        body.active_model.as_deref(),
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

    session.worktree_path = Some(wt_path_str);
    session.worktree_branch = prov.branch;
    session.worktree_base_ref = Some(base_ref);
    session.worktree_status = Some("active".into());
    (StatusCode::CREATED, Json(session)).into_response()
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
    local_response(state.db.board(&driver))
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
    };
    adviser_reply(
        consult_inner(state, body, Some(&job.role), None, Some(&job.id)),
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

async fn read_board(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    local_response(state.db.board(&id))
}
async fn edit_board(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Json(edit): Json<cockpit_core::store::knowledge::BoardEdit>,
) -> Response {
    local_response(state.db.edit_board(&id, edit))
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
    format!("You are {agent}. Own task only. No delegation. {access} Report only observed evidence and gaps. Other assignments are context only:\n{}\n\n",worker.board)
}

async fn consult(State(state): State<Arc<DaemonState>>, Json(body): Json<ConsultBody>) -> Response {
    consult_inner(state, body, None, None, None).await
}

async fn consult_inner(
    state: Arc<DaemonState>,
    body: ConsultBody,
    expected: Option<&cockpit_core::store::knowledge::Role>,
    worker: Option<cockpit_core::team::Worker>,
    plan_task: Option<&str>,
) -> Response {
    use cockpit_core::store::{consultations::Thread, sha256_hex};
    let ConsultBody {
        driver_id,
        thread,
        agent,
        session_policy,
        preview,
        reply_only,
        provider_id,
        model_id,
        user_text,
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
    let mut adviser_context = String::new();
    let mut scope = serde_json::Value::Null;
    if let Some(ref parent) = driver_id {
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
            adviser_context = format!("Assigned role: {}\n{}\n\n", r.name, r.instructions);
        }
        scope = json!([wiki.workspace_id, wiki.enabled && wiki.advisers, role]);
        if let Some(id) = plan_task {
            scope = json!([scope, "plan", id]);
        }
        if let Some(w) = &worker {
            scope = json!([scope, w.run, w.root, w.readonly]);
            adviser_context.push_str(&worker_context(&agent, w));
        }
        adviser_context.push_str(&wiki.recall(&user_text, true));
    }
    let (transport, profile, tuning) = {
        let config = state.config.read().unwrap();
        let Some(provider) = config.providers.get(&provider_id).filter(|p| p.enabled) else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "provider_disabled",
                "Unknown or disabled provider",
            );
        };
        let profile = sha256_hex(
            json!([
                provider_id,
                model_id,
                provider.transport,
                provider.base_url,
                provider.binary,
                provider.api_key_env,
                provider.api_key_file,
                provider.auth_source,
                provider.default_effort,
                provider.permission_mode,
                provider.allowed_tools
            ])
            .to_string()
            .as_bytes(),
        );
        let tuning = config
            .consultation
            .get(&format!("{provider_id}:{model_id}"))
            .or_else(|| config.consultation.get(&provider_id))
            .cloned()
            .unwrap_or_default();
        (provider.transport.clone(), profile, tuning)
    };
    let Some(backend) = state.registry.read().unwrap().get(&provider_id) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "provider_unavailable",
            "Provider unavailable",
        );
    };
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
        driver_id,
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
    let mut input = TurnInput::new(
        &session_id,
        provider_id,
        transport,
        model_id,
        Mode::Chat,
        plan.prompt,
    );
    if let Some(w) = &worker {
        if let Some(root) = w
            .root
            .as_ref()
            .filter(|_| !w.readonly || backend.capabilities().supports_readonly_sandbox)
        {
            input.mode = Mode::Work;
            input.workspace_root_override = Some(root.clone());
            input.sandbox_policy = Some(if w.readonly {
                cockpit_core::SandboxPolicy::ReadOnly
            } else {
                cockpit_core::SandboxPolicy::WorkspaceWrite
            });
        }
    }
    input.is_subagent = true;
    input.adviser_context = adviser_context;
    input.env.insert("COCKPIT_CONSULT".into(), "1".into());
    let began = std::time::Instant::now();
    let mut first_text_ms = None;
    let mut stale = false;
    let mut started = match state.turns.start_turn(backend, input) {
        Ok(turn) => turn,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "turn_start_error",
                e.to_string(),
            )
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
    let result = tokio::time::timeout(
        Duration::from_secs(if worker.is_some() { 900 } else { 180 }),
        async {
            // Drain the bounded channel while awaiting durable completion.
            while let Some(env) = started.events.recv().await {
                match env.event {
                    cockpit_core::TurnEvent::TextDelta { text } if !text.is_empty() => {
                        first_text_ms.get_or_insert(began.elapsed().as_millis() as u64);
                    }
                    cockpit_core::TurnEvent::Warning { code, .. }
                        if code == "stale_acp_session" =>
                    {
                        stale = true
                    }
                    _ => {}
                }
            }
            started.completion.await
        },
    )
    .await;
    let outcome = match result {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(_)) => {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "turn_lost", "Turn lost")
        }
        Err(_) => {
            return error_response(
                StatusCode::GATEWAY_TIMEOUT,
                "consult_timeout",
                "Consultation timed out",
            )
        }
    };
    let failure = match outcome.status {
        cockpit_core::TurnFinalStatus::Completed if !outcome.content_md.trim().is_empty() => None,
        cockpit_core::TurnFinalStatus::Cancelled => Some("Consultation cancelled".to_string()),
        _ => Some(
            outcome
                .error_message
                .unwrap_or_else(|| "No answer returned".into()),
        ),
    };
    let Ok(Some(record)) = state.db.get_session(&session_id) else {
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
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "Consultation message missing",
        );
    };
    let resumed = decision.action == "resume"
        && !stale
        && (matches!(adviser.transport.as_str(), "openai_compat" | "chatgpt_plan")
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
    let actual = json!({"resumed":resumed, "first_text_ms":first_text_ms,
        "cache_read_tokens":message.usage.as_ref().and_then(|u|u.cache_read_tokens),
        "output_tokens":message.usage.as_ref().and_then(|u|u.output_tokens),
        "input_tokens":message.usage.as_ref().and_then(|u|u.input_tokens),
        "latency_ms":began.elapsed().as_millis() as u64});
    let mut result = json!({
        "message_id":message.id, "session_id":session_id, "failure":failure,
        "decision":decision, "actual":actual, "thread":external
    });
    if reply_only {
        result["answer"] = json!(message.content_md);
    } else {
        result["session"] = json!(record);
    }
    Json(result).into_response()
}

async fn preview_context(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Json(body): Json<SendTurnBody>,
) -> Response {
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
    let after = if matches!(transport.as_str(), "openai_compat" | "chatgpt_plan") {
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

    let is_enabled = {
        let cfg = state.config.read().unwrap();
        cfg.providers
            .get(&body.provider_id)
            .map(|p| p.enabled)
            .unwrap_or(true)
    };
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

    let transport_kind = {
        let cfg = state.config.read().unwrap();
        cfg.providers
            .get(&body.provider_id)
            .map(|p| p.transport.clone())
            .unwrap_or_else(|| body.provider_id.clone())
    };

    let has_active_binding = state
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

    let mut input = TurnInput::new(
        session_id.clone(),
        body.provider_id,
        transport_kind.clone(),
        body.model_id,
        body.mode,
        body.user_text,
    );
    input.approval_policy = body.approval_policy;
    if matches!(
        input.transport_kind.as_str(),
        "codex_cli" | "opencode_cli" | "claude_cli"
    ) {
        input
            .env
            .insert("COCKPIT_DRIVER_SESSION_ID".into(), session_id.clone());
    }
    input.catch_up = true;
    input.interactive = true;
    let swarm = cockpit_core::team::command(&input.user_text).map(str::to_owned);
    let acp = swarm.is_none()
        && input.transport_kind == "agy_acp"
        && state.db.acp_roles(&session_id).unwrap_or(false);
    if acp
        || swarm.is_some()
        || matches!(
            input.transport_kind.as_str(),
            "openai_compat" | "chatgpt_plan"
        )
    {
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
            let driver = Arc::new(DriverTeam {
                acp,
                primary: (input.provider_id.clone(), input.model_id.clone()),
                state: state.clone(),
                driver: session_id.clone(),
                roles,
            });
            let mut team = cockpit_core::team::Team::new(&driver.roles, swarm, driver.clone());
            if team.swarm.is_some() {
                let root = state
                    .config
                    .read()
                    .unwrap()
                    .worktrees
                    .resolve_root_dir(&state.data_dir, &state.home_dir);
                let Ok((limit, _)) = state.db.limits(&session_id) else {
                    return error_response(StatusCode::CONFLICT, "budget", "Budget unavailable");
                };
                team.worker_limit = limit;
                match team.configure_swarm() {
                    Ok(true) => input.sandbox_policy = Some(cockpit_core::SandboxPolicy::ReadOnly),
                    Ok(false) => {}
                    Err(e) => return error_response(StatusCode::BAD_REQUEST, "swarm_setup", e),
                }
                team.isolation = Some((state.worktrees.clone(), root));
                if let Ok(history) = state.db.driver_history(&session_id, 0, i64::MAX) {
                    let recent:Vec<_>=history.iter().rev().take(8).rev().map(|m|json!({"role":m.role,"content":m.content.chars().take(2000).collect::<String>()})).collect();
                    team.recent = json!(recent).to_string();
                }
            }
            input.team = Some(team);
        }
    }
    input.reasoning_effort = body.reasoning_effort;
    input.attachments = body.attachments.unwrap_or_default();

    let mut effective_ws_root: Option<PathBuf> = None;
    if let Ok(Some(meta)) = state.db.get_session_meta(&session_id) {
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
                let mut env = {
                    let cfg = state.config.read().unwrap();
                    resolve_workspace_env(
                        &cfg,
                        &ws,
                        &state.home_dir,
                        &state.data_dir,
                        &effective_root,
                    )
                };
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
                input.env.extend(env);
            }
        }
    }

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

    let mut started = match state.turns.start_turn(backend, input) {
        Ok(s) => s,
        Err(err) => {
            let status = match err {
                cockpit_core::TurnStartError::SessionNotFound(_) => StatusCode::NOT_FOUND,
                cockpit_core::TurnStartError::SessionBusy(_) => StatusCode::CONFLICT,
                cockpit_core::TurnStartError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
            };
            return error_response(status, "turn_start_error", err.to_string());
        }
    };

    let events_tx = state.events_tx.clone();
    tokio::spawn(async move {
        while let Some(env) = started.events.recv().await {
            let _ = events_tx.send(DaemonBroadcastEvent::TurnEvent(env));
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
        Some(b) => match b.health_check().await {
            Ok(h) => Json(h).into_response(),
            Err(e) => error_response(
                StatusCode::BAD_GATEWAY,
                "health_check_failed",
                e.to_string(),
            ),
        },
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
    let backend = state.registry.read().unwrap().get(&provider_id);
    match backend {
        Some(b) => match b.list_models().await {
            Ok(models) => Json(models).into_response(),
            Err(e) => error_response(StatusCode::BAD_GATEWAY, "list_models_failed", e.to_string()),
        },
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
    let home = state.home_dir.clone();
    let root = PathBuf::from(ws.root_path);
    match tokio::task::spawn_blocking(move || cockpit_core::inspect_workspace(&home, &root)).await {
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
    let updated_cfg = {
        let mut cfg = state.config.write().unwrap();
        let entry = cfg
            .providers
            .entry(clean_id)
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
        cfg.clone()
    };

    if let Err(e) = updated_cfg.save(&state.config_path) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "config_save_failed",
            e.to_string(),
        );
    }
    state.quotas.invalidate(provider_id.trim()).await;
    let new_reg = BackendRegistry::from_config(&updated_cfg);
    *state.registry.write().unwrap() = new_reg;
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
    let updated_cfg = {
        let mut cfg = state.config.write().unwrap();
        cfg.providers.remove(&provider_id);
        cfg.clone()
    };
    if let Err(e) = updated_cfg.save(&state.config_path) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "config_save_failed",
            e.to_string(),
        );
    }
    let new_reg = BackendRegistry::from_config(&updated_cfg);
    *state.registry.write().unwrap() = new_reg;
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

async fn events_sse(
    State(state): State<Arc<DaemonState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.events_tx.subscribe();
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

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}
