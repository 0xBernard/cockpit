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
    config::ProviderConfig,
    store::{MessageRecord, SessionRecord, UsageEventRecord, WorkflowRunRecord, WorkspaceRecord},
    workflow::artifacts::{resolve_run_artifact_path, run_dir_for, validate_safe_rel_path},
    Attachment, BackendCapabilities, BackendHealth, BackendRegistry, GateAnswer, Mode, ModelSpec,
    ProviderQuota, SkillSummary, StartWorkflowRequest, TurnInput, WorkflowError, WorkflowSummary,
};
use futures_util::{
    future::join_all,
    stream::{self, Stream},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::HashMap, convert::Infallible, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::broadcast::error::RecvError;
use tower_http::cors::{AllowOrigin, CorsLayer};

pub const DAEMON_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Serialize)]
pub struct ProviderBootstrap {
    pub id: String,
    pub enabled: bool,
    pub transport: String,
    pub binary: Option<String>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub default_effort: Option<String>,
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
}

#[derive(Clone, Debug, Deserialize)]
struct SkillsQuery {
    workspace_id: Option<String>,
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
    session_id: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    workflow_id: String,
    provider_id: String,
    model_id: String,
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
    user_text: String,
    #[serde(default)]
    reasoning_effort: Option<String>,
    #[serde(default)]
    attachments: Option<Vec<Attachment>>,
}

#[derive(Clone, Debug, Deserialize)]
struct ProviderConfigPatch {
    enabled: Option<bool>,
    transport: Option<String>,
    binary: Option<String>,
    base_url: Option<String>,
    api_key_env: Option<String>,
    default_effort: Option<String>,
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
        .route("/api/workflows", get(list_workflows))
        .route("/api/skills", get(list_skills))
        .route("/api/runs", get(list_runs).post(start_run))
        .route("/api/runs/{id}", get(get_run))
        .route(
            "/api/runs/{id}/artifacts/{*rel_path}",
            get(get_run_artifact),
        )
        .route("/api/runs/{id}/gates/{gate_id}", post(decide_gate))
        .route("/api/runs/{id}/abort", post(abort_run))
        .route("/api/runs/{id}/resume", post(resume_run))
        .route("/api/gates", get(list_gates))
        .route("/api/triggers", get(list_triggers))
        .route("/api/triggers/{trigger_id}/tick", post(tick_trigger))
        // Workbench parity
        .route("/api/bootstrap", get(get_bootstrap))
        .route("/api/sessions", post(create_session))
        .route(
            "/api/sessions/{id}",
            patch(patch_session).delete(delete_session),
        )
        .route("/api/sessions/{id}/turns", post(send_turn))
        .route("/api/sessions/{id}/cancel", post(cancel_turn))
        .route("/api/bindings/{id}", delete(invalidate_binding))
        .route("/api/providers/quotas", get(get_provider_quotas))
        .route("/api/providers/{id}/health", post(check_provider_health))
        .route(
            "/api/providers/{id}/models/refresh",
            post(refresh_provider_models),
        )
        .route("/api/providers/{id}", patch(update_provider_config))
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
    match state.db.upsert_workspace(
        &body.name,
        &body.root_path,
        body.default_provider.as_deref(),
        body.default_model.as_deref(),
    ) {
        Ok(ws) => (StatusCode::OK, Json(ws)).into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        ),
    }
}

async fn list_workflows(State(state): State<Arc<DaemonState>>) -> impl IntoResponse {
    Json(state.workflows.list_available())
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

    let idempotency_key = body
        .idempotency_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or(header_idem);

    let req = StartWorkflowRequest {
        session_id: body.session_id.unwrap_or_default(),
        workspace_id: body.workspace_id,
        workflow_id: body.workflow_id,
        provider_id: body.provider_id,
        model_id: body.model_id,
        user_goal: body.user_goal,
        approved_plan_md: body.approved_plan_md,
        idempotency_key,
        reasoning_effort: body.reasoning_effort,
        check_commands: body.check_commands,
        skip_checks: body.skip_checks,
        ..Default::default()
    };

    match state.workflows.start_run_idempotent(req) {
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
        ProviderBootstrap {
            id,
            enabled: pcfg.enabled,
            transport: pcfg.transport,
            binary: pcfg.binary.map(|p| p.display().to_string()),
            base_url: pcfg.base_url,
            api_key_env: pcfg.api_key_env,
            default_effort: pcfg.default_effort,
            capabilities,
            health,
            models,
        }
    });

    let (providers, quotas) = tokio::join!(
        join_all(provider_futs),
        cockpit_core::quota::check_all_provider_quotas_with_config(Some(&cfg)),
    );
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
    match state.db.create_session(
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
    }
}

async fn patch_session(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
    Json(body): Json<PatchSessionBody>,
) -> Response {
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
) -> Response {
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

    let mut input = TurnInput::new(
        session_id,
        body.provider_id,
        transport_kind,
        body.model_id,
        body.mode,
        body.user_text,
    );
    input.reasoning_effort = body.reasoning_effort;
    input.attachments = body.attachments.unwrap_or_default();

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

async fn cancel_turn(
    State(state): State<Arc<DaemonState>>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.turns.cancel_session(&session_id) {
        let _ = state.db.set_session_status(&session_id, "idle");
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn get_provider_quotas(State(state): State<Arc<DaemonState>>) -> impl IntoResponse {
    let cfg = state.config.read().unwrap().clone();
    Json(cockpit_core::quota::check_all_provider_quotas_with_config(Some(&cfg)).await)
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

async fn update_provider_config(
    State(state): State<Arc<DaemonState>>,
    Path(provider_id): Path<String>,
    Json(patch): Json<ProviderConfigPatch>,
) -> Response {
    let updated_cfg = {
        let mut cfg = state.config.write().unwrap();
        let entry = cfg
            .providers
            .entry(provider_id)
            .or_insert_with(|| ProviderConfig {
                enabled: patch.enabled.unwrap_or(true),
                transport: patch.transport.clone().unwrap_or_else(|| "agy_cli".into()),
                binary: None,
                base_url: None,
                api_key_env: None,
                api_key_file: None,
                auth_source: None,
                default_effort: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                model_catalog: Vec::new(),
            });
        if let Some(en) = patch.enabled {
            entry.enabled = en;
        }
        if let Some(t) = patch.transport {
            entry.transport = t;
        }
        if let Some(b) = patch.binary {
            entry.binary = if b.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(b.trim()))
            };
        }
        if let Some(u) = patch.base_url {
            entry.base_url = if u.trim().is_empty() { None } else { Some(u) };
        }
        if let Some(k) = patch.api_key_env {
            entry.api_key_env = if k.trim().is_empty() { None } else { Some(k) };
        }
        if let Some(e) = patch.default_effort {
            entry.default_effort = Some(e);
        }
        cfg.clone()
    };

    let _ = updated_cfg.save(&state.config_path);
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
