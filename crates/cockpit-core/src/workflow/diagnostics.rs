//! A workflow error can originate in stderr or an untrusted provider response.
//! Only fixed descriptions and numeric process status belong in history and toasts.
use crate::{store::WorkflowRunRecord, TurnEvent, TurnStartError};

// The driver and its stack share this one-shot receipt only for the lifetime
// of the initial dispatch. Never infer it from saved text, stderr or a restart.
pub(crate) type FailureReceipt = std::sync::Arc<std::sync::OnceLock<(String, &'static str)>>;

pub(super) fn isolation_code(code: &str) -> Option<&'static str> {
    // An adapter can also witness a denial before it submitted a turn.
    // Never promote ordinary diagnostics or transient startup failures.
    match code {
        "guarded_unstarted_auth" => return Some("auth"),
        "guarded_unstarted_quota" => return Some("quota"),
        _ => {}
    }
    let value = code.strip_prefix("guarded_terminal_")?;
    [
        "upstream",
        "rate_limited",
        "quota",
        "auth",
        "model_not_found",
        "context_length_exceeded",
        "turn_failed",
        "tool_limit",
    ]
    .into_iter()
    .find(|v| *v == value)
}

pub(crate) const REVIEW_STOP: &str =
    "Review stopped by host policy. Check the originating work item.";

const ERRORS: &[(&str, &str)] = &[
    ("model_policy", "Choose a supported provider and explicit model before restarting."),
    ("turn_failed", "The guarded provider confirmed a failed turn."),
    ("codex_guarded_policy", "Codex requested an unsupported capability or did not confirm the restricted environment."),
    ("codex_guarded_protocol", "Codex returned an unexpected response. Check app-server compatibility."),
    ("tool_limit", "The model reached the file tool limit for this step."),
    ("spawn_failed", "Cockpit couldn't start the model process. Check the provider's executable and permissions."),
    ("pipe_error", "The model process opened without an output stream."),
    ("read_error", "Cockpit couldn't read the model process output."),
    ("wait_error", "Cockpit couldn't determine how the model process ended."),
    ("process_terminated", "The model process ended without an exit code."),
    ("process_timeout", "The model process timed out."),
    ("prompt_too_long_for_argv", "The prompt exceeded the system's command length limit."),
    ("stream_closed", "The provider connection closed before the turn finished."),
    ("stream_error", "Cockpit couldn't read the provider response."),
    ("request_failed", "The request to the provider failed."),
    ("adapter_error", "The provider adapter couldn't start the turn."),
    ("persistence_error", "Cockpit couldn't save the model's response."),
    ("auth", "Provider authentication failed. Check the account for this step."),
    ("rate_limited", "The provider reported a rate limit."),
    ("quota", "The provider reported a usage limit. Check the account for this step."),
    ("context_length_exceeded", "The request exceeded the model's context window."),
    ("model_not_found", "The selected model wasn't found."),
    ("upstream", "The provider returned a server error."),
    ("turn.failed", "The provider reported a failed turn."),
    ("error", "The provider reported an error before the turn finished."),
    ("session_busy", "The session already has an active turn."),
    ("session_missing", "Cockpit couldn't find the session for this step."),
    ("storage", "Cockpit couldn't save the new turn."),
    ("outcome_missing", "The turn ended without a result."),
    ("backend_unavailable", "The selected provider is unavailable or can't meet this step's requirements."),
];

const UNKNOWN: &str = "The model request failed. No specific cause is available.";
const EXIT: &str = "The model process exited with code ";
const SIGNAL: &str = "The model process ended on signal ";

const TIMEOUT: &str = "The model step timed out after ";

pub(super) fn timeout(seconds: u64) -> String {
    format!("{TIMEOUT}{seconds}s.")
}

pub(super) fn start_error(error: &TurnStartError) -> String {
    describe(match error {
        TurnStartError::SessionBusy(_) => "session_busy",
        TurnStartError::SessionNotFound(_) => "session_missing",
        TurnStartError::ModelPolicy(_) => "model_policy",
        TurnStartError::Storage(_) => "storage",
    })
}

pub(crate) fn describe(code: &str) -> String {
    let code = isolation_code(code).unwrap_or(code);
    if let Some((_, message)) = ERRORS.iter().find(|(key, _)| *key == code) {
        return (*message).to_owned();
    }
    // Keep only canonical process statuses in the live event code as well.
    if let Some(n) = code
        .strip_prefix("process_exit_")
        .filter(|s| s.len() <= 11)
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|n| *n != 0 && code == format!("process_exit_{n}"))
    {
        return format!("{EXIT}{n}.");
    }
    if let Some(n) = code
        .strip_prefix("process_signal_")
        .filter(|s| s.len() <= 3)
        .and_then(|s| s.parse::<u8>().ok())
        .filter(|n| (1..=127).contains(n) && code == format!("process_signal_{n}"))
    {
        return format!("{SIGNAL}{n}.");
    }
    UNKNOWN.into()
}

/// Replace both free-form fields before the event reaches a workflow listener.
pub(super) fn sanitize(event: &mut TurnEvent) -> Option<String> {
    let TurnEvent::TurnError { code, message, .. } = event else {
        return None;
    };
    *message = describe(code);
    if message == UNKNOWN {
        *code = "model_error".into();
    }
    Some(message.clone())
}

// A failed step can also carry raw command output or validation feedback.
// Do not copy any of that into the stack summary, or blame an older attempt.
pub(crate) fn interruption(run: &WorkflowRunRecord) -> Option<String> {
    let step = run.steps.last()?;
    if run.status != "interrupted"
        || step.step_idx != run.current_step_idx
        || step.step_kind != "skill"
        || step.status != "failed"
        || step.is_escalation
    {
        return None;
    }
    let text = step.check_output.as_deref()?;
    let known = text == UNKNOWN
        || text
            .strip_prefix(TIMEOUT)
            .and_then(|s| s.strip_suffix("s."))
            .and_then(|s| s.parse::<u64>().ok())
            .is_some_and(|s| timeout(s) == text)
        || ERRORS.iter().any(|(_, msg)| *msg == text)
        || [(EXIT, "process_exit_"), (SIGNAL, "process_signal_")]
            .iter()
            .any(|(prefix, key)| {
                text.strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix('.'))
                    .is_some_and(|n| n.len() <= 11 && describe(&format!("{key}{n}")) == text)
            });
    known.then(|| {
        format!(
            "{} stopped on attempt {}. {text} Inspect the workflow before trying again.",
            super::truncate_utf8_prefix(&step.step_title, 80),
            step.attempt
        )
    })
}
