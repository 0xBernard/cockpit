use super::artifacts::{validate_safe_rel_path, write_file_atomic};
use crate::{worktree::WorktreeSpec, SandboxPolicy};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write as _,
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
#[serde(deny_unknown_fields)]
pub struct OutputSpec {
    pub file: String,
    pub schema: OutputSchema,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
pub struct FailureHookDef {
    pub command: String,
    #[serde(default = "default_script_timeout")]
    pub timeout_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkflowStepDef {
    Skill {
        id: String,
        title: String,
        #[serde(default)]
        skill: Option<String>,
        #[serde(default)]
        prompt: String,
        /// Extra instructions accompany the resolved skill or its fallback prompt.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        instructions: String,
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
        #[serde(default)]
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
        #[serde(default)]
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
    /// Present only when the runner can enforce this definition's approval boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_approval: Option<super::PlanApproval>,
    pub has_auto_check: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_input_step: Option<String>,
    pub steps: Vec<WorkflowStepSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkflowStepSummary {
    pub id: String,
    pub title: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxPolicy>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
}

impl From<&WorkflowStepDef> for WorkflowStepSummary {
    fn from(step: &WorkflowStepDef) -> Self {
        let mut summary = Self {
            id: step.id().to_owned(),
            title: step.title().to_owned(),
            kind: step.kind_str().to_owned(),
            default_command: None,
            skill: None,
            sandbox: None,
            network: false,
            skipped: false,
        };
        match step {
            WorkflowStepDef::Skill {
                skill,
                sandbox,
                network,
                ..
            } => {
                summary.skill = skill.clone();
                summary.sandbox = Some(*sandbox);
                summary.network = *network && *sandbox == SandboxPolicy::WorkspaceWrite;
            }
            WorkflowStepDef::Check {
                command, skipped, ..
            } => {
                summary.default_command = Some(command.clone());
                summary.skipped = *skipped;
            }
            WorkflowStepDef::Script { command, .. } => {
                summary.default_command = Some(command.clone());
            }
            WorkflowStepDef::Gate { .. } | WorkflowStepDef::Count { .. } => {}
        }
        summary
    }
}

/// Structured validation diagnostic surfaced to workflow editors and API callers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowValidationIssue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// `"error"` blocks saving/running; `"warning"` is advisory.
    pub severity: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
}

impl WorkflowValidationIssue {
    fn error(
        step_id: Option<&str>,
        field: Option<&str>,
        message: impl Into<String>,
        fix_hint: Option<&str>,
    ) -> Self {
        Self {
            step_id: step_id.map(String::from),
            field: field.map(String::from),
            severity: "error".into(),
            message: message.into(),
            fix_hint: fix_hint.map(String::from),
        }
    }

    fn warning(
        step_id: Option<&str>,
        field: Option<&str>,
        message: impl Into<String>,
        fix_hint: Option<&str>,
    ) -> Self {
        Self {
            step_id: step_id.map(String::from),
            field: field.map(String::from),
            severity: "warning".into(),
            message: message.into(),
            fix_hint: fix_hint.map(String::from),
        }
    }
}

/// Validates a workflow or trigger identifier for safe filename and routing usage.
pub fn validate_workflow_id(raw: &str) -> Result<String, String> {
    let id = raw.trim();
    if id.is_empty() {
        return Err("Identifier must not be empty.".into());
    }
    if id.len() > 80 {
        return Err("Identifier must be 80 characters or fewer.".into());
    }
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return Err("Identifier must not be empty.".into());
    };
    if !first.is_ascii_alphanumeric() {
        return Err(format!(
            "Identifier '{id}' must start with an ASCII letter or digit."
        ));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!(
            "Identifier '{id}' may contain only ASCII letters, digits, hyphens, and underscores."
        ));
    }
    Ok(id.to_string())
}

impl WorkflowDefinition {
    pub fn parse_toml(raw: &str) -> Result<Self, String> {
        let parsed = Self::parse_toml_unexpanded(raw)?;
        Ok(parsed.expand_inline_verifications())
    }

    /// Parses workflow TOML without expanding inline `verify` shorthands so editors can
    /// inspect and preserve authored step definitions cleanly.
    pub fn parse_toml_unexpanded(raw: &str) -> Result<Self, String> {
        toml::from_str::<Self>(raw).map_err(|e| format!("Invalid workflow TOML: {e}"))
    }

    /// Runs full structural validation plus editor-friendly warnings without stopping at the first fault.
    pub fn validate_all(&self, base_provider: Option<&str>) -> Vec<WorkflowValidationIssue> {
        let mut issues = Vec::new();

        if let Err(err) = validate_workflow_id(&self.id) {
            issues.push(WorkflowValidationIssue::error(None, Some("id"), err, None));
        }
        if self.title.trim().is_empty() {
            issues.push(WorkflowValidationIssue::warning(
                None,
                Some("title"),
                "Workflow title is empty.",
                None,
            ));
        }
        if self.steps.is_empty() {
            issues.push(WorkflowValidationIssue::error(
                None,
                Some("steps"),
                format!("Workflow '{}' must contain at least one step.", self.id),
                None,
            ));
        }
        if let Some(ref trig) = self.trigger {
            if let Err(err) = trig.validate(&self.id, Some(&self.id)) {
                issues.push(WorkflowValidationIssue::error(
                    None,
                    Some("trigger"),
                    err,
                    None,
                ));
            }
        }
        if let Some(ref hook) = self.on_failure {
            if hook.command.trim().is_empty() {
                issues.push(WorkflowValidationIssue::error(
                    None,
                    Some("on_failure.command"),
                    "Failure hook command must not be empty.",
                    None,
                ));
            }
            if hook.timeout_secs == 0 {
                issues.push(WorkflowValidationIssue::error(
                    None,
                    Some("on_failure.timeout_secs"),
                    "Failure hook timeout_secs must be at least 1.",
                    None,
                ));
            }
        }

        let mut seen_ids = HashSet::new();
        let mut step_positions: HashMap<&str, (usize, &WorkflowStepDef)> = HashMap::new();
        let mut step_outputs: HashMap<String, OutputSchema> = HashMap::new();

        for (idx, step) in self.steps.iter().enumerate() {
            let sid = step.id().trim();
            if sid.is_empty() {
                issues.push(WorkflowValidationIssue::error(
                    None,
                    Some("steps"),
                    format!("Step at position {} has an empty id.", idx + 1),
                    None,
                ));
            } else if !seen_ids.insert(sid) {
                issues.push(WorkflowValidationIssue::error(
                    Some(sid),
                    Some("id"),
                    format!("Duplicate step id '{sid}'."),
                    None,
                ));
            } else {
                step_positions.insert(sid, (idx, step));
                match step {
                    WorkflowStepDef::Skill {
                        output: Some(spec), ..
                    }
                    | WorkflowStepDef::Script {
                        output: Some(spec), ..
                    } => {
                        let key = format!("{sid}/{}", spec.file.trim().replace('\\', "/"));
                        step_outputs.insert(key, spec.schema);
                    }
                    _ => {}
                }
            }
        }

        let mut prev_skill_provider: Option<String> = None;

        for (idx, step) in self.steps.iter().enumerate() {
            match step {
                WorkflowStepDef::Skill {
                    id,
                    skill,
                    prompt,
                    provider,
                    fresh_context,
                    inputs,
                    output,
                    required_artifacts,
                    timeout_secs,
                    ..
                } => {
                    if skill.as_deref().map(str::trim).unwrap_or("").is_empty()
                        && prompt.trim().is_empty()
                    {
                        issues.push(WorkflowValidationIssue::warning(
                            Some(id),
                            Some("prompt"),
                            format!("Skill step '{id}' has neither a skill nor a prompt."),
                            None,
                        ));
                    }
                    if *timeout_secs == 0 {
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("timeout_secs"),
                            format!("Step '{id}' timeout_secs must be at least 1."),
                            None,
                        ));
                    }
                    if let Some(spec) = output {
                        if let Err(e) = validate_safe_rel_path(&spec.file) {
                            issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("output.file"),
                                format!("Step '{id}' output.file: {e}"),
                                None,
                            ));
                        }
                    }
                    for req_art in required_artifacts {
                        if let Err(e) = validate_safe_rel_path(req_art) {
                            issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("required_artifacts"),
                                format!("Step '{id}' required_artifacts: {e}"),
                                None,
                            ));
                        }
                    }
                    for inp in inputs {
                        if let Err(e) = validate_input_ref_order(id, idx, inp, &step_positions) {
                            issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("inputs"),
                                e,
                                None,
                            ));
                        }
                    }

                    let effective_provider = provider
                        .as_deref()
                        .or(base_provider)
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(String::from);

                    if let (Some(prev), Some(curr)) = (&prev_skill_provider, &effective_provider) {
                        if prev != curr && !fresh_context {
                            issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("fresh_context"),
                                format!(
                                    "Step '{id}' switches provider from '{prev}' to '{curr}' without `fresh_context = true`."
                                ),
                                Some("enable_fresh_context"),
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
                        match step_positions.get(rev) {
                            None => issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("revise_to"),
                                format!("Gate '{id}' references unknown revise_to step '{rev}'."),
                                None,
                            )),
                            Some(&(target_idx, target_step)) => {
                                if target_idx >= idx {
                                    issues.push(WorkflowValidationIssue::error(
                                        Some(id),
                                        Some("revise_to"),
                                        format!(
                                            "Gate '{id}' revise_to '{rev}' must point to an earlier step."
                                        ),
                                        None,
                                    ));
                                } else if !matches!(
                                    target_step,
                                    WorkflowStepDef::Skill { .. } | WorkflowStepDef::Script { .. }
                                ) {
                                    issues.push(WorkflowValidationIssue::error(
                                        Some(id),
                                        Some("revise_to"),
                                        format!(
                                            "Gate '{id}' revise_to '{rev}' must target a skill or script step."
                                        ),
                                        None,
                                    ));
                                }
                            }
                        }
                    }
                    if let Some(src) = items_from
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if let Err(e) = validate_input_ref_order(id, idx, src, &step_positions) {
                            issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("items_from"),
                                e,
                                None,
                            ));
                        } else {
                            let normalized = src.replace('\\', "/");
                            if let Some(&actual_schema) = step_outputs.get(&normalized) {
                                let expected = match form {
                                    GateForm::TriageList => Some(OutputSchema::TriageItems),
                                    GateForm::EditText => Some(OutputSchema::EditDrafts),
                                    GateForm::PickOne => Some(OutputSchema::PickOptions),
                                    GateForm::Approve => None,
                                };
                                if let Some(exp) = expected {
                                    if actual_schema != exp
                                        && actual_schema != OutputSchema::JsonObject
                                    {
                                        issues.push(WorkflowValidationIssue::warning(
                                            Some(id),
                                            Some("items_from"),
                                            format!(
                                                "Gate '{id}' ({}) reads '{normalized}' which declares schema '{}'; expected '{}'.",
                                                form.as_str(),
                                                actual_schema.as_str(),
                                                exp.as_str()
                                            ),
                                            None,
                                        ));
                                    }
                                }
                            }
                        }
                    } else if matches!(
                        form,
                        GateForm::PickOne | GateForm::EditText | GateForm::TriageList
                    ) {
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("items_from"),
                            format!("Gate '{id}' with form '{}' requires `items_from`.", form.as_str()),
                            None,
                        ));
                    }
                    if *form == GateForm::TriageList && choices.is_empty() {
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("choices"),
                            format!("Gate '{id}' with form 'triage_list' requires non-empty `choices`."),
                            None,
                        ));
                    }
                    if let Some(cond) = skip_when {
                        if let Err(e) =
                            validate_input_ref_order(id, idx, &cond.source, &step_positions)
                        {
                            issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("skip_when.source"),
                                e,
                                None,
                            ));
                        }
                        if cond.field.trim().is_empty() {
                            issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("skip_when.field"),
                                format!("Gate '{id}' skip_when.field must not be empty."),
                                None,
                            ));
                        }
                    }
                }
                WorkflowStepDef::Check {
                    id,
                    command,
                    fix_step,
                    max_auto_fix_attempts,
                    timeout_secs,
                    ..
                } => {
                    if command.trim().is_empty() {
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("command"),
                            format!("Check '{id}' command must not be empty (use 'auto' or a shell command)."),
                            None,
                        ));
                    }
                    if *timeout_secs == 0 {
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("timeout_secs"),
                            format!("Check '{id}' timeout_secs must be at least 1."),
                            None,
                        ));
                    }
                    if let Err(e) = validate_workspace_write_fix_step(
                        "Check",
                        id,
                        idx,
                        fix_step,
                        *max_auto_fix_attempts,
                        &step_positions,
                    ) {
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("fix_step"),
                            e,
                            None,
                        ));
                    }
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
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("command"),
                            format!("Script '{id}' command must not be empty."),
                            None,
                        ));
                    }
                    if *timeout_secs == 0 {
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("timeout_secs"),
                            format!("Script '{id}' timeout_secs must be at least 1."),
                            None,
                        ));
                    }
                    if let Some(cap) = capture_stdout_as
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if let Err(e) = validate_safe_rel_path(cap) {
                            issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("capture_stdout_as"),
                                format!("Script '{id}' capture_stdout_as: {e}"),
                                None,
                            ));
                        }
                    }
                    if let Some(spec) = output {
                        if let Err(e) = validate_safe_rel_path(&spec.file) {
                            issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("output.file"),
                                format!("Script '{id}' output.file: {e}"),
                                None,
                            ));
                        }
                    }
                    for req_art in required_artifacts {
                        if let Err(e) = validate_safe_rel_path(req_art) {
                            issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("required_artifacts"),
                                format!("Script '{id}' required_artifacts: {e}"),
                                None,
                            ));
                        }
                    }
                    if let Some(rev) = revise_to
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        match step_positions.get(rev) {
                            None => issues.push(WorkflowValidationIssue::error(
                                Some(id),
                                Some("revise_to"),
                                format!("Script '{id}' references unknown revise_to step '{rev}'."),
                                None,
                            )),
                            Some(&(target_idx, target_step)) => {
                                if target_idx >= idx {
                                    issues.push(WorkflowValidationIssue::error(
                                        Some(id),
                                        Some("revise_to"),
                                        format!(
                                            "Script '{id}' revise_to '{rev}' must point to an earlier step."
                                        ),
                                        None,
                                    ));
                                } else if !matches!(
                                    target_step,
                                    WorkflowStepDef::Skill { .. } | WorkflowStepDef::Script { .. }
                                ) {
                                    issues.push(WorkflowValidationIssue::error(
                                        Some(id),
                                        Some("revise_to"),
                                        format!(
                                            "Script '{id}' revise_to '{rev}' must target a skill or script step."
                                        ),
                                        None,
                                    ));
                                }
                            }
                        }
                    }
                }
                WorkflowStepDef::Count {
                    id,
                    source_step,
                    file,
                    items_field,
                    fix_step,
                    max_auto_fix_attempts,
                    ..
                } => {
                    match step_positions.get(source_step.as_str()) {
                        None => issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("source_step"),
                            format!("Count '{id}' references unknown source_step '{source_step}'."),
                            None,
                        )),
                        Some(&(src_idx, src_step)) => {
                            if src_idx >= idx {
                                issues.push(WorkflowValidationIssue::error(
                                    Some(id),
                                    Some("source_step"),
                                    format!(
                                        "Count '{id}' source_step '{source_step}' must point to an earlier step."
                                    ),
                                    None,
                                ));
                            } else if !matches!(
                                src_step,
                                WorkflowStepDef::Skill { .. } | WorkflowStepDef::Script { .. }
                            ) {
                                issues.push(WorkflowValidationIssue::error(
                                    Some(id),
                                    Some("source_step"),
                                    format!(
                                        "Count '{id}' source_step '{source_step}' must target a skill or script step."
                                    ),
                                    None,
                                ));
                            }
                        }
                    }
                    if let Err(e) = validate_safe_rel_path(file) {
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("file"),
                            format!("Count '{id}' file: {e}"),
                            None,
                        ));
                    }
                    if items_field.trim().is_empty() {
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("items_field"),
                            format!("Count '{id}' items_field must not be empty."),
                            None,
                        ));
                    }
                    if let Err(e) = validate_workspace_write_fix_step(
                        "Count",
                        id,
                        idx,
                        fix_step,
                        *max_auto_fix_attempts,
                        &step_positions,
                    ) {
                        issues.push(WorkflowValidationIssue::error(
                            Some(id),
                            Some("fix_step"),
                            e,
                            None,
                        ));
                    }
                }
            }
        }

        // Ground-truth check against expanded runtime validation (catches expanded verify conflicts, etc.).
        if !issues.iter().any(|i| i.severity == "error") {
            if let Err(err) = self
                .clone()
                .expand_inline_verifications()
                .validate(base_provider)
            {
                issues.push(WorkflowValidationIssue::error(None, None, err, None));
            }
        }

        issues
    }

    /// Formats this workflow definition into clean, human-readable TOML suitable for saving on disk.
    pub fn to_pretty_toml(&self) -> Result<String, String> {
        let mut out = String::new();
        let _ = writeln!(out, "id = {}", toml_str(&self.id));
        let _ = writeln!(out, "title = {}", toml_str(&self.title));
        if !self.description.trim().is_empty() {
            let _ = writeln!(out, "description = {}", toml_multiline_str(&self.description));
        }

        if let Some(ref wt) = self.worktree {
            out.push('\n');
            out.push_str("[worktree]\n");
            let _ = writeln!(out, "enabled = {}", wt.enabled);
            if let Some(ref base_ref) = wt.base_ref {
                if !base_ref.trim().is_empty() {
                    let _ = writeln!(out, "base_ref = {}", toml_str(base_ref));
                }
            }
            if wt.fetch_before_create {
                out.push_str("fetch_before_create = true\n");
            }
            if let Some(ref prefix) = wt.branch_prefix {
                if !prefix.trim().is_empty() {
                    let _ = writeln!(out, "branch_prefix = {}", toml_str(prefix));
                }
            }
            if wt.detached {
                out.push_str("detached = true\n");
            }
            if let Some(cleanup) = wt.cleanup {
                let _ = writeln!(out, "cleanup = {}", toml_str(cleanup.as_str()));
            }
            if let Some(ttl) = wt.ttl_hours {
                let _ = writeln!(out, "ttl_hours = {ttl}");
            }
            if wt.force_cleanup_dirty {
                out.push_str("force_cleanup_dirty = true\n");
            }
            if wt.delete_branch_on_cleanup {
                out.push_str("delete_branch_on_cleanup = true\n");
            }
        }

        if let Some(ref hook) = self.on_failure {
            out.push('\n');
            out.push_str("[on_failure]\n");
            let _ = writeln!(out, "command = {}", toml_str(&hook.command));
            if hook.timeout_secs != default_script_timeout() {
                let _ = writeln!(out, "timeout_secs = {}", hook.timeout_secs);
            }
        }

        if let Some(ref trig) = self.trigger {
            out.push('\n');
            write_trigger_table(&mut out, trig);
        }

        for step in &self.steps {
            out.push('\n');
            out.push_str("[[steps]]\n");
            match step {
                WorkflowStepDef::Skill {
                    id,
                    title,
                    skill,
                    prompt,
                    instructions,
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
                    out.push_str("kind = \"skill\"\n");
                    let _ = writeln!(out, "id = {}", toml_str(id));
                    let _ = writeln!(out, "title = {}", toml_str(title));
                    if let Some(s) = skill.as_deref().filter(|v| !v.trim().is_empty()) {
                        let _ = writeln!(out, "skill = {}", toml_str(s));
                    }
                    let sandbox_str = match sandbox {
                        SandboxPolicy::ReadOnly => "read_only",
                        SandboxPolicy::WorkspaceWrite => "workspace_write",
                    };
                    let _ = writeln!(out, "sandbox = {}", toml_str(sandbox_str));
                    if *fresh_context {
                        out.push_str("fresh_context = true\n");
                    }
                    if *captures_plan {
                        out.push_str("captures_plan = true\n");
                    }
                    if *include_diff {
                        out.push_str("include_diff = true\n");
                    }
                    if let Some(p) = provider.as_deref().filter(|v| !v.trim().is_empty()) {
                        let _ = writeln!(out, "provider = {}", toml_str(p));
                    }
                    if let Some(m) = model.as_deref().filter(|v| !v.trim().is_empty()) {
                        let _ = writeln!(out, "model = {}", toml_str(m));
                    }
                    if let Some(tier) = tier {
                        let _ = writeln!(out, "tier = {}", toml_str(tier.as_str()));
                    }
                    if let Some(v) = verify.as_deref().filter(|v| !v.trim().is_empty()) {
                        let _ = writeln!(out, "verify = {}", toml_str(v));
                    }
                    if *network {
                        out.push_str("network = true\n");
                    }
                    if !inputs.is_empty() {
                        let _ = writeln!(out, "inputs = {}", toml_str_array(inputs));
                    }
                    if let Some(spec) = output {
                        let _ = writeln!(
                            out,
                            "output = {{ file = {}, schema = {} }}",
                            toml_str(&spec.file),
                            toml_str(spec.schema.as_str())
                        );
                    }
                    if !required_artifacts.is_empty() {
                        let _ = writeln!(
                            out,
                            "required_artifacts = {}",
                            toml_str_array(required_artifacts)
                        );
                    }
                    if !prompt.is_empty() {
                        let _ = writeln!(out, "prompt = {}", toml_multiline_str(prompt));
                    }
                    if !instructions.is_empty() {
                        let _ =
                            writeln!(out, "instructions = {}", toml_multiline_str(instructions));
                    }
                    if *timeout_secs != default_skill_timeout() {
                        let _ = writeln!(out, "timeout_secs = {timeout_secs}");
                    }
                    if *side_effecting {
                        out.push_str("side_effecting = true\n");
                    }
                }
                WorkflowStepDef::Gate {
                    id,
                    title,
                    description,
                    form,
                    items_from,
                    choices,
                    revise_to,
                    skip_when,
                } => {
                    out.push_str("kind = \"gate\"\n");
                    let _ = writeln!(out, "id = {}", toml_str(id));
                    let _ = writeln!(out, "title = {}", toml_str(title));
                    if let Some(d) = description.as_deref().filter(|v| !v.trim().is_empty()) {
                        let _ = writeln!(out, "description = {}", toml_multiline_str(d));
                    }
                    if *form != GateForm::Approve {
                        let _ = writeln!(out, "form = {}", toml_str(form.as_str()));
                    }
                    if let Some(src) = items_from.as_deref().filter(|v| !v.trim().is_empty()) {
                        let _ = writeln!(out, "items_from = {}", toml_str(src));
                    }
                    if !choices.is_empty() {
                        let _ = writeln!(out, "choices = {}", toml_str_array(choices));
                    }
                    if let Some(rev) = revise_to.as_deref().filter(|v| !v.trim().is_empty()) {
                        let _ = writeln!(out, "revise_to = {}", toml_str(rev));
                    }
                    if let Some(cond) = skip_when {
                        let eq = format_json_value_as_toml(&cond.equals)?;
                        let _ = writeln!(
                            out,
                            "skip_when = {{ source = {}, field = {}, equals = {} }}",
                            toml_str(&cond.source),
                            toml_str(&cond.field),
                            eq
                        );
                    }
                }
                WorkflowStepDef::Check {
                    id,
                    title,
                    command,
                    timeout_secs,
                    max_auto_fix_attempts,
                    fix_step,
                    skipped,
                } => {
                    out.push_str("kind = \"check\"\n");
                    let _ = writeln!(out, "id = {}", toml_str(id));
                    let _ = writeln!(out, "title = {}", toml_str(title));
                    let _ = writeln!(out, "command = {}", toml_str(command));
                    if !fix_step.is_empty() {
                        let _ = writeln!(out, "fix_step = {}", toml_str(fix_step));
                    }
                    if *max_auto_fix_attempts != default_max_auto_fix() {
                        let _ = writeln!(out, "max_auto_fix_attempts = {max_auto_fix_attempts}");
                    }
                    if *timeout_secs != default_check_timeout() {
                        let _ = writeln!(out, "timeout_secs = {timeout_secs}");
                    }
                    if *skipped {
                        out.push_str("skipped = true\n");
                    }
                }
                WorkflowStepDef::Script {
                    id,
                    title,
                    command,
                    timeout_secs,
                    side_effecting,
                    capture_stdout_as,
                    output,
                    required_artifacts,
                    revise_to,
                } => {
                    out.push_str("kind = \"script\"\n");
                    let _ = writeln!(out, "id = {}", toml_str(id));
                    let _ = writeln!(out, "title = {}", toml_str(title));
                    let _ = writeln!(out, "command = {}", toml_str(command));
                    if *timeout_secs != default_script_timeout() {
                        let _ = writeln!(out, "timeout_secs = {timeout_secs}");
                    }
                    if *side_effecting {
                        out.push_str("side_effecting = true\n");
                    }
                    if let Some(cap) = capture_stdout_as.as_deref().filter(|v| !v.trim().is_empty())
                    {
                        let _ = writeln!(out, "capture_stdout_as = {}", toml_str(cap));
                    }
                    if let Some(spec) = output {
                        let _ = writeln!(
                            out,
                            "output = {{ file = {}, schema = {} }}",
                            toml_str(&spec.file),
                            toml_str(spec.schema.as_str())
                        );
                    }
                    if !required_artifacts.is_empty() {
                        let _ = writeln!(
                            out,
                            "required_artifacts = {}",
                            toml_str_array(required_artifacts)
                        );
                    }
                    if let Some(rev) = revise_to.as_deref().filter(|v| !v.trim().is_empty()) {
                        let _ = writeln!(out, "revise_to = {}", toml_str(rev));
                    }
                }
                WorkflowStepDef::Count {
                    id,
                    title,
                    source_step,
                    file,
                    items_field,
                    filter,
                    max_count,
                    max_auto_fix_attempts,
                    fix_step,
                } => {
                    out.push_str("kind = \"count\"\n");
                    let _ = writeln!(out, "id = {}", toml_str(id));
                    let _ = writeln!(out, "title = {}", toml_str(title));
                    let _ = writeln!(out, "source_step = {}", toml_str(source_step));
                    let _ = writeln!(out, "file = {}", toml_str(file));
                    if items_field != "items" {
                        let _ = writeln!(out, "items_field = {}", toml_str(items_field));
                    }
                    if let Some(f) = filter {
                        let mut parts = vec![format!("field = {}", toml_str(&f.field))];
                        if let Some(ref vals) = f.in_values {
                            parts.push(format!("in = {}", toml_str_array(vals)));
                        }
                        if let Some(ref eq) = f.equals {
                            parts.push(format!("equals = {}", format_json_value_as_toml(eq)?));
                        }
                        let _ = writeln!(out, "filter = {{ {} }}", parts.join(", "));
                    }
                    let _ = writeln!(out, "max_count = {max_count}");
                    if *max_auto_fix_attempts != default_max_auto_fix() {
                        let _ = writeln!(out, "max_auto_fix_attempts = {max_auto_fix_attempts}");
                    }
                    if !fix_step.is_empty() {
                        let _ = writeln!(out, "fix_step = {}", toml_str(fix_step));
                    }
                }
            }
        }

        Ok(out)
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
                    instructions,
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
                        instructions,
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

    /// Older editor versions offered lowercase severity labels. Translate only
    /// filters on a declared findings file. User-defined JSON stays case sensitive.
    pub(crate) fn normalize_finding_filters(&mut self) {
        fn normalize(value: &mut String) {
            let label = match value.trim().to_ascii_lowercase().as_str() {
                "critical" => "CRITICAL",
                "major" | "high" => "MAJOR",
                "minor" | "medium" => "MINOR",
                "nit" | "low" => "NIT",
                _ => return,
            };
            *value = label.into();
        }

        let mut findings = HashMap::new();
        for step in &mut self.steps {
            match step {
                WorkflowStepDef::Skill {
                    id,
                    output: Some(spec),
                    ..
                }
                | WorkflowStepDef::Script {
                    id,
                    output: Some(spec),
                    ..
                } if spec.schema == OutputSchema::Findings => {
                    findings.insert(id.as_str(), spec.file.as_str());
                }
                WorkflowStepDef::Count {
                    source_step,
                    file,
                    items_field,
                    filter: Some(filter),
                    ..
                } if findings.get(source_step.as_str()) == Some(&file.as_str())
                    && items_field == "items"
                    && filter.field == "severity" =>
                {
                    for value in filter.in_values.iter_mut().flatten() {
                        normalize(value);
                    }
                    if let Some(Value::String(value)) = &mut filter.equals {
                        normalize(value);
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn uses_skills(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s, WorkflowStepDef::Skill { .. }))
    }

    // A skip_when source is optional. Its absence leaves the gate open for review.
    pub(crate) fn trigger_input_step(&self) -> Option<&str> {
        self.steps.iter().find_map(|s| match s {
            WorkflowStepDef::Skill { id, inputs, .. }
                if inputs.iter().any(|v| v.trim() == "trigger.json") =>
            {
                Some(id.as_str())
            }
            WorkflowStepDef::Gate {
                id,
                items_from: Some(path),
                ..
            } if path.trim() == "trigger.json" => Some(id.as_str()),
            _ => None,
        })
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
            plan_approval: None,
            has_auto_check,
            trigger_input_step: self.trigger_input_step().map(str::to_owned),
            steps: self.steps.iter().map(WorkflowStepSummary::from).collect(),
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
                    max_auto_fix_attempts,
                    timeout_secs,
                    ..
                } => {
                    if *timeout_secs == 0 {
                        return Err(format!("Check '{id}' timeout_secs must be at least 1"));
                    }
                    validate_workspace_write_fix_step(
                        "Check",
                        id,
                        idx,
                        fix_step,
                        *max_auto_fix_attempts,
                        &step_positions,
                    )?;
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
                    max_auto_fix_attempts,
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
                    validate_workspace_write_fix_step(
                        "Count",
                        id,
                        idx,
                        fix_step,
                        *max_auto_fix_attempts,
                        &step_positions,
                    )?;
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
    max_auto_fix_attempts: u32,
    step_positions: &HashMap<&str, (usize, &WorkflowStepDef)>,
) -> Result<(), String> {
    if fix_step.trim().is_empty() {
        if max_auto_fix_attempts == 0 {
            return Ok(());
        }
        return Err(format!(
            "{kind_label} '{id}' needs a fix target. Choose an earlier write skill or set max_auto_fix_attempts to 0 for human review."
        ));
    }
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

impl StandaloneTriggerDef {
    /// Parses a standalone trigger TOML document.
    pub fn parse_toml(raw: &str) -> Result<Self, String> {
        toml::from_str::<Self>(raw).map_err(|e| format!("Invalid trigger TOML: {e}"))
    }

    /// Formats this standalone trigger definition into clean TOML.
    pub fn to_pretty_toml(&self) -> Result<String, String> {
        let mut out = String::new();
        let _ = writeln!(out, "id = {}", toml_str(&self.id));
        if let Some(ref title) = self.title {
            if !title.trim().is_empty() {
                let _ = writeln!(out, "title = {}", toml_str(title));
            }
        }
        if let Some(ref wf) = self.workflow_id {
            if !wf.trim().is_empty() {
                let _ = writeln!(out, "workflow_id = {}", toml_str(wf));
            }
        }
        out.push('\n');
        write_trigger_table(&mut out, &self.trigger);
        Ok(out)
    }
}

// Locate the owner of an ID even if its body contains invalid or unsupported settings.
// A broken workspace override must never fall through to a global workflow.
#[derive(Deserialize)]
struct DefinitionId {
    id: String,
}

/// Finds the `.toml` file defining `workflow_id` inside `dir`, matching by parsed `id`
/// first and falling back to `<workflow_id>.toml` if present.
pub fn find_workflow_file(dir: &Path, workflow_id: &str) -> Option<PathBuf> {
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("toml"))
            .collect();
        paths.sort();
        // Match load_workflows, where the last sorted file for an ID wins.
        for path in paths.into_iter().rev() {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(def) = toml::from_str::<DefinitionId>(&raw) {
                    if def.id == workflow_id {
                        return Some(path);
                    }
                }
            }
        }
    }
    let fallback = dir.join(format!("{workflow_id}.toml"));
    fallback.is_file().then_some(fallback)
}

/// Finds the `.toml` file defining standalone `trigger_id` inside `<workflows_dir>/triggers/`.
pub fn find_standalone_trigger_file(workflows_dir: &Path, trigger_id: &str) -> Option<PathBuf> {
    let triggers_dir = workflows_dir.join("triggers");
    if let Ok(entries) = std::fs::read_dir(&triggers_dir) {
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("toml"))
            .collect();
        paths.sort();
        for path in paths {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(def) = toml::from_str::<DefinitionId>(&raw) {
                    if def.id.trim() == trigger_id {
                        return Some(path);
                    }
                }
            }
        }
    }
    let fallback = triggers_dir.join(format!("{trigger_id}.toml"));
    fallback.is_file().then_some(fallback)
}

/// Atomically persists UTF-8 TOML content to `path`, creating parent directories as needed.
pub fn write_toml_atomic(path: &Path, contents: &str) -> Result<(), String> {
    write_file_atomic(path, contents.as_bytes())
}

fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

fn toml_multiline_str(s: &str) -> String {
    if !s.contains('\n') {
        return toml_str(s);
    }
    let has_disallowed_ctrl = s.chars().any(|c| c.is_control() && c != '\n' && c != '\t');
    if !has_disallowed_ctrl && !s.contains('\r') {
        if !s.contains('\\') && !s.contains("\"\"\"") && !s.ends_with('"') {
            return format!("\"\"\"\n{s}\"\"\"");
        }
        if !s.contains("'''") && !s.ends_with('\'') {
            return format!("'''\n{s}'''");
        }
    }
    toml_str(s)
}

fn toml_str_array(items: &[String]) -> String {
    let parts: Vec<String> = items.iter().map(|s| toml_str(s)).collect();
    format!("[{}]", parts.join(", "))
}

fn format_json_value_as_toml(val: &Value) -> Result<String, String> {
    match val {
        Value::Bool(b) => Ok(b.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        Value::String(s) => Ok(toml_str(s)),
        Value::Array(arr) => {
            let mut parts = Vec::with_capacity(arr.len());
            for item in arr {
                parts.push(format_json_value_as_toml(item)?);
            }
            Ok(format!("[{}]", parts.join(", ")))
        }
        Value::Object(map) => {
            let mut parts = Vec::with_capacity(map.len());
            for (k, v) in map {
                parts.push(format!("{} = {}", toml_str(k), format_json_value_as_toml(v)?));
            }
            Ok(format!("{{ {} }}", parts.join(", ")))
        }
        Value::Null => Err("TOML does not support null values in filter/skip_when conditions.".into()),
    }
}

fn write_trigger_table(out: &mut String, trig: &TriggerDef) {
    out.push_str("[trigger]\n");
    let _ = writeln!(out, "kind = {}", toml_str(&trig.kind));
    let _ = writeln!(out, "command = {}", toml_str(&trig.command));
    let _ = writeln!(out, "every_minutes = {}", trig.every_minutes);
    if trig.timeout_secs != default_trigger_timeout() {
        let _ = writeln!(out, "timeout_secs = {}", trig.timeout_secs);
    }
    if let Some(ref ws_id) = trig.workspace_id {
        if !ws_id.trim().is_empty() {
            let _ = writeln!(out, "workspace_id = {}", toml_str(ws_id));
        }
    }
    if let Some(ref ws_path) = trig.workspace_path {
        if !ws_path.trim().is_empty() {
            let _ = writeln!(out, "workspace_path = {}", toml_str(ws_path));
        }
    }
    let _ = writeln!(out, "provider = {}", toml_str(&trig.provider));
    let _ = writeln!(out, "model = {}", toml_str(&trig.model));
    if let Some(ref effort) = trig.reasoning_effort {
        if !effort.trim().is_empty() {
            let _ = writeln!(out, "reasoning_effort = {}", toml_str(effort));
        }
    }
    if !trig.allowed_workflows.is_empty() {
        let _ = writeln!(
            out,
            "allowed_workflows = {}",
            toml_str_array(&trig.allowed_workflows)
        );
    }
    let _ = writeln!(out, "max_concurrent_runs = {}", trig.max_concurrent_runs);
    if let Some(max_w) = trig.max_runs_per_window {
        let _ = writeln!(out, "max_runs_per_window = {max_w}");
    }
    if trig.window_hours != default_window_hours() || trig.max_runs_per_window.is_some() {
        let _ = writeln!(out, "window_hours = {}", trig.window_hours);
    }
    let _ = writeln!(out, "enabled = {}", trig.enabled);
    if trig.lock_provider {
        out.push_str("lock_provider = true\n");
    }
    if let Some(hook) = &trig.on_start_failure {
        out.push_str("\n[trigger.on_start_failure]\n");
        let _ = writeln!(out, "command = {}", toml_str(&hook.command));
        let _ = writeln!(out, "timeout_secs = {}", hook.timeout_secs);
    }
}
