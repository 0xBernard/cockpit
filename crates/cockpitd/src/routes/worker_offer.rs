use super::*;
use serde_json::Value;

pub(super) fn router() -> Router<Arc<DaemonState>> {
    Router::new().route("/api/worker-offer", get(read).put(update))
}

pub(super) fn trigger_only() -> Response {
    error_response(
        StatusCode::FORBIDDEN,
        "trigger_only",
        "This worker accepts new workflows only through triggers.",
    )
}

async fn read(State(state): State<Arc<DaemonState>>) -> Response {
    // The power check and a concurrent admission can both block.
    match tokio::task::spawn_blocking(move || state.workflows.worker_offer()).await {
        Ok(offer) => Json(offer).into_response(),
        Err(_) => error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "worker_unavailable",
            "Cannot inspect this worker.",
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    // Require an explicit null for closure. An omitted field is a client error.
    until: Value,
}

async fn update(State(state): State<Arc<DaemonState>>, Json(body): Json<Update>) -> Response {
    let invalid = || {
        error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_expiry",
            "Choose a Unix timestamp in the next 24 hours or null to close the offer.",
        )
    };
    let until = match body.until {
        Value::Null => None,
        value if value.is_u64() => value.as_u64(),
        _ => return invalid(),
    };
    let runner = state.workflows.clone();
    match tokio::task::spawn_blocking(move || runner.set_worker_offer(until)).await {
        Ok(Ok(())) => read(State(state)).await,
        Ok(Err("unmanaged")) => error_response(
            StatusCode::CONFLICT,
            "unmanaged",
            "This daemon does not accept temporary offers.",
        ),
        Ok(Err(_)) => invalid(),
        Err(_) => error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "worker_unavailable",
            "Cannot update this worker.",
        ),
    }
}
