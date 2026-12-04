use crate::SandboxPolicy;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

pub(crate) fn default_check_timeout() -> u64 {
    300
}

pub(crate) fn default_max_auto_fix() -> u32 {
    1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDefinition {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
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
        /// Optional inline verification command shorthand (e.g. `"auto"` or `"cargo check"`).
        /// Expands into a `Check` step immediately following this skill step.
        #[serde(default)]
        verify: Option<String>,
        /// Opt-in outbound network access for `workspace_write` steps (default `false`).
        #[serde(default)]
        network: bool,
    },
    Gate {
        id: String,
        title: String,
        #[serde(default)]
        description: Option<String>,
        revise_to: String,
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
}

impl WorkflowStepDef {
    pub fn id(&self) -> &str {
        match self {
            Self::Skill { id, .. } | Self::Gate { id, .. } | Self::Check { id, .. } => id,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Skill { title, .. } | Self::Gate { title, .. } | Self::Check { title, .. } => {
                title
            }
        }
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Skill { .. } => "skill",
            Self::Gate { .. } => "gate",
            Self::Check { .. } => "check",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkflowSummary {
    pub id: String,
    pub title: String,
    pub description: String,
    pub source: String,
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
                    verify,
                    network,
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
                        verify: None,
                        network,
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
        let gate_count = self
            .steps
            .iter()
            .filter(|s| matches!(s, WorkflowStepDef::Gate { .. }))
            .count();
        let has_auto_check = self.steps.iter().any(|s| {
            matches!(s, WorkflowStepDef::Check { command, .. } if command.trim() == "auto")
        });
        WorkflowSummary {
            id: self.id.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            source: source.into(),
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
                        WorkflowStepDef::Check { command, .. } => Some(command.clone()),
                        _ => None,
                    },
                })
                .collect(),
        }
    }

    /// Validates structural step references and provider-switch context isolation rules.
    pub fn validate(&self, base_provider: Option<&str>) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("Workflow id must not be empty".into());
        }
        if self.steps.is_empty() {
            return Err(format!("Workflow '{}' has zero steps", self.id));
        }

        let mut seen_ids = HashSet::new();
        let mut step_positions: HashMap<&str, (usize, &WorkflowStepDef)> = HashMap::new();

        for (idx, step) in self.steps.iter().enumerate() {
            let sid = step.id().trim();
            if sid.is_empty() {
                return Err(format!("Step at index {idx} has an empty id"));
            }
            if !seen_ids.insert(sid) {
                return Err(format!("Duplicate step id '{sid}' in workflow '{}'", self.id));
            }
            step_positions.insert(sid, (idx, step));
        }

        let mut prev_skill_provider: Option<String> = base_provider.map(String::from);

        for (idx, step) in self.steps.iter().enumerate() {
            match step {
                WorkflowStepDef::Skill {
                    id,
                    provider,
                    fresh_context,
                    ..
                } => {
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
                WorkflowStepDef::Gate { id, revise_to, .. } => {
                    let Some(&(target_idx, target_step)) = step_positions.get(revise_to.as_str())
                    else {
                        return Err(format!(
                            "Gate '{id}' references unknown revise_to step '{revise_to}'"
                        ));
                    };
                    if target_idx >= idx {
                        return Err(format!(
                            "Gate '{id}' revise_to '{revise_to}' must point to an earlier step"
                        ));
                    }
                    if !matches!(target_step, WorkflowStepDef::Skill { .. }) {
                        return Err(format!(
                            "Gate '{id}' revise_to '{revise_to}' must target a skill step"
                        ));
                    }
                }
                WorkflowStepDef::Check { id, fix_step, .. } => {
                    let Some(&(target_idx, target_step)) = step_positions.get(fix_step.as_str())
                    else {
                        return Err(format!(
                            "Check '{id}' references unknown fix_step '{fix_step}'"
                        ));
                    };
                    if target_idx >= idx {
                        return Err(format!(
                            "Check '{id}' fix_step '{fix_step}' must point to an earlier step"
                        ));
                    }
                    match target_step {
                        WorkflowStepDef::Skill {
                            sandbox: SandboxPolicy::WorkspaceWrite,
                            ..
                        } => {}
                        _ => {
                            return Err(format!(
                                "Check '{id}' fix_step '{fix_step}' must target a workspace_write skill step"
                            ));
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

/// Loads user workflow definitions from `~/.config/cockpit/workflows/*.toml`.
pub fn load_workflows(workflows_dir: Option<&Path>) -> Vec<(WorkflowDefinition, String)> {
    let mut map: BTreeMap<String, (WorkflowDefinition, String)> = BTreeMap::new();

    if let Some(dir) = workflows_dir {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("toml"))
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

pub fn default_workflows_dir(home: impl AsRef<Path>) -> PathBuf {
    home.as_ref().join(".config/cockpit/workflows")
}
