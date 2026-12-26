//! A catalog pin covers the parsed workflow, before provider / worktree resolution.
//! Only an unconditional editable gate immediately following a contained planner
//! can prove that the first repository-writing step needs a human decision.
use super::{
    artifacts::DEFAULT_INPUT_MAX_BYTES, gates::decision_json, GateAnswer, GateForm, OutputSchema,
    StartWorkflowRequest, WorkflowDefinition, WorkflowStepDef,
};
use crate::{
    store::{sha256_hex, WorkflowRunRecord},
    SandboxPolicy,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

pub(super) const PLAN_GATE: &str = "approve_plan";
pub(super) const DECISION: &str = "approve_plan/decision.json";
const PLAN_DRAFT_ID: &str = "plan";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlanApproval {
    pub definition_sha256: String,
    pub before_first_write: bool,
    pub enforces_definition_pin: bool,
}

impl WorkflowDefinition {
    pub(super) fn has_plan_gate(&self) -> bool {
        // Scripts and checks are arbitrary commands even when side_effecting is false.
        // No pre-gate hooks, optional gates, reusable sessions or external skills.
        let [WorkflowStepDef::Skill {
            id,
            sandbox: SandboxPolicy::ReadOnly,
            fresh_context: true,
            skill: None,
            provider: Some(provider),
            model: Some(model),
            side_effecting: false,
            network: false,
            include_diff: false,
            captures_plan: false,
            verify: None,
            required_artifacts,
            output: Some(output),
            ..
        }, WorkflowStepDef::Gate {
            id: gate,
            form: GateForm::EditText,
            items_from: Some(source),
            skip_when: None,
            ..
        }, rest @ ..] = self.steps.as_slice()
        else {
            return false;
        };
        self.trigger.is_none()
            && self.on_failure.is_none()
            && !rest.is_empty()
            && id == "draft_plan"
            && gate == PLAN_GATE
            && !provider.is_empty()
            && provider == provider.trim()
            && model == model.trim()
            && !model.is_empty()
            && model != "default"
            && required_artifacts.is_empty()
            && output.schema == OutputSchema::EditDrafts
            && source == &format!("{id}/{}", output.file)
            && rest.iter().all(|step| match step {
                WorkflowStepDef::Skill {
                    id,
                    inputs,
                    sandbox,
                    captures_plan,
                    ..
                } => {
                    !captures_plan
                        && !inputs
                            .iter()
                            .any(|p| p.trim().replace('\\', "/").starts_with("draft_plan/"))
                        && ((*sandbox == SandboxPolicy::ReadOnly && id != "review")
                            || inputs.iter().any(|p| p == DECISION))
                }
                _ => true,
            })
    }

    pub(super) fn plan_approval(&self) -> Option<PlanApproval> {
        if !self.has_plan_gate() {
            return None;
        }
        Some(PlanApproval {
            definition_sha256: sha256_hex(&serde_json::to_vec(self).ok()?),
            before_first_write: true,
            enforces_definition_pin: true,
        })
    }
}

pub(super) fn plan_draft_instruction() -> String {
    format!(r#"Include the full editable plan in the text of a draft with id "{PLAN_DRAFT_ID}"."#)
}

// The editor can only return IDs present in the proposed drafts. Catch a missing
// plan while the planner can still retry its output.
pub(super) fn validate_plan_draft(raw: &str) -> Result<(), String> {
    let output: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    if output["drafts"]
        .as_array()
        .is_some_and(|drafts| drafts.iter().any(|draft| draft["id"] == PLAN_DRAFT_ID))
    {
        Ok(())
    } else {
        Err(plan_draft_instruction())
    }
}

pub(super) fn validate_approval(answer: &GateAnswer) -> Result<String, String> {
    let drafts = answer.drafts.as_deref().unwrap_or_default();
    if !answer.action.trim().eq_ignore_ascii_case("approve")
        || answer.choice.is_some()
        || answer.items.is_some()
        || !drafts.iter().any(|d| d.id == PLAN_DRAFT_ID)
        || drafts.iter().any(|d| d.text.trim().is_empty())
    {
        return Err("Include the full, nonempty edited plan in the approval.".into());
    }
    let json = decision_json(PLAN_GATE, GateForm::EditText, answer, false)?;
    if json.len() > DEFAULT_INPUT_MAX_BYTES {
        return Err("Shorten the approval to fit the 64 KiB step input limit.".into());
    }
    Ok(json)
}

// The winning checked answer is authoritative, including after interruption.
// Never advance on an escalation, a stale artifact from a revision or a missing decision.
pub(super) fn approved_decision(run: &WorkflowRunRecord) -> Result<String, String> {
    let answer = run
        .steps
        .iter()
        .rev()
        .find(|s| s.step_idx == 1)
        .filter(|s| {
            !s.is_escalation
                && s.step_id == PLAN_GATE
                && s.gate_form.as_deref() == Some("edit_text")
                && s.status == "completed"
                && s.decision.as_deref() == Some("approved")
        })
        .and_then(|s| s.gate_answer_json.as_deref())
        .and_then(|raw| serde_json::from_str::<GateAnswer>(raw).ok())
        .ok_or("No approved plan for this run.")?;
    validate_approval(&answer)
}

// The run record hashes the resolved snapshot. Keep the original catalog pin
// and role assignments separately so retries can check the caller's intent.
pub(super) fn run_meta(run: &WorkflowRunRecord) -> Option<serde_json::Value> {
    run.run_dir
        .as_ref()
        .and_then(|dir| std::fs::read(Path::new(dir).join("run.json")).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

pub(super) fn matches_roles(
    meta: Option<&serde_json::Value>,
    roles: &BTreeMap<String, String>,
) -> bool {
    match meta.and_then(|m| m.get("provider_roles")) {
        None => roles.is_empty(), // Runs created before provider roles.
        Some(saved) => *saved == serde_json::json!(roles),
    }
}

pub(super) fn matches_pin(run: &WorkflowRunRecord, req: &StartWorkflowRequest) -> bool {
    let meta = run_meta(run);
    let saved_deadline = meta
        .as_ref()
        .and_then(|m| m["orchestration"].get("codex_fast_until"));
    let requested = req.codex_fast_until.map(|until| serde_json::json!(until));
    let saved_standard = meta
        .as_ref()
        .is_some_and(|m| m["orchestration"]["codex_standard_speed"] == true);
    if !matches_roles(meta.as_ref(), &req.provider_roles)
        || saved_deadline != requested.as_ref()
        || saved_standard != req.codex_standard_speed
    {
        return false;
    }
    match req.expected_definition_sha256.as_deref() {
        Some(pin) => meta.is_some_and(|m| {
            m["expected_definition_sha256"] == pin
                && m["provider_id"] == req.provider_id
                && m["model_id"] == req.model_id
                && run.reasoning_effort.as_deref()
                    == req
                        .reasoning_effort
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
        }),
        None => meta.is_none_or(|m| m["expected_definition_sha256"].is_null()),
    }
}
