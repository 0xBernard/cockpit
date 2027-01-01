//! One alternate reviewer may consume the ordinary structured-output retry.
//! Every call still enters the driver through its normal authority and guard checks.
use super::*;
use crate::workflow::ReviewFallback;

pub(super) const NO_TOOLS: &str = "\n\nThe complete review material is supplied in this turn. \
    Do not use tools, run commands, start shell sessions, or read external files. \
    Report incomplete evidence as a MAJOR finding. Return only the findings JSON object.";

impl PipelineRunner {
    pub(super) fn freeze_review_fallback(
        &self,
        def: &mut WorkflowDefinition,
    ) -> Result<(), WorkflowError> {
        let Some(next) = &mut def.review_fallback else {
            return Ok(());
        };
        crate::model_policy::validate_selection(
            &next.provider,
            next.model.as_deref().unwrap_or_default(),
        )
        .map_err(WorkflowError::InvalidDefinition)?;
        if def.steps.iter().any(|step| {
            matches!(step, WorkflowStepDef::Skill { id, provider: Some(p), .. }
                if id == "review" && *p == next.provider)
        }) {
            return Err(WorkflowError::InvalidDefinition(
                "The review fallback must use a different provider from the primary reviewer."
                    .into(),
            ));
        }
        let (backend, _, cfg) = self.resolve_provider(&next.provider)?;
        if !backend.capabilities().supports_readonly_sandbox {
            return Err(WorkflowError::ProviderUnavailable(format!(
                "The fallback reviewer '{}' cannot enforce a read-only sandbox.",
                next.provider
            )));
        }
        if next.model.is_none() {
            let model = next
                .tier
                .and_then(|tier| cfg.as_ref()?.tiers.resolve(tier.as_str()))
                .ok_or_else(|| {
                    WorkflowError::InvalidDefinition(format!(
                        "Configure a model for the requested review fallback tier on '{}'.",
                        next.provider
                    ))
                })?;
            next.model = Some(model.to_owned());
        }
        let model = next.model.as_deref().unwrap_or_default();
        crate::model_policy::validate_explicit_selection(&next.provider, model)
            .and_then(|_| backend.validate_model(model))
            .map_err(WorkflowError::InvalidDefinition)
    }
}

impl ReviewFallback {
    pub(super) fn frozen_pair(&self) -> Option<(String, String)> {
        let model = self.model.as_ref()?;
        crate::model_policy::validate_explicit_selection(&self.provider, model).ok()?;
        Some((self.provider.clone(), model.clone()))
    }
}

// An invalid response may still contain a substantive finding. Escalate
// rather than let another reviewer erase a blocker we couldn't validate.
pub(super) fn may_replace(text: &str) -> bool {
    !text
        .split(|c: char| !c.is_ascii_alphabetic())
        .any(|word| word.eq_ignore_ascii_case("critical") || word.eq_ignore_ascii_case("major"))
}

// Only definite provider refusals and pre-prompt failures. A broken stream,
// missing outcome, timeout or storage failure leaves the turn uncertain.
pub(super) fn terminal_failure(code: &str) -> bool {
    matches!(
        code,
        "adapter_error"
            | "acp_session_error"
            | "acp_no_session_id"
            | "antigravity_paused"
            | "auth"
            | "rate_limited"
            | "quota"
            | "model_not_found"
            | "context_length_exceeded"
            | "upstream"
            | "turn_failed"
            | "turn.failed"
    )
}
