//! Authenticated local-run API v1. The controller resolves workspace IDs and
//! pins the exact request. Clients never supply a checkout or binary path.
use super::*;
use axum::extract::rejection::JsonRejection;
use cockpit_core::plan_run::{Controller, Request, Submission};

pub(super) fn router() -> Router<Arc<DaemonState>> {
    Router::new()
        .route("/api/local-runs", get(list).post(start))
        .route("/api/local-runs/preview", post(preview))
        .route("/api/local-runs/{id}", get(detail))
        .route("/api/local-runs/{id}/{action}", post(change))
}

// Preview, submission and recovery can touch Git or wait for the journal.
// Do not run them on an Axum worker or expose the task's panic payload.
async fn call<T: Serialize + Send + 'static>(
    state: Arc<DaemonState>,
    f: impl FnOnce(&Arc<Controller>) -> Result<T, String> + Send + 'static,
) -> Response {
    let result = tokio::task::spawn_blocking(move || {
        if *state.shutdown_tx.borrow() {
            return Err("Daemon is shutting down".to_string());
        }
        f(&state.local_runs)
    })
    .await;

    match result {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(message)) => {
            let (status, code) = match message.as_str() {
                "Local run not found" => (StatusCode::NOT_FOUND, "not_found"),
                "Request key was already used for different work" => {
                    (StatusCode::CONFLICT, "request_key_conflict")
                }
                "Daemon is shutting down" => (StatusCode::SERVICE_UNAVAILABLE, "shutting_down"),
                "Local run journal unavailable" => {
                    (StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
                }
                _ => (StatusCode::UNPROCESSABLE_ENTITY, "local_run_rejected"),
            };
            error_response(status, code, message)
        }
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "local_run_failed",
            "The local run operation did not finish. Refresh Runs to check its status.",
        ),
    }
}

#[derive(Deserialize)]
struct ListQuery {
    since: Option<i64>,
}

async fn list(State(state): State<Arc<DaemonState>>, Query(query): Query<ListQuery>) -> Response {
    let Some(since) = query.since else {
        return call(state, |runs| runs.list()).await;
    };
    let db = state.db.clone();
    call(state, move |runs| {
        // Read the revision first. A concurrent write can cause one extra
        // refresh, but can never stamp an older list with a newer revision.
        let revision = db.local_runs_revision()?;
        let rows = if revision == since {
            None
        } else {
            Some(runs.list()?)
        };
        Ok(json!({ "revision": revision, "runs": rows }))
    })
    .await
}

async fn detail(State(state): State<Arc<DaemonState>>, Path(id): Path<String>) -> Response {
    call(state, move |runs| runs.get(&id)).await
}

async fn preview(
    State(state): State<Arc<DaemonState>>,
    body: Result<Json<Request>, JsonRejection>,
) -> Response {
    match body {
        Ok(Json(request)) => call(state, move |runs| runs.preview(request)).await,
        Err(e) => error_response(e.status(), "invalid_request", e.body_text()),
    }
}

async fn start(
    State(state): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Result<Json<Submission>, JsonRejection>,
) -> Response {
    if state.workflows.trigger_only() {
        return worker_offer::trigger_only();
    }
    let request = match body {
        Ok(Json(request)) => request,
        Err(e) => return error_response(e.status(), "invalid_request", e.body_text()),
    };
    if headers
        .get_all("idempotency-key")
        .iter()
        .any(|key| key.as_bytes() != request.key.as_bytes())
    {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request",
            "Idempotency-Key and key disagree.",
        );
    }
    call(state, move |runs| runs.start(request)).await
}

async fn change(
    State(state): State<Arc<DaemonState>>,
    Path((id, action)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    if !matches!(action.as_str(), "pause" | "resume" | "stop") {
        return error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            "Unknown local run action.",
        );
    }
    if !body.is_empty() {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request",
            "Local run controls accept no overrides. Preview changes as a new run.",
        );
    }
    call(state, move |runs| runs.action(&id, &action)).await
}
