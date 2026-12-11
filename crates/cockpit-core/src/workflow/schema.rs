use super::artifacts::validate_safe_rel_path;
use crate::{worktree::WorktreeSpec, SandboxPolicy};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

pub(crate) fn default_skill_timeout() -> u64 {
    600
}

pub(crate) fn default_check_timeout() -> u64 {
    300
}

pub(crate) fn default_script_timeout() -> u64 {
    300
}

pub(crate) fn default_max_auto_fix() -> u32 {
    1
}

fn default_items_field() -> String {
    "items".into()
}

fn default_trigger_kind() -> String {
    "script".into()
}

fn default_trigger_every_minutes() -> u64 {
    5
}

fn default_trigger_timeout() -> u64 {
    30
}

fn default_max_concurrent_runs() -> usize {
    1
}

fn default_window_hours() -> u64 {
    24
}

fn default_true() -> bool {
    true
}

fn default_workflow_scope() -> String {
    "global".into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputSchema {
    TriageItems,
    Findings,
    EditDrafts,
    PickOptions,
    JsonObject,
    Markdown,
}

impl OutputSchema {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::TriageItems => "triage_items",
            Self::Findings => "findings",
            Self::EditDrafts => "edit_drafts",
            Self::PickOptions => "pick_options",
            Self::JsonObject => "json_object",
            Self::Markdown => "markdown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputSpec {
    pub file: String,
    pub schema: OutputSchema,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountFilter {
    pub field: String,
    #[serde(default, rename = "in")]
    pub in_values: Option<Vec<String>>,
    #[serde(default)]
    pub equals: Option<Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateForm {
    #[default]
    Approve,
    PickOne,
    EditText,
    TriageList,
}

impl GateForm {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::PickOne => "pick_one",
            Self::EditText => "edit_text",
            Self::TriageList => "triage_list",
        }
    }

    pub fn from_str_lossy(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("pick_one") => Self::PickOne,
            Some("edit_text") => Self::EditText,
            Some("triage_list") => Self::TriageList,
            _ => Self::Approve,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateSkipCondition {
    pub source: String,
    pub field: String,
    pub equals: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    Heavy,
    Medium,
    Light,
}

impl ModelTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Heavy => "heavy",
            Self::Medium => "medium",
            Self::Light => "light",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerDef {
    #[serde(default = "default_trigger_kind")]
    pub kind: String,
    pub command: String,
    #[serde(default = "default_trigger_every_minutes")]
    pub every_minutes: u64,
    #[serde(default = "default_trigger_timeout")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub workspace_path: Option<String>,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// Optional allowlist of workflow IDs this trigger may dispatch via `event.workflow_id`.
    #[serde(default)]
    pub allowed_workflows: Vec<String>,
    #[serde(default = "default_max_concurrent_runs")]
    pub max_concurrent_runs: usize,
    #[serde(default)]
    pub max_runs_per_window: Option<usize>,
    #[serde(default = "default_window_hours")]
    pub window_hours: u64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// When true, every skill step in dispatched runs is locked to the run's provider
    /// and resolves its model through `[providers.<id>.tiers]`.
    #[serde(default)]
    pub lock_provider: bool,
    /// Optional fallback hook invoked when a trigger-claimed event fails to start
    /// (for example when the requested workflow is missing or disallowed).
    #[serde(default)]
    pub on_start_failure: Option<FailureHookDef>,
}

impl TriggerDef {
    pub fn validate(&self, trigger_id: &str, default_workflow: Option<&str>) -> Result<(), String> {
        if self.kind.trim() != "script" {
            return Err(format!(
                "Trigger '{trigger_id}' has unsupported kind '{}'; only 'script' is supported.",
                self.kind
            ));
        }
        if self.command.trim().is_empty() {
            return Err(format!("Trigger '{trigger_id}' command must not be empty."));
        }
        if self.every_minutes == 0 {
            return Err(format!(
                "Trigger '{trigger_id}' every_minutes must be at least 1."
            ));
        }
        if self.timeout_secs == 0 {
            return Err(format!(
                "Trigger '{trigger_id}' timeout_secs must be at least 1."
            ));
        }
        if self.provider.trim().is_empty() || self.model.trim().is_empty() {
            return Err(format!(
                "Trigger '{trigger_id}' requires non-empty provider and model."
            ));
        }
        let has_ws = self
            .workspace_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || self
                .workspace_path
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        if !has_ws {
            return Err(format!(
                "Trigger '{trigger_id}' requires either workspace_id or workspace_path."
            ));
        }
        if default_workflow.is_none() && self.allowed_workflows.is_empty() {
            return Err(format!(
                "Standalone trigger '{trigger_id}' requires either workflow_id or non-empty allowed_workflows."
            ));
        }
        if self.max_concurrent_runs == 0 {
            return Err(format!(
                "Trigger '{trigger_id}' max_concurrent_runs must be at least 1."
            ));
        }
        if self.window_hours == 0 {
            return Err(format!(
                "Trigger '{trigger_id}' window_hours must be at least 1."
            ));
        }
        if let Some(ref hook) = self.on_start_failure {
            if hook.command.trim().is_empty() {
                return Err(format!(
                    "Trigger '{trigger_id}' on_start_failure.command must not be empty."
                ));
            }
            if hook.timeout_secs == 0 {
                return Err(format!(
                    "Trigger '{trigger_id}' on_start_failure.timeout_secs must be at least 1."
                ));
            }
        }
        Ok(())
    }
}

/// Standalone trigger TOML file stored under `<workflows_dir>/triggers/*.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandaloneTriggerDef {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub workflow_id: Option<String>,
    pub trigger: TriggerDef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedTriggerDef {
    pub trigger_id: String,
    pub title: String,
    pub default_workflow_id: Option<String>,
    pub source: String,
    pub trigger: TriggerDef,
}

/// Optional generic hook command invoked when a workflow run aborts or stops abnormally.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureHookDef {
    pub command: String,
    #[serde(default = "default_script_timeout")]
    pub timeout_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDefinition {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub trigger: Option<TriggerDef>,
    #[serde(default)]
    pub worktree: Option<WorktreeSpec>,
    #[serde(default)]
    pub on_failure: Option<FailureHookDef>,
    pub steps: Vec<WorkflowStepDef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkflowStepDef {
    Skill {
        id: String,
        title: String,
        #[serde(default)]
        skill: Option<String>,
        #[serde(default)]
        prompt: String,
        sandbox: SandboxPolicy,
        #[serde(default)]
        fresh_context: bool,
        #[serde(default)]
        captures_plan: bool,
        #[serde(default)]
        include_diff: bool,
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        model: Option<String>,
        /// Optional model tier (`"heavy"`, `"medium"`, `"light"`) resolved via
        /// `[providers.<id>.tiers]` when `lock_provider` is set or when no explicit model is pinned.
        #[serde(default)]
        tier: Option<ModelTier>,
        /// Optional inline verification command shorthand (e.g. `"auto"` or `"cargo check"`).
        /// Expands into a `Check` step immediately following this skill step.
        #[serde(default)]
        verify: Option<String>,
        /// Opt-in outbound network access for `workspace_write` steps (default `false`).
        #[serde(default)]
        network: bool,
        /// Optional artifact inputs (`"trigger.json"` or `"<step_id>/<file>"`) injected into `context_delta`.
        #[serde(default)]
        inputs: Vec<String>,
        /// Optional structured stdout output contract validated and persisted to `$COCKPIT_OUT/<file>`.
        #[serde(default)]
        output: Option<OutputSpec>,
        /// Relative files under `$COCKPIT_OUT` that must exist and be non-empty after exit 0.
        #[serde(default)]
        required_artifacts: Vec<String>,
        #[serde(default = "default_skill_timeout")]
        timeout_secs: u64,
        #[serde(default)]
        side_effecting: bool,
    },
    Gate {
        id: String,
        title: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        form: GateForm,
        #[serde(default)]
        items_from: Option<String>,
        #[serde(default)]
        choices: Vec<String>,
        #[serde(default)]
        revise_to: Option<String>,
        #[serde(default)]
        skip_when: Option<GateSkipCondition>,
    },
    Check {
        id: String,
        title: String,
        command: String,
        #[serde(default = "default_check_timeout")]
        timeout_secs: u64,
        #[serde(default = "default_max_auto_fix")]
        max_auto_fix_attempts: u32,
        fix_step: String,
        #[serde(default)]
        skipped: bool,
    },
    Script {
        id: String,
        title: String,
        command: String,
        #[serde(default = "default_script_timeout")]
        timeout_secs: u64,
        #[serde(default)]
        side_effecting: bool,
        #[serde(default)]
        capture_stdout_as: Option<String>,
        #[serde(default)]
        output: Option<OutputSpec>,
        #[serde(default)]
        required_artifacts: Vec<String>,
        #[serde(default)]
        revise_to: Option<String>,
    },
    Count {
        id: String,
        title: String,
        source_step: String,
        file: String,
        #[serde(default = "default_items_field")]
        items_field: String,
        #[serde(default)]
        filter: Option<CountFilter>,
        #[serde(default)]
        max_count: usize,
        #[serde(default = "default_max_auto_fix")]
        max_auto_fix_attempts: u32,
        fix_step: String,
    },
}

impl WorkflowStepDef {
    pub fn id(&self) -> &str {
        match self {
            Self::Skill { id, .. }
            | Self::Gate { id, .. }
            | Self::Check { id, .. }
            | Self::Script { id, .. }
            | Self::Count { id, .. } => id,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Skill { title, .. }
            | Self::Gate { title, .. }
            | Self::Check { title, .. }
            | Self::Script { title, .. }
            | Self::Count { title, .. } => title,
        }
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Skill { .. } => "skill",
            Self::Gate { .. } => "gate",
            Self::Check { .. } => "check",
            Self::Script { .. } => "script",
            Self::Count { .. } => "count",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkflowSummary {
    pub id: String,
    pub title: String,
    pub description: String,
    pub source: String,
    #[serde(default = "default_workflow_scope")]
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    pub step_count: usize,
    pub gate_count: usize,
    pub has_auto_check: bool,
    pub steps: Vec<WorkflowStepSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkflowStepSummary {
    pub id: String,
    pub title: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_command: Option<String>,
}

impl WorkflowDefinition {
    pub fn parse_toml(raw: &str) -> Result<Self, String> {
        let parsed =
            toml::from_str::<Self>(raw).map_err(|e| format!("Invalid workflow TOML: {e}"))?;
        Ok(parsed.expand_inline_verifications())
    }

    /// Expands any inline `verify = "..."` field on a `Skill` step into an immediately
    /// following `Check` step so per-step overrides, skip toggles, and retries stay uniform.
    pub fn expand_inline_verifications(mut self) -> Self {
        let mut expanded = Vec::with_capacity(self.steps.len());
        for step in self.steps.drain(..) {
            match step {
                WorkflowStepDef::Skill {
                    id,
                    title,
                    skill,
                    prompt,
                    sandbox,
                    fresh_context,
                    captures_plan,
                    include_diff,
                    provider,
                    model,
                    tier,
                    verify,
                    network,
                    inputs,
                    output,
                    required_artifacts,
                    timeout_secs,
                    side_effecting,
                } => {
                    let inline_cmd = verify
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    expanded.push(WorkflowStepDef::Skill {
                        id: id.clone(),
                        title: title.clone(),
                        skill,
                        prompt,
                        sandbox,
                        fresh_context,
                        captures_plan,
                        include_diff,
                        provider,
                        model,
                        tier,
                        verify: None,
                        network,
                        inputs,
                        output,
                        required_artifacts,
                        timeout_secs,
                        side_effecting,
                    });
                    if let Some(cmd) = inline_cmd {
                        expanded.push(WorkflowStepDef::Check {
                            id: format!("{id}_verify"),
                            title: format!("Verify {title}"),
                            command: cmd,
                            timeout_secs: default_check_timeout(),
                            max_auto_fix_attempts: default_max_auto_fix(),
                            fix_step: id,
                            skipped: false,
                        });
                    }
                }
                other => expanded.push(other),
            }
        }
        self.steps = expanded;
        self
    }

    pub fn to_summary(&self, source: impl Into<String>) -> WorkflowSummary {
        self.to_scoped_summary(source, "global", None)
    }

    pub fn to_workspace_summary(
        &self,
        source: impl Into<String>,
        workspace_id: impl Into<String>,
    ) -> WorkflowSummary {
        self.to_scoped_summary(source, "workspace", Some(workspace_id.into()))
    }

    fn to_scoped_summary(
        &self,
        source: impl Into<String>,
        scope: &str,
        workspace_id: Option<String>,
    ) -> WorkflowSummary {
        let gate_count = self
            .steps
            .iter()
            .filter(|s| matches!(s, WorkflowStepDef::Gate { .. }))
            .count();
        let has_auto_check = self.steps.iter().any(
            |s| matches!(s, WorkflowStepDef::Check { command, .. } if command.trim() == "auto"),
        );
        WorkflowSummary {
            id: self.id.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            source: source.into(),
            scope: scope.into(),
            workspace_id,
            step_count: self.steps.len(),
            gate_count,
            has_auto_check,
            steps: self
                .steps
                .iter()
                .map(|s| WorkflowStepSummary {
                    id: s.id().to_string(),
                    title: s.title().to_string(),
                    kind: s.kind_str().to_string(),
                    default_command: match s {
                        WorkflowStepDef::Check { command, .. }
                        | WorkflowStepDef::Script { command, .. } => Some(command.clone()),
                        _ => None,
                    },
                })
                .collect(),
        }
    }

    /// Validates structural step references, artifact paths, and provider-switch context isolation rules.
    pub fn validate(&self, base_provider: Option<&str>) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("Workflow id must not be empty".into());
        }
        if self.steps.is_empty() {
            return Err(format!("Workflow '{}' has zero steps", self.id));
        }
        if let Some(ref trig) = self.trigger {
            trig.validate(&self.id, Some(&self.id))?;
        }
        if let Some(ref hook) = self.on_failure {
            if hook.command.trim().is_empty() {
                return Err(format!(
                    "Workflow '{}' on_failure.command must not be empty",
                    self.id
                ));
            }
            if hook.timeout_secs == 0 {
                return Err(format!(
                    "Workflow '{}' on_failure.timeout_secs must be at least 1",
                    self.id
                ));
            }
        }

        let mut seen_ids = HashSet::new();
        let mut step_positions: HashMap<&str, (usize, &WorkflowStepDef)> = HashMap::new();

        for (idx, step) in self.steps.iter().enumerate() {
            let sid = step.id().trim();
            if sid.is_empty() {
                return Err(format!("Step at index {idx} has an empty id"));
            }
            if !seen_ids.insert(sid) {
                return Err(format!(
                    "Duplicate step id '{sid}' in workflow '{}'",
                    self.id
                ));
            }
            step_positions.insert(sid, (idx, step));
        }

        // Step 1 starts a fresh workflow skill sequence and may override `base_provider`
        // without `fresh_context = true`; subsequent steps switching away from the prior
        // skill step's provider must explicitly opt into `fresh_context = true`.
        let mut prev_skill_provider: Option<String> = None;

        for (idx, step) in self.steps.iter().enumerate() {
            match step {
                WorkflowStepDef::Skill {
                    id,
                    provider,
                    fresh_context,
                    inputs,
                    output,
                    required_artifacts,
                    timeout_secs,
                    ..
                } => {
                    if *timeout_secs == 0 {
                        return Err(format!("Step '{id}' timeout_secs must be at least 1"));
                    }
                    if let Some(spec) = output {
                        validate_safe_rel_path(&spec.file)
                            .map_err(|e| format!("Step '{id}' output.file: {e}"))?;
                    }
                    for req_art in required_artifacts {
                        validate_safe_rel_path(req_art)
                            .map_err(|e| format!("Step '{id}' required_artifacts: {e}"))?;
                    }
                    for inp in inputs {
                        validate_input_ref_order(id, idx, inp, &step_positions)?;
                    }

                    let effective_provider = provider
                        .as_deref()
                        .or(base_provider)
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(String::from);

                    if let (Some(prev), Some(curr)) = (&prev_skill_provider, &effective_provider) {
                        if prev != curr && !fresh_context {
                            return Err(format!(
                                "Step '{id}' switches provider from '{prev}' to '{curr}' without `fresh_context = true`"
                            ));
                        }
                    }
                    if effective_provider.is_some() {
                        prev_skill_provider = effective_provider;
                    }
                }
                WorkflowStepDef::Gate {
                    id,
                    form,
                    items_from,
                    choices,
                    revise_to,
                    skip_when,
                    ..
                } => {
                    if let Some(rev) = revise_to
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let Some(&(target_idx, target_step)) = step_positions.get(rev) else {
                            return Err(format!(
                                "Gate '{id}' references unknown revise_to step '{rev}'"
                            ));
                        };
                        if target_idx >= idx {
                            return Err(format!(
                                "Gate '{id}' revise_to '{rev}' must point to an earlier step"
                            ));
                        }
                        if !matches!(
                            target_step,
                            WorkflowStepDef::Skill { .. } | WorkflowStepDef::Script { .. }
                        ) {
                            return Err(format!(
                                "Gate '{id}' revise_to '{rev}' must target a skill or script step"
                            ));
                        }
                    }
                    if let Some(src) = items_from
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        validate_input_ref_order(id, idx, src, &step_positions)?;
                    } else if matches!(
                        form,
                        GateForm::PickOne | GateForm::EditText | GateForm::TriageList
                    ) {
                        return Err(format!(
                            "Gate '{id}' with form '{}' requires `items_from`",
                            form.as_str()
                        ));
                    }
                    if *form == GateForm::TriageList && choices.is_empty() {
                        return Err(format!(
                            "Gate '{id}' with form 'triage_list' requires non-empty `choices`"
                        ));
                    }
                    if let Some(cond) = skip_when {
                        validate_input_ref_order(id, idx, &cond.source, &step_positions)?;
                        if cond.field.trim().is_empty() {
                            return Err(format!("Gate '{id}' skip_when.field must not be empty"));
                        }
                    }
                }
                WorkflowStepDef::Check {
                    id,
                    fix_step,
                    timeout_secs,
                    ..
                } => {
                    if *timeout_secs == 0 {
                        return Err(format!("Check '{id}' timeout_secs must be at least 1"));
                    }
                    validate_workspace_write_fix_step("Check", id, idx, fix_step, &step_positions)?;
                }
                WorkflowStepDef::Script {
                    id,
                    command,
                    timeout_secs,
                    capture_stdout_as,
                    output,
                    required_artifacts,
                    revise_to,
                    ..
                } => {
                    if command.trim().is_empty() {
                        return Err(format!("Script '{id}' command must not be empty"));
                    }
                    if *timeout_secs == 0 {
                        return Err(format!("Script '{id}' timeout_secs must be at least 1"));
                    }
                    if let Some(cap) = capture_stdout_as
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        validate_safe_rel_path(cap)
                            .map_err(|e| format!("Script '{id}' capture_stdout_as: {e}"))?;
                    }
                    if let Some(spec) = output {
                        validate_safe_rel_path(&spec.file)
                            .map_err(|e| format!("Script '{id}' output.file: {e}"))?;
                    }
                    for req_art in required_artifacts {
                        validate_safe_rel_path(req_art)
                            .map_err(|e| format!("Script '{id}' required_artifacts: {e}"))?;
                    }
                    if let Some(rev) = revise_to
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let Some(&(target_idx, target_step)) = step_positions.get(rev) else {
                            return Err(format!(
                                "Script '{id}' references unknown revise_to step '{rev}'"
                            ));
                        };
                        if target_idx >= idx {
                            return Err(format!(
                                "Script '{id}' revise_to '{rev}' must point to an earlier step"
                            ));
                        }
                        if !matches!(
                            target_step,
                            WorkflowStepDef::Skill { .. } | WorkflowStepDef::Script { .. }
                        ) {
                            return Err(format!(
                                "Script '{id}' revise_to '{rev}' must target a skill or script step"
                            ));
                        }
                    }
                }
                WorkflowStepDef::Count {
                    id,
                    source_step,
                    file,
                    items_field,
                    fix_step,
                    ..
                } => {
                    let Some(&(src_idx, src_step)) = step_positions.get(source_step.as_str())
                    else {
                        return Err(format!(
                            "Count '{id}' references unknown source_step '{source_step}'"
                        ));
                    };
                    if src_idx >= idx {
                        return Err(format!(
                            "Count '{id}' source_step '{source_step}' must point to an earlier step"
                        ));
                    }
                    if !matches!(
                        src_step,
                        WorkflowStepDef::Skill { .. } | WorkflowStepDef::Script { .. }
                    ) {
                        return Err(format!(
                            "Count '{id}' source_step '{source_step}' must target a skill or script step"
                        ));
                    }
                    validate_safe_rel_path(file).map_err(|e| format!("Count '{id}' file: {e}"))?;
                    if items_field.trim().is_empty() {
                        return Err(format!("Count '{id}' items_field must not be empty"));
                    }
                    validate_workspace_write_fix_step("Count", id, idx, fix_step, &step_positions)?;
                }
            }
        }

        Ok(())
    }
}

fn validate_workspace_write_fix_step(
    kind_label: &str,
    id: &str,
    idx: usize,
    fix_step: &str,
    step_positions: &HashMap<&str, (usize, &WorkflowStepDef)>,
) -> Result<(), String> {
    let Some(&(target_idx, target_step)) = step_positions.get(fix_step) else {
        return Err(format!(
            "{kind_label} '{id}' references unknown fix_step '{fix_step}'"
        ));
    };
    if target_idx >= idx {
        return Err(format!(
            "{kind_label} '{id}' fix_step '{fix_step}' must point to an earlier step"
        ));
    }
    match target_step {
        WorkflowStepDef::Skill {
            sandbox: SandboxPolicy::WorkspaceWrite,
            ..
        } => Ok(()),
        _ => Err(format!(
            "{kind_label} '{id}' fix_step '{fix_step}' must target a workspace_write skill step"
        )),
    }
}

fn validate_input_ref_order(
    step_id: &str,
    idx: usize,
    input_ref: &str,
    step_positions: &HashMap<&str, (usize, &WorkflowStepDef)>,
) -> Result<(), String> {
    let trimmed = input_ref.trim().replace('\\', "/");
    if trimmed == "trigger.json" || trimmed == "run.json" {
        return Ok(());
    }
    let Some((src_step, rel_file)) = trimmed.split_once('/') else {
        return Err(format!(
            "Step '{step_id}' input '{input_ref}' must be 'trigger.json', 'run.json', or '<step_id>/<file>'"
        ));
    };
    validate_safe_rel_path(rel_file)
        .map_err(|e| format!("Step '{step_id}' input '{input_ref}': {e}"))?;
    let Some(&(src_idx, _)) = step_positions.get(src_step) else {
        return Err(format!(
            "Step '{step_id}' input '{input_ref}' references unknown step '{src_step}'"
        ));
    };
    if src_idx >= idx {
        return Err(format!(
            "Step '{step_id}' input '{input_ref}' must reference an earlier step"
        ));
    }
    Ok(())
}

/// Loads user workflow definitions from `~/.config/cockpit/workflows/*.toml`.
pub fn load_workflows(workflows_dir: Option<&Path>) -> Vec<(WorkflowDefinition, String)> {
    let mut map: BTreeMap<String, (WorkflowDefinition, String)> = BTreeMap::new();

    if let Some(dir) = workflows_dir {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("toml"))
                .collect();
            paths.sort();
            for path in paths {
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if let Ok(def) = WorkflowDefinition::parse_toml(&raw) {
                        if def.validate(None).is_ok() {
                            map.insert(def.id.clone(), (def, path.display().to_string()));
                        }
                    }
                }
            }
        }
    }

    map.into_values().collect()
}

/// Loads all configured triggers: inline `[trigger]` blocks on valid workflows AND
/// standalone routed trigger TOMLs under `<workflows_dir>/triggers/*.toml`.
pub fn load_triggers(workflows_dir: Option<&Path>) -> Vec<ResolvedTriggerDef> {
    let mut map: BTreeMap<String, ResolvedTriggerDef> = BTreeMap::new();

    for (def, source) in load_workflows(workflows_dir) {
        if let Some(trig) = def.trigger {
            if trig.validate(&def.id, Some(&def.id)).is_ok() {
                map.insert(
                    def.id.clone(),
                    ResolvedTriggerDef {
                        trigger_id: def.id.clone(),
                        title: def.title,
                        default_workflow_id: Some(def.id),
                        source,
                        trigger: trig,
                    },
                );
            }
        }
    }

    if let Some(dir) = workflows_dir {
        let triggers_dir = dir.join("triggers");
        if let Ok(entries) = std::fs::read_dir(&triggers_dir) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("toml"))
                .collect();
            paths.sort();
            for path in paths {
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if let Ok(def) = toml::from_str::<StandaloneTriggerDef>(&raw) {
                        let id = def.id.trim().to_string();
                        if !id.is_empty()
                            && def
                                .trigger
                                .validate(&id, def.workflow_id.as_deref())
                                .is_ok()
                        {
                            map.insert(
                                id.clone(),
                                ResolvedTriggerDef {
                                    trigger_id: id.clone(),
                                    title: def.title.unwrap_or(id),
                                    default_workflow_id: def.workflow_id,
                                    source: path.display().to_string(),
                                    trigger: def.trigger,
                                },
                            );
                        }
                    }
                }
            }
        }
    }

    map.into_values().collect()
}

pub fn default_workflows_dir(home: impl AsRef<Path>) -> PathBuf {
    home.as_ref().join(".config/cockpit/workflows")
}

/// Conventional read-only directory for workspace-local workflow definitions.
pub fn workspace_workflows_dir(workspace_root: impl AsRef<Path>) -> PathBuf {
    workspace_root.as_ref().join(".cockpit").join("workflows")
}

/// Loads valid workflow definitions from `<workspace_root>/.cockpit/workflows/*.toml`.
/// Workspace-local workflows never auto-register background triggers (`load_triggers`
/// intentionally scans only the user's global workflows directory).
pub fn load_workspace_workflows(workspace_root: &Path) -> Vec<(WorkflowDefinition, String)> {
    load_workflows(Some(&workspace_workflows_dir(workspace_root)))
}
