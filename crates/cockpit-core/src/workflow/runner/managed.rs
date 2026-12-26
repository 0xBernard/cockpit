//! Short polling is opt-in for durable, externally owned work. The payload
//! carries the same fixed cutoff across launch, model turns, gates and recovery.
use super::*;
use crate::store::{format_unix_rfc3339, now_unix_secs, parse_rfc3339_unix_secs};

// Fail closed on a present but malformed field. The round trip also rejects
// invalid calendar dates, leap seconds and timezone or fractional suffixes.
pub(in crate::workflow) fn deadline(payload: Option<&str>) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_str(payload?).ok()?;
    let value = v.get("cockpit_deadline_v1")?;
    Some(
        value
            .as_str()
            .filter(|s| s.len() == 20 && s.is_ascii())
            .and_then(|s| parse_rfc3339_unix_secs(s).filter(|n| format_unix_rfc3339(*n) == s))
            .unwrap_or(0),
    )
}

/// Missing scope on a managed claim means no writes. Only an explicit
/// singleton "." can authorize the whole workspace.
pub(super) fn write_scope(run: &WorkflowRunRecord, orch: &RunOrchContext) -> Option<String> {
    let payload = run.trigger_payload_json.as_deref();
    if deadline(payload).is_some() {
        let paths = payload
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|p| p.get("cockpit_allowed_paths").cloned())
            .unwrap_or_else(|| serde_json::json!([]));
        return Some(paths.to_string());
    }
    if run
        .idempotency_key
        .as_deref()
        .is_some_and(|key| key.starts_with("local-stack:"))
    {
        return Some(
            serde_json::json!(orch.stack_paths.as_deref().unwrap_or_default()).to_string(),
        );
    }
    None
}

impl PipelineRunner {
    pub(super) fn require_managed_policy(
        &self,
        def: &WorkflowDefinition,
        req: &StartWorkflowRequest,
    ) -> Result<(), WorkflowError> {
        let Some(end) = deadline(req.trigger_payload_json.as_deref()) else {
            return Ok(());
        };
        if req.codex_fast_until.is_some() || req.codex_standard_speed {
            return Err(WorkflowError::InvalidDefinition(
                "Managed work cannot override Codex speed.".into(),
            ));
        }
        let cfg = self.config.read().unwrap();
        if end <= now_unix_secs()
            || req
                .trigger_dedupe_key
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            || req.expected_scope.as_deref() != Some("global")
            || !req.session_id.is_empty()
            || req.worktree.is_some()
            || !req.skip_checks.is_empty()
            || !req.check_commands.is_empty()
            || def.on_failure.is_none()
            || cfg
                .trigger_resume_checks
                .get(&def.id)
                .is_none_or(|s| s.trim().is_empty())
            || !def.worktree.as_ref().is_some_and(|w| {
                w.enabled
                    && !w.fetch_before_create
                    && !w.detached
                    && !w.force_cleanup_dirty
                    && !w.delete_branch_on_cleanup
                    && w.cleanup == Some(crate::config::WorktreeCleanupPolicy::Keep)
            })
        {
            return Err(WorkflowError::InvalidDefinition(
                "Managed work requires an open window, global definition, isolated local branch, ownership check and failure hook.".into()));
        }
        Ok(())
    }

    /// Active drivers enforce their own cutoff and stop subprocesses first.
    /// Only close parked gates here. Uncertain writers remain fenced until
    /// reconciled. Explicit decision gates remain actionable until cutoff.
    pub fn close_managed_gates(&self) -> Result<(), String> {
        for (id, payload, exhausted) in self.db.parked_claims().map_err(|e| e.to_string())? {
            let Some(end) = deadline(Some(&payload)) else {
                continue;
            };
            let reason = if end <= now_unix_secs() {
                "window_ended"
            } else if exhausted
                && serde_json::from_str::<serde_json::Value>(&payload)
                    .ok()
                    .is_some_and(|p| p["cockpit_stop_on_escalation"] == true)
            {
                "repair_limit"
            } else {
                continue;
            };
            self.abort_run(&id, Some(reason))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
