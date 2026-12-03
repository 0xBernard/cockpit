//! Linear supervised skill-chain runner (`PipelineRunner`) built atop `TurnExecutor`.
//!
//! Keeps skills as plain read-only Markdown files while enforcing step order, per-step
//! `SandboxPolicy` (`ReadOnly` vs `WorkspaceWrite`), deterministic shell `check` exit codes,
//!Bounded 1x auto-fix retries, and crash-durable human decision gates in SQLite.

use crate::{
    adapters::kill_process_tree,
    config::{Config, ProviderConfig},
    store::{
        now_iso, sha256_hex, MessageRecord, WorkflowRunRecord, WorkflowStepRunRecord,
    },
    BackendRegistry, CockpitDb, Mode, SandboxPolicy, TurnEvent, TurnEventEnvelope, TurnExecutor,
    TurnFinalStatus, TurnInput,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::{Notify, watch},
};

const MAX_CHECK_OUTPUT_HEAD_BYTES: usize = 2 * 1024;
const MAX_CHECK_OUTPUT_TAIL_BYTES: usize = 14 * 1024;
const MAX_DIFF_PATCH_BYTES: usize = 8 * 1024;
const MAX_REPO_DOC_BYTES: usize = 6 * 1024;

fn default_check_timeout() -> u64 {
    300
}

fn default_max_auto_fix() -> u32 {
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub source: String,
    pub path: String,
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

/// Discovers read-only `SKILL.md` definitions across workspace `.agents/skills`,
/// `~/.agents/skills`, and user-configured `skill_dirs` (first match wins per skill name).
pub fn discover_skills(
    workspace_root: Option<&Path>,
    home_dir: &Path,
    skill_dirs: &[PathBuf],
) -> Vec<SkillSummary> {
    let mut roots: Vec<(PathBuf, &str)> = Vec::new();
    if let Some(ws) = workspace_root {
        roots.push((ws.join(".agents").join("skills"), "workspace"));
    }
    roots.push((home_dir.join(".agents").join("skills"), "user"));
    for dir in skill_dirs {
        roots.push((dir.clone(), "configured"));
        roots.push((dir.join("skills"), "configured"));
    }

    let mut found: BTreeMap<String, SkillSummary> = BTreeMap::new();
    for (root, source) in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir_path = entry.path();
            if !dir_path.is_dir() {
                continue;
            }
            let Some(folder_name) = dir_path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if folder_name.starts_with('.') {
                continue;
            }
            let skill_file = dir_path.join("SKILL.md");
            if !skill_file.is_file() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&skill_file) else {
                continue;
            };
            let (parsed_name, description) = parse_skill_frontmatter(&raw, folder_name);
            let key = parsed_name.clone();
            found.entry(key).or_insert_with(|| SkillSummary {
                name: parsed_name,
                description,
                source: source.to_string(),
                path: skill_file.display().to_string(),
            });
        }
    }

    found.into_values().collect()
}

fn parse_skill_frontmatter(raw: &str, fallback_name: &str) -> (String, String) {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let mut name = fallback_name.to_string();
    let mut description = String::new();

    if let Some(rest) = trimmed.strip_prefix("---") {
        let rest = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n'));
        if let Some(body) = rest {
            for line in body.lines() {
                let line_trimmed = line.trim();
                if line_trimmed == "---" {
                    break;
                }
                if let Some(val) = line_trimmed.strip_prefix("name:") {
                    let clean = unquote_yaml_scalar(val);
                    if !clean.is_empty() {
                        name = clean;
                    }
                } else if let Some(val) = line_trimmed.strip_prefix("description:") {
                    let clean = unquote_yaml_scalar(val);
                    if !clean.is_empty() {
                        description = clean;
                    }
                }
            }
        }
    }

    (name, description)
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2 && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\''))) {
        s[1..s.len() - 1].replace("\\\"", "\"").trim().to_string()
    } else {
        s.to_string()
    }
}

pub fn default_workflows_dir(home: impl AsRef<Path>) -> PathBuf {
    home.as_ref().join(".config/cockpit/workflows")
}

/// Autodetects a default verification shell command from common workspace manifests.
pub fn detect_workspace_check_command(workspace_root: &Path) -> Option<String> {
    if workspace_root.join("Cargo.toml").is_file() {
        return Some("cargo test".into());
    }
    if workspace_root.join("package.json").is_file() {
        return Some("npm test".into());
    }
    if workspace_root.join("pyproject.toml").is_file() || workspace_root.join("pytest.ini").is_file()
    {
        return Some("pytest".into());
    }
    if workspace_root.join("go.mod").is_file() {
        return Some("go test ./...".into());
    }
    if let Ok(entries) = std::fs::read_dir(workspace_root) {
        let has_dotnet = entries.flatten().any(|e| {
            let p = e.path();
            p.is_file()
                && matches!(
                    p.extension().and_then(|s| s.to_str()),
                    Some("sln" | "slnx" | "csproj" | "fsproj")
                )
        });
        if has_dotnet {
            return Some("dotnet test".into());
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum GateDecision {
    Approve {
        #[serde(default)]
        note: Option<String>,
    },
    Revise {
        note: String,
    },
    Abort {
        #[serde(default)]
        note: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkflowEvent {
    StepTurnStarted {
        run: WorkflowRunRecord,
        step: WorkflowStepRunRecord,
        session_title: String,
        user_message: MessageRecord,
        assistant_message: MessageRecord,
    },
    RunUpdated {
        run: WorkflowRunRecord,
    },
    GateAwaitingDecision {
        run: WorkflowRunRecord,
        gate: WorkflowStepRunRecord,
    },
    CheckCompleted {
        run: WorkflowRunRecord,
        step: WorkflowStepRunRecord,
    },
}

/// UI-agnostic event sink notified strictly *after* SQLite writes commit and
/// with `StepTurnStarted` guaranteed before any `TurnEventEnvelope` for that step.
pub trait WorkflowEventSink: Send + Sync {
    fn on_workflow_event(&self, event: WorkflowEvent);
    fn on_turn_event(&self, envelope: TurnEventEnvelope);
}

struct NoopEventSink;
impl WorkflowEventSink for NoopEventSink {
    fn on_workflow_event(&self, _event: WorkflowEvent) {}
    fn on_turn_event(&self, _envelope: TurnEventEnvelope) {}
}

#[derive(Clone, Debug, Default)]
pub struct StartWorkflowRequest {
    pub session_id: String,
    /// Required when `session_id` is empty (autonomous/headless run auto-creates a Work session).
    pub workspace_id: Option<String>,
    pub workflow_id: String,
    pub provider_id: String,
    pub model_id: String,
    pub user_goal: String,
    /// Optional pre-approved Markdown plan persisted on the run at start time.
    pub approved_plan_md: Option<String>,
    /// Optional caller-supplied idempotency key preventing duplicate runs on retry.
    pub idempotency_key: Option<String>,
    pub reasoning_effort: Option<String>,
    /// Per-step verification command overrides keyed by `check` step ID.
    pub check_commands: HashMap<String, String>,
    /// Optional `check` step IDs to skip for this run.
    pub skip_checks: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct StartRunResult {
    pub run: WorkflowRunRecord,
    pub replayed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkflowError {
    NotFound(String),
    SessionNotFound(String),
    WorkModeRequired(String),
    SessionBusy(String),
    InvalidDefinition(String),
    InvalidState(String),
    InvalidGateAnswer(String),
    GateConflict {
        message: String,
        current_run: Box<WorkflowRunRecord>,
    },
    IdempotencyConflict(String),
    ProviderUnavailable(String),
    Storage(String),
}

impl fmt::Display for WorkflowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(msg)
            | Self::SessionNotFound(msg)
            | Self::WorkModeRequired(msg)
            | Self::SessionBusy(msg)
            | Self::InvalidDefinition(msg)
            | Self::InvalidState(msg)
            | Self::InvalidGateAnswer(msg)
            | Self::IdempotencyConflict(msg)
            | Self::ProviderUnavailable(msg)
            | Self::Storage(msg) => write!(f, "{msg}"),
            Self::GateConflict { message, .. } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for WorkflowError {}

#[derive(Clone, Debug)]
enum StepFeedback {
    None,
    HumanRevision {
        note: String,
        prior_check_output: Option<String>,
    },
    AutoFixCheck {
        check_title: String,
        command: String,
        exit_code: Option<i32>,
        output: String,
    },
}

struct ActiveRunEntry {
    run_id: String,
    cancel_tx: watch::Sender<bool>,
    done: Arc<Notify>,
}

struct ActiveRunGuard {
    active_runs: Arc<Mutex<HashMap<String, ActiveRunEntry>>>,
    session_id: String,
    run_id: String,
    done: Arc<Notify>,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.active_runs.lock() {
            if map
                .get(&self.session_id)
                .is_some_and(|e| e.run_id == self.run_id)
            {
                map.remove(&self.session_id);
            }
        }
        self.done.notify_waiters();
    }
}

pub struct PipelineRunner {
    db: Arc<CockpitDb>,
    turns: Arc<TurnExecutor>,
    config: Arc<RwLock<Config>>,
    registry: Arc<RwLock<BackendRegistry>>,
    home_dir: PathBuf,
    workflows_dir: Option<PathBuf>,
    sink: Arc<dyn WorkflowEventSink>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRunEntry>>>,
}

impl PipelineRunner {
    pub fn new(
        db: Arc<CockpitDb>,
        turns: Arc<TurnExecutor>,
        config: Arc<RwLock<Config>>,
        registry: Arc<RwLock<BackendRegistry>>,
        home_dir: PathBuf,
        workflows_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            db,
            turns,
            config,
            registry,
            home_dir,
            workflows_dir,
            sink: Arc::new(NoopEventSink),
            active_runs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_event_sink(mut self, sink: Arc<dyn WorkflowEventSink>) -> Self {
        self.sink = sink;
        self
    }

    pub fn list_available(&self) -> Vec<WorkflowSummary> {
        load_workflows(self.workflows_dir.as_deref())
            .into_iter()
            .map(|(def, source)| def.to_summary(source))
            .collect()
    }

    pub fn list_skills(&self, workspace_root: Option<&Path>) -> Vec<SkillSummary> {
        let skill_dirs = self.config.read().unwrap().skill_dirs.clone();
        discover_skills(workspace_root, &self.home_dir, &skill_dirs)
    }

    pub fn find_definition(&self, workflow_id: &str) -> Option<WorkflowDefinition> {
        load_workflows(self.workflows_dir.as_deref())
            .into_iter()
            .find(|(def, _)| def.id == workflow_id)
            .map(|(def, _)| def)
    }

    pub fn start_run(&self, req: StartWorkflowRequest) -> Result<WorkflowRunRecord, WorkflowError> {
        self.start_run_idempotent(req).map(|r| r.run)
    }

    pub fn start_run_idempotent(
        &self,
        req: StartWorkflowRequest,
    ) -> Result<StartRunResult, WorkflowError> {
        let mut def = self.find_definition(&req.workflow_id).ok_or_else(|| {
            WorkflowError::NotFound(format!("Workflow '{}' not found", req.workflow_id))
        })?;
        self.start_with_definition(def.clone(), &mut def, req)
    }

    pub fn start_custom_definition(
        &self,
        mut def: WorkflowDefinition,
        req: StartWorkflowRequest,
    ) -> Result<WorkflowRunRecord, WorkflowError> {
        let base = def.clone();
        self.start_with_definition(base, &mut def, req)
            .map(|r| r.run)
    }

    pub fn start_custom_definition_idempotent(
        &self,
        mut def: WorkflowDefinition,
        req: StartWorkflowRequest,
    ) -> Result<StartRunResult, WorkflowError> {
        let base = def.clone();
        self.start_with_definition(base, &mut def, req)
    }

    fn start_with_definition(
        &self,
        _original: WorkflowDefinition,
        def: &mut WorkflowDefinition,
        req: StartWorkflowRequest,
    ) -> Result<StartRunResult, WorkflowError> {
        let goal = req.user_goal.trim().to_string();
        if goal.is_empty() {
            return Err(WorkflowError::InvalidState(
                "Workflow goal must not be empty.".into(),
            ));
        }

        let clean_idempotency = req
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let clean_plan = req
            .approved_plan_md
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let clean_effort = req
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        def.validate(Some(&req.provider_id))
            .map_err(WorkflowError::InvalidDefinition)?;

        // Ensure target base provider is enabled and registered.
        self.resolve_provider(&req.provider_id)?;

        // Resolve workspace & session (auto-create Work session when session_id is empty).
        let (session_id, workspace_id, workspace) = if !req.session_id.trim().is_empty() {
            let sid = req.session_id.trim().to_string();
            let session = self
                .db
                .get_session_meta(&sid)
                .map_err(|e| WorkflowError::Storage(e.to_string()))?
                .ok_or_else(|| {
                    WorkflowError::SessionNotFound(format!("Session '{sid}' not found"))
                })?;

            if session.mode != "work" {
                return Err(WorkflowError::WorkModeRequired(
                    "Workflows require Work mode attached to a workspace.".into(),
                ));
            }
            let Some(ws_id) = session.workspace_id else {
                return Err(WorkflowError::WorkModeRequired(
                    "Attach a workspace before starting a workflow.".into(),
                ));
            };
            let ws = self
                .db
                .get_workspace(&ws_id)
                .map_err(|e| WorkflowError::Storage(e.to_string()))?
                .ok_or_else(|| {
                    WorkflowError::WorkModeRequired(format!("Workspace '{ws_id}' not found"))
                })?;
            (sid, ws_id, ws)
        } else {
            let ws_id = req
                .workspace_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    WorkflowError::WorkModeRequired(
                        "Provide either session_id or workspace_id to start a workflow.".into(),
                    )
                })?
                .to_string();
            let ws = self
                .db
                .get_workspace(&ws_id)
                .map_err(|e| WorkflowError::Storage(e.to_string()))?
                .ok_or_else(|| {
                    WorkflowError::WorkModeRequired(format!("Workspace '{ws_id}' not found"))
                })?;

            // Check idempotency BEFORE creating a new session so retries don't leave empty sessions.
            if let Some(ref key) = clean_idempotency {
                if let Some(existing) = self
                    .db
                    .get_workflow_run_by_idempotency_key(key)
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?
                {
                    if existing.workspace_id == ws_id
                        && existing.workflow_id == def.id
                        && existing.user_goal == goal
                        && existing.approved_plan_md == clean_plan
                    {
                        return Ok(StartRunResult {
                            run: existing,
                            replayed: true,
                        });
                    }
                    return Err(WorkflowError::IdempotencyConflict(format!(
                        "Idempotency key '{key}' already exists for a different workflow request."
                    )));
                }
            }

            let short_goal = truncate_utf8_prefix(&goal, 48).replace('\n', " ");
            let auto_title = format!("{}: {short_goal}", def.title);
            let created = self
                .db
                .create_session(
                    Some(&ws_id),
                    Mode::Work,
                    &auto_title,
                    Some(&req.provider_id),
                    Some(&req.model_id),
                )
                .map_err(|e| WorkflowError::Storage(e.to_string()))?;
            (created.id, ws_id, ws)
        };

        // Check idempotency for session-scoped requests as well.
        if let Some(ref key) = clean_idempotency {
            if let Some(existing) = self
                .db
                .get_workflow_run_by_idempotency_key(key)
                .map_err(|e| WorkflowError::Storage(e.to_string()))?
            {
                if existing.workspace_id == workspace_id
                    && existing.workflow_id == def.id
                    && existing.user_goal == goal
                    && existing.approved_plan_md == clean_plan
                {
                    return Ok(StartRunResult {
                        run: existing,
                        replayed: true,
                    });
                }
                return Err(WorkflowError::IdempotencyConflict(format!(
                    "Idempotency key '{key}' already exists for a different workflow request."
                )));
            }
        }

        let workspace_root = PathBuf::from(&workspace.root_path);
        if !workspace_root.is_dir() {
            return Err(WorkflowError::WorkModeRequired(format!(
                "Workspace directory '{}' does not exist on disk.",
                workspace.root_path
            )));
        }

        let skill_dirs = self.config.read().unwrap().skill_dirs.clone();
        for step in &def.steps {
            if let WorkflowStepDef::Skill {
                id, skill, prompt, ..
            } = step
            {
                resolve_skill_markdown(
                    &workspace_root,
                    &self.home_dir,
                    &skill_dirs,
                    skill.as_deref(),
                    prompt,
                )
                .map_err(|msg| {
                    WorkflowError::InvalidDefinition(format!("Step '{id}': {msg}"))
                })?;
            }
        }

        // Freeze per-step verification commands & skip flags into the persisted definition
        // snapshot so restarts preserve exact per-stage behavior.
        let skip_set: HashSet<&str> = req.skip_checks.iter().map(String::as_str).collect();

        for step in &mut def.steps {
            if let WorkflowStepDef::Check {
                id,
                command,
                skipped,
                ..
            } = step
            {
                if skip_set.contains(id.as_str()) {
                    *skipped = true;
                    continue;
                }
                if let Some(ovr) = req
                    .check_commands
                    .get(id)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                {
                    *command = ovr.to_string();
                } else if command.trim() == "auto" {
                    *command = detect_workspace_check_command(&workspace_root).ok_or_else(|| {
                        WorkflowError::InvalidDefinition(format!(
                            "Check step '{id}' is set to 'auto', but no Cargo.toml, package.json, pyproject.toml, go.mod, or .NET project was found in '{}'. Supply a command for '{id}' or mark it skipped.",
                            workspace.root_path
                        ))
                    })?;
                }
            }
        }

        if self.turns.active_turn_id(&session_id).is_some()
            || self
                .db
                .has_blocking_workflow_run(&session_id)
                .map_err(|e| WorkflowError::Storage(e.to_string()))?
        {
            return Err(WorkflowError::SessionBusy(format!(
                "Session '{session_id}' already has an active turn or workflow run.",
            )));
        }

        self.db
            .update_session_model(&session_id, &req.provider_id, &req.model_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?;

        let def_json = serde_json::to_string(&def)
            .map_err(|e| WorkflowError::InvalidDefinition(e.to_string()))?;
        let def_sha = sha256_hex(def_json.as_bytes());

        let run = self
            .db
            .create_workflow_run_full(
                &session_id,
                &workspace_id,
                &def.id,
                &def.title,
                &def_json,
                &def_sha,
                &goal,
                clean_plan.as_deref(),
                clean_idempotency.as_deref(),
                clean_effort.as_deref(),
            )
            .map_err(|e| WorkflowError::Storage(e.to_string()))?;

        self.sink.on_workflow_event(WorkflowEvent::RunUpdated {
            run: run.clone(),
        });

        self.spawn_driver(
            run.clone(),
            def.clone(),
            workspace_root,
            req.provider_id,
            req.model_id,
            clean_effort,
            StepFeedback::None,
        )?;

        Ok(StartRunResult {
            run,
            replayed: false,
        })
    }

    pub fn decide_gate(
        &self,
        run_id: &str,
        decision: GateDecision,
    ) -> Result<WorkflowRunRecord, WorkflowError> {
        self.decide_gate_inner(run_id, None, None, decision)
    }

    pub fn decide_gate_checked(
        &self,
        run_id: &str,
        gate_id: &str,
        expected_revision: i64,
        decision: GateDecision,
    ) -> Result<WorkflowRunRecord, WorkflowError> {
        self.decide_gate_inner(run_id, Some(gate_id), Some(expected_revision), decision)
    }

    fn decide_gate_inner(
        &self,
        run_id: &str,
        expected_gate_id: Option<&str>,
        expected_revision: Option<i64>,
        decision: GateDecision,
    ) -> Result<WorkflowRunRecord, WorkflowError> {
        let run = self
            .db
            .get_workflow_run(run_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::NotFound(format!("Workflow run '{run_id}' not found")))?;

        if run.status != "awaiting_decision" {
            if expected_gate_id.is_some() || expected_revision.is_some() {
                return Err(WorkflowError::GateConflict {
                    message: format!(
                        "Workflow run '{run_id}' is '{}', not awaiting_decision.",
                        run.status
                    ),
                    current_run: Box::new(run),
                });
            }
            return Err(WorkflowError::InvalidState(format!(
                "Workflow run '{run_id}' is '{}', not awaiting_decision.",
                run.status
            )));
        }

        let def: WorkflowDefinition = serde_json::from_str(&run.definition_json)
            .map_err(|e| WorkflowError::InvalidDefinition(e.to_string()))?;

        let gate_step = run
            .steps
            .iter()
            .rev()
            .find(|s| s.step_kind == "gate" && s.status == "awaiting_decision")
            .cloned()
            .ok_or_else(|| WorkflowError::GateConflict {
                message: format!("Workflow run '{run_id}' has no awaiting_decision gate step."),
                current_run: Box::new(run.clone()),
            })?;

        if let Some(gid) = expected_gate_id {
            if gate_step.id != gid {
                return Err(WorkflowError::GateConflict {
                    message: format!(
                        "Gate '{gid}' is not the currently open gate (active gate is '{}').",
                        gate_step.id
                    ),
                    current_run: Box::new(run),
                });
            }
        }
        if let Some(rev) = expected_revision {
            if gate_step.gate_revision != rev {
                return Err(WorkflowError::GateConflict {
                    message: format!(
                        "Stale gate_revision {rev} (current revision is {}).",
                        gate_step.gate_revision
                    ),
                    current_run: Box::new(run),
                });
            }
        }

        let session_meta = self
            .db
            .get_session_meta(&run.session_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::SessionNotFound(run.session_id.clone()))?;

        let workspace = self
            .db
            .get_workspace(&run.workspace_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::WorkModeRequired(run.workspace_id.clone()))?;
        let workspace_root = PathBuf::from(&workspace.root_path);

        let base_provider = session_meta
            .active_provider
            .unwrap_or_else(|| "codex".into());
        let base_model = session_meta
            .active_model
            .unwrap_or_else(|| "default".into());
        let effort = run.reasoning_effort.clone().or_else(|| {
            self.config
                .read()
                .unwrap()
                .providers
                .get(&base_provider)
                .and_then(|p| p.default_effort.clone())
        });

        match decision {
            GateDecision::Abort { note } => {
                let applied = self
                    .db
                    .resolve_workflow_gate_checked(
                        &run.id,
                        &gate_step.id,
                        expected_revision,
                        "aborted",
                        run.current_step_idx,
                        "aborted",
                        "aborted",
                        note.as_deref(),
                        None,
                    )
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?;
                if !applied {
                    let latest = self
                        .db
                        .get_workflow_run(&run.id)
                        .map_err(|e| WorkflowError::Storage(e.to_string()))?
                        .unwrap_or(run);
                    return Err(WorkflowError::GateConflict {
                        message: "Gate was already resolved concurrently.".into(),
                        current_run: Box::new(latest),
                    });
                }
                let updated = self
                    .db
                    .get_workflow_run(&run.id)
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?
                    .unwrap();
                self.sink.on_workflow_event(WorkflowEvent::RunUpdated {
                    run: updated.clone(),
                });
                Ok(updated)
            }
            GateDecision::Revise { note } => {
                let clean_note = note.trim().to_string();
                if clean_note.is_empty() {
                    return Err(WorkflowError::InvalidGateAnswer(
                        "Revision note must not be empty.".into(),
                    ));
                }
                let target_id = gate_step
                    .revise_to_step_id
                    .as_deref()
                    .ok_or_else(|| {
                        WorkflowError::InvalidDefinition(format!(
                            "Gate '{}' has no revise_to target.",
                            gate_step.step_id
                        ))
                    })?;
                let target_idx = def
                    .steps
                    .iter()
                    .position(|s| s.id() == target_id)
                    .ok_or_else(|| {
                        WorkflowError::InvalidDefinition(format!(
                            "Gate revise_to step '{target_id}' not found in definition."
                        ))
                    })?;

                let applied = self
                    .db
                    .resolve_workflow_gate_checked(
                        &run.id,
                        &gate_step.id,
                        expected_revision,
                        "running",
                        target_idx,
                        "completed",
                        "revise",
                        Some(&clean_note),
                        None,
                    )
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?;
                if !applied {
                    let latest = self
                        .db
                        .get_workflow_run(&run.id)
                        .map_err(|e| WorkflowError::Storage(e.to_string()))?
                        .unwrap_or(run);
                    return Err(WorkflowError::GateConflict {
                        message: "Gate was already resolved concurrently.".into(),
                        current_run: Box::new(latest),
                    });
                }

                let updated = self
                    .db
                    .get_workflow_run(&run.id)
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?
                    .unwrap();

                self.sink.on_workflow_event(WorkflowEvent::RunUpdated {
                    run: updated.clone(),
                });

                self.spawn_driver(
                    updated.clone(),
                    def,
                    workspace_root,
                    base_provider,
                    base_model,
                    effort,
                    StepFeedback::HumanRevision {
                        note: clean_note,
                        prior_check_output: gate_step.check_output,
                    },
                )?;
                Ok(updated)
            }
            GateDecision::Approve { note } => {
                let clean_note = note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);

                let captured_plan =
                    self.capture_latest_plan_before_gate(&run, &def, gate_step.step_idx)?;
                let next_idx = gate_step.step_idx + 1;
                let finished = next_idx >= def.steps.len();
                let next_status = if finished { "completed" } else { "running" };

                let applied = self
                    .db
                    .resolve_workflow_gate_checked(
                        &run.id,
                        &gate_step.id,
                        expected_revision,
                        next_status,
                        next_idx,
                        "completed",
                        "approved",
                        clean_note.as_deref(),
                        captured_plan.as_deref(),
                    )
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?;
                if !applied {
                    let latest = self
                        .db
                        .get_workflow_run(&run.id)
                        .map_err(|e| WorkflowError::Storage(e.to_string()))?
                        .unwrap_or(run);
                    return Err(WorkflowError::GateConflict {
                        message: "Gate was already resolved concurrently.".into(),
                        current_run: Box::new(latest),
                    });
                }

                let updated = self
                    .db
                    .get_workflow_run(&run.id)
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?
                    .unwrap();

                self.sink.on_workflow_event(WorkflowEvent::RunUpdated {
                    run: updated.clone(),
                });

                if !finished {
                    let feedback = match clean_note {
                        Some(n) => StepFeedback::HumanRevision {
                            note: n,
                            prior_check_output: None,
                        },
                        None => StepFeedback::None,
                    };
                    self.spawn_driver(
                        updated.clone(),
                        def,
                        workspace_root,
                        base_provider,
                        base_model,
                        effort,
                        feedback,
                    )?;
                }

                Ok(updated)
            }
        }
    }

    pub fn resume_interrupted_run(&self, run_id: &str) -> Result<WorkflowRunRecord, WorkflowError> {
        let run = self
            .db
            .get_workflow_run(run_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::NotFound(format!("Workflow run '{run_id}' not found")))?;

        if run.status != "interrupted" {
            return Err(WorkflowError::InvalidState(format!(
                "Workflow run '{run_id}' is '{}', not interrupted.",
                run.status
            )));
        }

        if self.turns.active_turn_id(&run.session_id).is_some()
            || self
                .db
                .has_blocking_workflow_run(&run.session_id)
                .map_err(|e| WorkflowError::Storage(e.to_string()))?
        {
            return Err(WorkflowError::SessionBusy(format!(
                "Session '{}' already has an active turn or workflow run.",
                run.session_id
            )));
        }

        let def: WorkflowDefinition = serde_json::from_str(&run.definition_json)
            .map_err(|e| WorkflowError::InvalidDefinition(e.to_string()))?;

        let session_meta = self
            .db
            .get_session_meta(&run.session_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::SessionNotFound(run.session_id.clone()))?;

        let workspace = self
            .db
            .get_workspace(&run.workspace_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::WorkModeRequired(run.workspace_id.clone()))?;

        self.db
            .set_workflow_run_state(&run.id, "running", run.current_step_idx, None, None)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?;

        let updated = self
            .db
            .get_workflow_run(&run.id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .unwrap();

        self.sink.on_workflow_event(WorkflowEvent::RunUpdated {
            run: updated.clone(),
        });

        let base_provider = session_meta
            .active_provider
            .unwrap_or_else(|| "codex".into());
        let base_model = session_meta
            .active_model
            .unwrap_or_else(|| "default".into());
        let effort = run.reasoning_effort.clone().or_else(|| {
            self.config
                .read()
                .unwrap()
                .providers
                .get(&base_provider)
                .and_then(|p| p.default_effort.clone())
        });

        self.spawn_driver(
            updated.clone(),
            def,
            PathBuf::from(workspace.root_path),
            base_provider,
            base_model,
            effort,
            StepFeedback::None,
        )?;

        Ok(updated)
    }

    pub fn abort_run(
        &self,
        run_id: &str,
        note: Option<&str>,
    ) -> Result<WorkflowRunRecord, WorkflowError> {
        let run = self
            .db
            .get_workflow_run(run_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::NotFound(format!("Workflow run '{run_id}' not found")))?;

        if let Ok(map) = self.active_runs.lock() {
            if let Some(active) = map.get(&run.session_id) {
                if active.run_id == run.id {
                    active.cancel_tx.send_replace(true);
                }
            }
        }
        self.turns.cancel_session(&run.session_id);

        let aborted = self
            .db
            .abort_workflow_run_in_db(run_id, note)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::NotFound(format!("Workflow run '{run_id}' not found")))?;

        self.sink.on_workflow_event(WorkflowEvent::RunUpdated {
            run: aborted.clone(),
        });
        Ok(aborted)
    }

    /// Cancels and awaits teardown of any active workflow driver on `session_id` before deletion.
    pub async fn stop_session_for_delete(&self, session_id: &str) {
        let maybe_done = {
            let map = self.active_runs.lock().unwrap();
            map.get(session_id).map(|entry| {
                entry.cancel_tx.send_replace(true);
                entry.done.clone()
            })
        };
        self.turns.cancel_session(session_id);
        if let Some(done) = maybe_done {
            let _ = tokio::time::timeout(Duration::from_millis(750), done.notified()).await;
        }
    }

    fn capture_latest_plan_before_gate(
        &self,
        run: &WorkflowRunRecord,
        def: &WorkflowDefinition,
        gate_idx: usize,
    ) -> Result<Option<String>, WorkflowError> {
        let plan_step_ids: HashSet<&str> = def
            .steps
            .iter()
            .take(gate_idx)
            .filter_map(|s| match s {
                WorkflowStepDef::Skill {
                    id,
                    captures_plan: true,
                    ..
                } => Some(id.as_str()),
                _ => None,
            })
            .collect();

        if plan_step_ids.is_empty() {
            return Ok(None);
        }

        let Some(latest_plan_step) = run
            .steps
            .iter()
            .rev()
            .find(|sr| {
                sr.status == "completed"
                    && plan_step_ids.contains(sr.step_id.as_str())
                    && sr.assistant_message_id.is_some()
            })
        else {
            return Ok(None);
        };

        let msg_id = latest_plan_step.assistant_message_id.as_deref().unwrap();
        self.db
            .get_message_content(msg_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))
    }

    fn resolve_provider(
        &self,
        provider_id: &str,
    ) -> Result<(Arc<dyn crate::Backend>, String, Option<ProviderConfig>), WorkflowError> {
        let pcfg = {
            let cfg = self.config.read().unwrap();
            let found = cfg.providers.get(provider_id).cloned();
            if let Some(ref p) = found {
                if !p.enabled {
                    return Err(WorkflowError::ProviderUnavailable(format!(
                        "Provider '{provider_id}' is currently disabled."
                    )));
                }
            }
            found
        };
        let backend = {
            let reg = self.registry.read().unwrap();
            reg.get(provider_id).ok_or_else(|| {
                WorkflowError::ProviderUnavailable(format!(
                    "Provider '{provider_id}' is not registered in BackendRegistry."
                ))
            })?
        };
        let transport_kind = pcfg
            .as_ref()
            .map(|p| p.transport.clone())
            .unwrap_or_else(|| provider_id.to_string());
        Ok((backend, transport_kind, pcfg))
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_driver(
        &self,
        initial_run: WorkflowRunRecord,
        def: WorkflowDefinition,
        workspace_root: PathBuf,
        base_provider: String,
        base_model: String,
        default_effort: Option<String>,
        initial_feedback: StepFeedback,
    ) -> Result<(), WorkflowError> {
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let done = Arc::new(Notify::new());

        {
            let mut map = self.active_runs.lock().unwrap();
            if map.contains_key(&initial_run.session_id) {
                return Err(WorkflowError::SessionBusy(format!(
                    "Session '{}' already has an active workflow driver.",
                    initial_run.session_id
                )));
            }
            map.insert(
                initial_run.session_id.clone(),
                ActiveRunEntry {
                    run_id: initial_run.id.clone(),
                    cancel_tx,
                    done: done.clone(),
                },
            );
        }

        let guard = ActiveRunGuard {
            active_runs: self.active_runs.clone(),
            session_id: initial_run.session_id.clone(),
            run_id: initial_run.id.clone(),
            done,
        };

        let db = self.db.clone();
        let turns = self.turns.clone();
        let config = self.config.clone();
        let registry = self.registry.clone();
        let home_dir = self.home_dir.clone();
        let sink = self.sink.clone();

        tokio::spawn(async move {
            let _guard = guard;
            let run_id = initial_run.id.clone();
            let session_id = initial_run.session_id.clone();
            let mut step_idx = initial_run.current_step_idx;
            let mut pending_feedback = initial_feedback;

            while step_idx < def.steps.len() {
                if *cancel_rx.borrow() {
                    if let Ok(Some(aborted)) = db.abort_workflow_run_in_db(&run_id, None) {
                        sink.on_workflow_event(WorkflowEvent::RunUpdated { run: aborted });
                    }
                    return;
                }

                let _ = db.set_workflow_run_state(&run_id, "running", step_idx, None, None);
                let step = &def.steps[step_idx];

                match step {
                    WorkflowStepDef::Gate {
                        id,
                        title,
                        revise_to,
                        ..
                    } => {
                        let attempt = db.count_step_attempts(&run_id, id).unwrap_or(0) + 1;
                        let Ok(gate_rec) = db.create_workflow_step_run(
                            &run_id,
                            &session_id,
                            step_idx,
                            id,
                            title,
                            "gate",
                            attempt,
                            false,
                            Some(revise_to.as_str()),
                            "awaiting_decision",
                            None,
                            None,
                            None,
                        ) else {
                            return;
                        };
                        let _ = db.set_workflow_run_state(
                            &run_id,
                            "awaiting_decision",
                            step_idx,
                            None,
                            None,
                        );
                        if let Ok(Some(parked)) = db.get_workflow_run(&run_id) {
                            sink.on_workflow_event(WorkflowEvent::GateAwaitingDecision {
                                run: parked,
                                gate: gate_rec,
                            });
                        }
                        // Park cleanly in SQLite; `decide_gate` spawns the next segment.
                        return;
                    }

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
                        verify: _,
                        network,
                    } => {
                        let attempt = db.count_step_attempts(&run_id, id).unwrap_or(0) + 1;
                        let eff_provider = provider
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(&base_provider)
                            .to_string();
                        let eff_model = model
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(&base_model)
                            .to_string();

                        let backend_and_transport = {
                            let pcfg = config.read().unwrap().providers.get(&eff_provider).cloned();
                            if pcfg.as_ref().is_some_and(|p| !p.enabled) {
                                None
                            } else {
                                let b = registry.read().unwrap().get(&eff_provider);
                                b.map(|backend| {
                                    let transport = pcfg
                                        .as_ref()
                                        .map(|p| p.transport.clone())
                                        .unwrap_or_else(|| eff_provider.clone());
                                    let effort = default_effort.clone().or_else(|| {
                                        pcfg.and_then(|p| p.default_effort)
                                    });
                                    (backend, transport, effort)
                                })
                            }
                        };

                        let Some((backend, transport_kind, effort)) = backend_and_transport else {
                            let _ = db.set_workflow_run_state(
                                &run_id,
                                "interrupted",
                                step_idx,
                                None,
                                None,
                            );
                            if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                            }
                            return;
                        };

                        let Ok(Some(current_run)) = db.get_workflow_run(&run_id) else {
                            return;
                        };

                        let Ok(mut step_rec) = db.create_workflow_step_run(
                            &run_id,
                            &session_id,
                            step_idx,
                            id,
                            title,
                            "skill",
                            attempt,
                            false,
                            None,
                            "running",
                            None,
                            None,
                            None,
                        ) else {
                            return;
                        };

                        let feedback = std::mem::replace(&mut pending_feedback, StepFeedback::None);
                        let skill_dirs = config.read().unwrap().skill_dirs.clone();
                        let mut turn_input = build_skill_turn_input(
                            &db,
                            &home_dir,
                            &workspace_root,
                            &skill_dirs,
                            &current_run,
                            &def,
                            id,
                            title,
                            skill.as_deref(),
                            prompt,
                            *sandbox,
                            *fresh_context,
                            *captures_plan,
                            *include_diff,
                            attempt,
                            &eff_provider,
                            &transport_kind,
                            &eff_model,
                            effort,
                            &feedback,
                        )
                        .await;
                        turn_input.network_access =
                            *network && *sandbox == SandboxPolicy::WorkspaceWrite;

                        let warns_unsandboxed_readonly = *sandbox == SandboxPolicy::ReadOnly
                            && !backend.capabilities().supports_readonly_sandbox;

                        let mut started = match turns.start_turn(backend, turn_input) {
                            Ok(s) => s,
                            Err(_) => {
                                let _ = db.finish_workflow_step_skill(&step_rec.id, "failed", None);
                                let _ = db.set_workflow_run_state(
                                    &run_id,
                                    "interrupted",
                                    step_idx,
                                    None,
                                    None,
                                );
                                if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                    sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                                }
                                return;
                            }
                        };

                        let _ = db.attach_workflow_step_messages(
                            &step_rec.id,
                            &started.user_message.id,
                            &started.assistant_message.id,
                        );
                        step_rec.user_message_id = Some(started.user_message.id.clone());
                        step_rec.assistant_message_id = Some(started.assistant_message.id.clone());

                        // Strictly emit StepTurnStarted BEFORE forwarding streaming turn events
                        // so UI listeners register the placeholder messages before deltas arrive.
                        if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                            sink.on_workflow_event(WorkflowEvent::StepTurnStarted {
                                run: r,
                                step: step_rec.clone(),
                                session_title: started.session_title.clone(),
                                user_message: started.user_message.clone(),
                                assistant_message: started.assistant_message.clone(),
                            });
                        }

                        if warns_unsandboxed_readonly {
                            sink.on_turn_event(TurnEventEnvelope {
                                session_id: session_id.clone(),
                                message_id: started.assistant_message.id.clone(),
                                event: TurnEvent::Warning {
                                    code: "sandbox_not_enforced".into(),
                                    message: format!(
                                        "Provider '{}' ({}) does not enforce read_only sandboxing; review any workspace changes carefully.",
                                        eff_provider, transport_kind
                                    ),
                                },
                            });
                        }

                        let sink_for_events = sink.clone();
                        let events_forwarder = tokio::spawn(async move {
                            while let Some(env) = started.events.recv().await {
                                sink_for_events.on_turn_event(env);
                            }
                        });

                        let outcome = tokio::select! {
                            res = &mut started.completion => res.ok(),
                            _ = wait_cancelled(&mut cancel_rx) => {
                                turns.cancel_session(&session_id);
                                started.completion.await.ok()
                            }
                        };
                        let _ = events_forwarder.await;

                        if *cancel_rx.borrow() {
                            if let Ok(Some(aborted)) = db.abort_workflow_run_in_db(&run_id, None) {
                                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: aborted });
                            }
                            return;
                        }

                        let Some(outcome) = outcome else {
                            let _ = db.finish_workflow_step_skill(&step_rec.id, "failed", None);
                            let _ = db.set_workflow_run_state(
                                &run_id,
                                "interrupted",
                                step_idx,
                                None,
                                None,
                            );
                            if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                            }
                            return;
                        };

                        match outcome.status {
                            TurnFinalStatus::Completed => {
                                let _ = db.finish_workflow_step_skill(
                                    &step_rec.id,
                                    "completed",
                                    outcome.provider_session_id.as_deref(),
                                );
                                step_idx += 1;
                            }
                            TurnFinalStatus::Cancelled => {
                                if let Ok(Some(aborted)) =
                                    db.abort_workflow_run_in_db(&run_id, None)
                                {
                                    sink.on_workflow_event(WorkflowEvent::RunUpdated {
                                        run: aborted,
                                    });
                                }
                                return;
                            }
                            TurnFinalStatus::Failed => {
                                let _ = db.finish_workflow_step_skill(
                                    &step_rec.id,
                                    "failed",
                                    outcome.provider_session_id.as_deref(),
                                );
                                let _ = db.set_workflow_run_state(
                                    &run_id,
                                    "interrupted",
                                    step_idx,
                                    None,
                                    None,
                                );
                                if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                    sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                                }
                                return;
                            }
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
                        let attempt = db.count_step_attempts(&run_id, id).unwrap_or(0) + 1;
                        if *skipped {
                            let Ok(skip_rec) = db.create_workflow_step_run(
                                &run_id,
                                &session_id,
                                step_idx,
                                id,
                                title,
                                "check",
                                attempt,
                                false,
                                Some(fix_step.as_str()),
                                "skipped",
                                Some(command.as_str()),
                                None,
                                Some("Skipped by user for this run."),
                            ) else {
                                return;
                            };
                            let _ = db.finish_workflow_step_check(
                                &skip_rec.id,
                                "skipped",
                                None,
                                "Skipped by user for this run.",
                            );
                            if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                let updated_step = r
                                    .steps
                                    .iter()
                                    .find(|s| s.id == skip_rec.id)
                                    .cloned()
                                    .unwrap_or(skip_rec);
                                sink.on_workflow_event(WorkflowEvent::CheckCompleted {
                                    run: r,
                                    step: updated_step,
                                });
                            }
                            step_idx += 1;
                            continue;
                        }
                        let Ok(check_rec) = db.create_workflow_step_run(
                            &run_id,
                            &session_id,
                            step_idx,
                            id,
                            title,
                            "check",
                            attempt,
                            false,
                            Some(fix_step.as_str()),
                            "running",
                            Some(command.as_str()),
                            None,
                            None,
                        ) else {
                            return;
                        };

                        if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                            sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                        }

                        let check_res = run_shell_check(
                            &workspace_root,
                            command,
                            Duration::from_secs(*timeout_secs),
                            &mut cancel_rx,
                        )
                        .await;

                        if check_res.cancelled || *cancel_rx.borrow() {
                            if let Ok(Some(aborted)) = db.abort_workflow_run_in_db(&run_id, None) {
                                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: aborted });
                            }
                            return;
                        }

                        if check_res.exit_code == Some(0) {
                            let _ = db.finish_workflow_step_check(
                                &check_rec.id,
                                "completed",
                                Some(0),
                                &check_res.output,
                            );
                            if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                let updated_step = r
                                    .steps
                                    .iter()
                                    .find(|s| s.id == check_rec.id)
                                    .cloned()
                                    .unwrap_or(check_rec);
                                sink.on_workflow_event(WorkflowEvent::CheckCompleted {
                                    run: r,
                                    step: updated_step,
                                });
                            }
                            step_idx += 1;
                        } else {
                            let _ = db.finish_workflow_step_check(
                                &check_rec.id,
                                "failed",
                                check_res.exit_code,
                                &check_res.output,
                            );

                            let Ok(Some(run_after_fail)) = db.get_workflow_run(&run_id) else {
                                return;
                            };
                            let updated_step = run_after_fail
                                .steps
                                .iter()
                                .find(|s| s.id == check_rec.id)
                                .cloned()
                                .unwrap_or(check_rec);
                            sink.on_workflow_event(WorkflowEvent::CheckCompleted {
                                run: run_after_fail.clone(),
                                step: updated_step,
                            });

                            let failed_since_gate =
                                count_failed_checks_since_last_gate(&run_after_fail, id);

                            if failed_since_gate <= *max_auto_fix_attempts {
                                let Some(fix_idx) =
                                    def.steps.iter().position(|s| s.id() == fix_step)
                                else {
                                    return;
                                };
                                pending_feedback = StepFeedback::AutoFixCheck {
                                    check_title: title.clone(),
                                    command: command.clone(),
                                    exit_code: check_res.exit_code,
                                    output: check_res.output,
                                };
                                step_idx = fix_idx;
                            } else {
                                // Auto-fix budget exhausted: pause at an explicit escalation gate.
                                let esc_title = format!("Escalation: {title} failed");
                                let Ok(esc_gate) = db.create_workflow_step_run(
                                    &run_id,
                                    &session_id,
                                    step_idx,
                                    &format!("{id}_escalation"),
                                    &esc_title,
                                    "gate",
                                    attempt,
                                    true,
                                    Some(fix_step.as_str()),
                                    "awaiting_decision",
                                    Some(command.as_str()),
                                    check_res.exit_code,
                                    Some(check_res.output.as_str()),
                                ) else {
                                    return;
                                };
                                let _ = db.set_workflow_run_state(
                                    &run_id,
                                    "awaiting_decision",
                                    step_idx,
                                    None,
                                    None,
                                );
                                if let Ok(Some(parked)) = db.get_workflow_run(&run_id) {
                                    sink.on_workflow_event(WorkflowEvent::GateAwaitingDecision {
                                        run: parked,
                                        gate: esc_gate,
                                    });
                                }
                                return;
                            }
                        }
                    }
                }
            }

            // Completed all steps!
            let now = now_iso();
            let _ = db.set_workflow_run_state(
                &run_id,
                "completed",
                def.steps.len(),
                None,
                Some(&now),
            );
            if let Ok(Some(completed)) = db.get_workflow_run(&run_id) {
                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: completed });
            }
        });

        Ok(())
    }
}

fn count_failed_checks_since_last_gate(run: &WorkflowRunRecord, check_step_id: &str) -> u32 {
    let mut count = 0u32;
    for s in run.steps.iter().rev() {
        if s.step_kind == "gate" && s.status == "completed" {
            break;
        }
        if s.step_kind == "check" && s.step_id == check_step_id && s.status == "failed" {
            count += 1;
        }
    }
    count
}

#[allow(clippy::too_many_arguments)]
async fn build_skill_turn_input(
    db: &CockpitDb,
    home_dir: &Path,
    workspace_root: &Path,
    skill_dirs: &[PathBuf],
    run: &WorkflowRunRecord,
    def: &WorkflowDefinition,
    step_id: &str,
    step_title: &str,
    skill_name: Option<&str>,
    fallback_prompt: &str,
    sandbox: SandboxPolicy,
    fresh_context: bool,
    captures_plan: bool,
    include_diff: bool,
    attempt: u32,
    provider_id: &str,
    transport_kind: &str,
    model_id: &str,
    reasoning_effort: Option<String>,
    feedback: &StepFeedback,
) -> TurnInput {
    let skill_body = resolve_skill_markdown(
        workspace_root,
        home_dir,
        skill_dirs,
        skill_name,
        fallback_prompt,
    )
    .unwrap_or_else(|_| fallback_prompt.trim().to_string());
    let repo_doc = read_repo_instructions_fallback(workspace_root);

    let mut seed_sections = Vec::new();
    seed_sections.push(format!(
        "<cockpit_skill step=\"{step_id}\" sandbox=\"{sandbox:?}\">\n{}\n</cockpit_skill>",
        skill_body.trim()
    ));
    if let Some(doc) = repo_doc {
        seed_sections.push(format!(
            "<repository_context>\n{}\n</repository_context>",
            doc.trim()
        ));
    }
    let full_seed = seed_sections.join("\n\n");

    let diff_block = if include_diff {
        collect_workspace_diff_summary(workspace_root).await
    } else {
        None
    };

    // Determine binding strategy:
    // - ReadOnly steps NEVER touch `session_bindings` (`resume_binding = false`).
    //   If `captures_plan && !fresh_context && attempt > 1`, resume the plan step's own
    //   ReadOnly `provider_session_id` via `explicit_provider_session_id`.
    // - WorkspaceWrite steps with `!fresh_context` use `resume_binding = true` so
    //   `implement -> auto-fix -> post-review revise` share one cached write thread.
    let (resume_binding, explicit_remote_id, has_existing_remote) = match sandbox {
        SandboxPolicy::ReadOnly => {
            if !fresh_context && captures_plan && attempt > 1 {
                let prev_sid = db
                    .latest_step_provider_session_id(&run.id, step_id)
                    .ok()
                    .flatten();
                let has_prev = prev_sid.is_some();
                (false, prev_sid, has_prev)
            } else {
                (false, None, false)
            }
        }
        SandboxPolicy::WorkspaceWrite => {
            if fresh_context {
                (false, None, false)
            } else {
                let warm = db
                    .get_active_binding(&run.session_id, provider_id, transport_kind, model_id)
                    .ok()
                    .flatten();
                (true, None, warm.is_some())
            }
        }
    };

    let seed_prefix = if has_existing_remote {
        None
    } else {
        Some(full_seed)
    };

    let mut delta_parts: Vec<String> = Vec::new();

    // Include approved plan on first write step, fresh-context steps, or whenever not yet in thread.
    if !captures_plan {
        if let Some(ref plan_md) = run.approved_plan_md {
            if !has_existing_remote || fresh_context {
                delta_parts.push(format!(
                    "<approved_plan>\n{}\n</approved_plan>",
                    plan_md.trim()
                ));
            }
        }
    }

    match feedback {
        StepFeedback::None => {}
        StepFeedback::HumanRevision {
            note,
            prior_check_output,
        } => {
            if let Some(out) = prior_check_output {
                delta_parts.push(format!(
                    "<prior_check_failure>\n{}\n</prior_check_failure>",
                    out.trim()
                ));
            }
            delta_parts.push(format!(
                "<human_gate_feedback>\n{}\n</human_gate_feedback>",
                note.trim()
            ));
        }
        StepFeedback::AutoFixCheck {
            check_title,
            command,
            exit_code,
            output,
        } => {
            let code_label = exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "timeout/signal".into());
            delta_parts.push(format!(
                "<verification_check_failed title=\"{check_title}\" command=\"{command}\" exit_code=\"{code_label}\">\n{}\n</verification_check_failed>",
                output.trim()
            ));
        }
    }

    if let Some(diff) = diff_block {
        delta_parts.push(format!(
            "<workspace_git_diff>\n{}\n</workspace_git_diff>",
            diff.trim()
        ));
    }

    let context_delta = if delta_parts.is_empty() {
        None
    } else {
        Some(delta_parts.join("\n\n"))
    };

    let skill_tag = skill_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!(" · skill: {s}"))
        .unwrap_or_default();

    let user_text = match feedback {
        StepFeedback::None => {
            format!(
                "[Workflow: {} · {}{}]\nGoal: {}",
                def.title, step_title, skill_tag, run.user_goal
            )
        }
        StepFeedback::HumanRevision { note, .. } => {
            format!(
                "[Workflow: {} · {}{} (Revision #{attempt})]\nGoal: {}\nFeedback: {}",
                def.title, step_title, skill_tag, run.user_goal, note
            )
        }
        StepFeedback::AutoFixCheck {
            check_title,
            command,
            exit_code,
            ..
        } => {
            let code_label = exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "timeout".into());
            format!(
                "[Workflow: {} · {}{} (Auto-Fix #{attempt})]\nCheck '{check_title}' (`{command}`) failed with exit code {code_label}. Diagnose and fix the failure while preserving the approved plan.",
                def.title, step_title, skill_tag
            )
        }
    };

    let mut input = TurnInput::new(
        &run.session_id,
        provider_id,
        transport_kind,
        model_id,
        Mode::Work,
        user_text,
    );
    input.sandbox_policy = Some(sandbox);
    input.reasoning_effort = reasoning_effort;
    input.seed_prefix = seed_prefix;
    input.context_delta = context_delta;
    input.resume_binding = resume_binding;
    input.explicit_provider_session_id = explicit_remote_id;
    input
}

fn resolve_skill_markdown(
    workspace_root: &Path,
    home_dir: &Path,
    skill_dirs: &[PathBuf],
    skill_name: Option<&str>,
    fallback_prompt: &str,
) -> Result<String, String> {
    if let Some(name) = skill_name.map(str::trim).filter(|s| !s.is_empty()) {
        let mut candidates = vec![
            workspace_root
                .join(".agents")
                .join("skills")
                .join(name)
                .join("SKILL.md"),
            home_dir
                .join(".agents")
                .join("skills")
                .join(name)
                .join("SKILL.md"),
        ];
        for dir in skill_dirs {
            candidates.push(dir.join(name).join("SKILL.md"));
            candidates.push(dir.join("skills").join(name).join("SKILL.md"));
        }
        for cand in candidates {
            if let Ok(raw) = std::fs::read_to_string(&cand) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return Ok(trimmed.to_string());
                }
            }
        }
        if !fallback_prompt.trim().is_empty() {
            return Ok(fallback_prompt.trim().to_string());
        }
        return Err(format!(
            "Skill '{name}' not found in workspace .agents/skills, ~/.agents/skills, or configured skill_dirs."
        ));
    }

    let trimmed = fallback_prompt.trim();
    if trimmed.is_empty() {
        return Err("Skill step must specify either `skill` or `prompt`.".into());
    }
    Ok(trimmed.to_string())
}

fn read_repo_instructions_fallback(workspace_root: &Path) -> Option<String> {
    for filename in ["AGENTS.md", "CLAUDE.md", "README.md"] {
        let path = workspace_root.join(filename);
        if let Ok(raw) = std::fs::read_to_string(&path) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let capped = truncate_utf8_prefix(trimmed, MAX_REPO_DOC_BYTES);
                return Some(format!("# {filename}\n{capped}"));
            }
        }
    }
    None
}

async fn collect_workspace_diff_summary(workspace_root: &Path) -> Option<String> {
    let status = run_git_capture(workspace_root, &["status", "--short"]).await;
    let stat = run_git_capture(workspace_root, &["diff", "--stat", "HEAD"]).await;
    let patch = run_git_capture(workspace_root, &["diff", "HEAD"]).await;

    let mut sections = Vec::new();
    if let Some(s) = status.filter(|s| !s.trim().is_empty()) {
        sections.push(format!("## git status --short\n{}", s.trim()));
    }
    if let Some(st) = stat.filter(|s| !s.trim().is_empty()) {
        sections.push(format!("## git diff --stat HEAD\n{}", st.trim()));
    }
    if let Some(p) = patch.filter(|s| !s.trim().is_empty()) {
        let capped = truncate_utf8_prefix(p.trim(), MAX_DIFF_PATCH_BYTES);
        sections.push(format!("## git diff HEAD (capped to 8KB)\n{capped}"));
    }

    if sections.is_empty() {
        Some("Working tree has no uncommitted git diff against HEAD.".into())
    } else {
        Some(sections.join("\n\n"))
    }
}

async fn run_git_capture(workspace_root: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(workspace_root)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = tokio::time::timeout(Duration::from_secs(5), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

struct ShellCheckResult {
    exit_code: Option<i32>,
    output: String,
    cancelled: bool,
}

async fn run_shell_check(
    workspace_root: &Path,
    command: &str,
    timeout: Duration,
    cancel_rx: &mut watch::Receiver<bool>,
) -> ShellCheckResult {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd.exe");
        c.arg("/D").arg("/S").arg("/C").arg(command);
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        c.creation_flags(CREATE_NO_WINDOW);
        c
    };

    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        #[cfg(unix)]
        {
            // Isolate check subprocesses in their own process group so timeouts/aborts
            // terminate spawned test binaries as well as the shell wrapper.
            c.process_group(0);
        }
        c
    };

    cmd.current_dir(workspace_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return ShellCheckResult {
                exit_code: Some(-1),
                output: format!("Failed to spawn check command '{command}': {err}"),
                cancelled: false,
            };
        }
    };

    let child_pid = child.id();
    let stdout_task = child.stdout.take().map(|mut out| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf).await;
            buf
        })
    });
    let stderr_task = child.stderr.take().map(|mut err| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = err.read_to_end(&mut buf).await;
            buf
        })
    });

    enum WaitOutcome {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let wait_outcome = tokio::select! {
        status = child.wait() => WaitOutcome::Exited(status),
        _ = tokio::time::sleep(timeout) => WaitOutcome::TimedOut,
        _ = wait_cancelled(cancel_rx) => WaitOutcome::Cancelled,
    };

    match wait_outcome {
        WaitOutcome::Cancelled => {
            kill_process_tree(&mut child, child_pid).await;
            ShellCheckResult {
                exit_code: None,
                output: "Check cancelled.".into(),
                cancelled: true,
            }
        }
        WaitOutcome::TimedOut => {
            kill_process_tree(&mut child, child_pid).await;
            let combined = join_check_streams(stdout_task, stderr_task).await;
            let body = tail_biased_truncate(
                &combined,
                MAX_CHECK_OUTPUT_HEAD_BYTES,
                MAX_CHECK_OUTPUT_TAIL_BYTES,
            );
            ShellCheckResult {
                exit_code: None,
                output: format!(
                    "[Check timed out after {}s]\n{}",
                    timeout.as_secs(),
                    body
                ),
                cancelled: false,
            }
        }
        WaitOutcome::Exited(status_res) => {
            let code = status_res.ok().and_then(|s| s.code()).or(Some(-1));
            let combined = join_check_streams(stdout_task, stderr_task).await;
            let output = tail_biased_truncate(
                &combined,
                MAX_CHECK_OUTPUT_HEAD_BYTES,
                MAX_CHECK_OUTPUT_TAIL_BYTES,
            );
            ShellCheckResult {
                exit_code: code,
                output,
                cancelled: false,
            }
        }
    }
}

async fn join_check_streams(
    stdout_task: Option<tokio::task::JoinHandle<Vec<u8>>>,
    stderr_task: Option<tokio::task::JoinHandle<Vec<u8>>>,
) -> String {
    let stdout_bytes = match stdout_task {
        Some(h) => tokio::time::timeout(Duration::from_millis(500), h)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let stderr_bytes = match stderr_task {
        Some(h) => tokio::time::timeout(Duration::from_millis(500), h)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(),
        None => Vec::new(),
    };

    let out_str = String::from_utf8_lossy(&stdout_bytes);
    let err_str = String::from_utf8_lossy(&stderr_bytes);
    match (out_str.trim().is_empty(), err_str.trim().is_empty()) {
        (true, true) => "(no output)".into(),
        (false, true) => out_str.into_owned(),
        (true, false) => err_str.into_owned(),
        (false, false) => format!("{}\n--- stderr ---\n{}", out_str.trim_end(), err_str.trim_end()),
    }
}

pub fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n...[truncated]...", &s[..end])
}

/// Preserves both the leading context (`head_bytes`) and the trailing failure summary (`tail_bytes`).
pub fn tail_biased_truncate(s: &str, head_bytes: usize, tail_bytes: usize) -> String {
    let max_total = head_bytes.saturating_add(tail_bytes);
    if s.len() <= max_total {
        return s.to_string();
    }
    let mut head_end = head_bytes.min(s.len());
    while head_end > 0 && !s.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = s.len().saturating_sub(tail_bytes);
    while tail_start < s.len() && !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if head_end >= tail_start {
        return s.to_string();
    }
    let omitted = tail_start - head_end;
    format!(
        "{}\n\n...[omitted {omitted} bytes]...\n\n{}",
        &s[..head_end],
        &s[tail_start..]
    )
}

async fn wait_cancelled(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    while cancel_rx.changed().await.is_ok() {
        if *cancel_rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        store::new_id, Backend, BackendCapabilities, BackendFuture, BackendHealth, ModelSpec,
        ProviderId, TurnEvent, TurnHandle, TurnRequest, UsageGranularity,
    };

    type TurnScript =
        Box<dyn Fn(usize, TurnRequest) -> BackendFuture<'static, TurnHandle> + Send + Sync>;

    struct ScriptedBackend {
        id: ProviderId,
        supports_readonly_sandbox: bool,
        requests: Arc<Mutex<Vec<TurnRequest>>>,
        script: TurnScript,
    }

    impl ScriptedBackend {
        fn new<F>(id: &str, f: F) -> (Arc<Self>, Arc<Mutex<Vec<TurnRequest>>>)
        where
            F: Fn(usize, TurnRequest) -> BackendFuture<'static, TurnHandle> + Send + Sync + 'static,
        {
            Self::with_readonly_sandbox(id, true, f)
        }

        fn with_readonly_sandbox<F>(
            id: &str,
            supports_readonly_sandbox: bool,
            f: F,
        ) -> (Arc<Self>, Arc<Mutex<Vec<TurnRequest>>>)
        where
            F: Fn(usize, TurnRequest) -> BackendFuture<'static, TurnHandle> + Send + Sync + 'static,
        {
            let requests = Arc::new(Mutex::new(Vec::new()));
            let backend = Arc::new(Self {
                id: ProviderId(id.to_string()),
                supports_readonly_sandbox,
                requests: requests.clone(),
                script: Box::new(f),
            });
            (backend, requests)
        }
    }

    impl Backend for ScriptedBackend {
        fn id(&self) -> ProviderId {
            self.id.clone()
        }

        fn capabilities(&self) -> BackendCapabilities {
            BackendCapabilities {
                supports_resume: true,
                supports_streaming: true,
                supports_native_tools: true,
                supports_mcp_injection: false,
                supports_attachments: true,
                supports_tool_disable: true,
                supports_readonly_sandbox: self.supports_readonly_sandbox,
                usage_granularity: UsageGranularity::ExactTokens,
            }
        }

        fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
            Box::pin(async move {
                Ok(BackendHealth {
                    reachable: true,
                    authenticated: Some(true),
                    version: Some("mock-1.0".into()),
                    message: None,
                })
            })
        }

        fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
            Box::pin(async move { Ok(Vec::new()) })
        }

        fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
            let idx = {
                let mut guard = self.requests.lock().unwrap();
                let i = guard.len();
                guard.push(req.clone());
                i
            };
            (self.script)(idx, req)
        }

        fn close_session<'a>(&'a self, _provider_session_id: &'a str) -> BackendFuture<'a, ()> {
            Box::pin(async move { Ok(()) })
        }
    }

    struct RecordingSink {
        workflow_events: Mutex<Vec<WorkflowEvent>>,
        turn_events: Mutex<Vec<TurnEventEnvelope>>,
        notify: Notify,
    }

    impl RecordingSink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                workflow_events: Mutex::new(Vec::new()),
                turn_events: Mutex::new(Vec::new()),
                notify: Notify::new(),
            })
        }
    }

    impl WorkflowEventSink for RecordingSink {
        fn on_workflow_event(&self, event: WorkflowEvent) {
            self.workflow_events.lock().unwrap().push(event);
            self.notify.notify_waiters();
        }
        fn on_turn_event(&self, envelope: TurnEventEnvelope) {
            self.turn_events.lock().unwrap().push(envelope);
        }
    }

    async fn wait_for_run_status(
        db: &CockpitDb,
        sink: &RecordingSink,
        run_id: &str,
        expected: &str,
    ) -> WorkflowRunRecord {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let notified = sink.notify.notified();
            if let Some(run) = db.get_workflow_run(run_id).unwrap() {
                if run.status == expected {
                    return run;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                let cur = db.get_workflow_run(run_id).unwrap();
                panic!("Timed out waiting for run '{run_id}' to reach '{expected}', got: {cur:?}");
            }
            let _ = tokio::time::timeout(Duration::from_millis(50), notified).await;
        }
    }

    const TEST_FEATURE_DELIVERY_TOML: &str = r#"
id = "feature-delivery"
title = "Feature Delivery"
description = "Test pipeline"

[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
skill = "plan"
sandbox = "read_only"
fresh_context = false
captures_plan = true

[[steps]]
kind = "gate"
id = "approve_plan"
title = "Approve Plan"
revise_to = "plan"

[[steps]]
kind = "skill"
id = "implement"
title = "Implement"
skill = "implement"
sandbox = "workspace_write"
fresh_context = false

[[steps]]
kind = "check"
id = "test"
title = "Run Check"
command = "auto"
timeout_secs = 300
max_auto_fix_attempts = 1
fix_step = "implement"

[[steps]]
kind = "skill"
id = "review"
title = "Review"
skill = "review"
sandbox = "read_only"
fresh_context = true
include_diff = true

[[steps]]
kind = "gate"
id = "approve_ship"
title = "Approve Ship"
revise_to = "implement"

[[steps]]
kind = "skill"
id = "pr_description"
title = "PR Description"
skill = "pr-description"
sandbox = "read_only"
fresh_context = true
include_diff = true
"#;

    const TEST_QUICK_CHANGE_TOML: &str = r#"
id = "quick-change"
title = "Quick Change"
description = "Short test pipeline"

[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
skill = "plan"
sandbox = "read_only"
fresh_context = false
captures_plan = true

[[steps]]
kind = "gate"
id = "approve_plan"
title = "Approve Plan"
revise_to = "plan"

[[steps]]
kind = "skill"
id = "implement"
title = "Implement"
skill = "implement"
sandbox = "workspace_write"
fresh_context = false

[[steps]]
kind = "gate"
id = "approve_result"
title = "Approve Result"
revise_to = "implement"
"#;

    fn write_test_skills(dir: &Path) {
        for (name, desc, body) in [
            ("plan", "Draft a read-only plan.", "Draft a plan without editing files."),
            ("implement", "Apply approved edits.", "Implement the approved plan."),
            ("review", "Audit the diff.", "Review the workspace diff."),
            ("pr-description", "Write PR summary.", "Draft a PR description only."),
        ] {
            let sdir = dir.join(name);
            std::fs::create_dir_all(&sdir).unwrap();
            std::fs::write(
                sdir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: \"{desc}\"\n---\n\n{body}\n"),
            )
            .unwrap();
        }
    }

    fn setup_harness(
        backend: Arc<dyn Backend>,
    ) -> (
        Arc<CockpitDb>,
        Arc<TurnExecutor>,
        PipelineRunner,
        Arc<RecordingSink>,
        PathBuf,
        String,
    ) {
        let db = Arc::new(CockpitDb::open_in_memory().unwrap());
        let turns = Arc::new(TurnExecutor::new(db.clone()));
        let mut reg = BackendRegistry::new();
        reg.register(backend);
        let reg = Arc::new(RwLock::new(reg));

        let tmp_root = std::env::temp_dir().join(format!("cockpit-wf-test-{}", new_id()));
        let tmp_ws = tmp_root.join("ws");
        let tmp_wf_dir = tmp_root.join("workflows");
        let tmp_skill_dir = tmp_root.join("external-skills");
        std::fs::create_dir_all(&tmp_ws).unwrap();
        std::fs::create_dir_all(&tmp_wf_dir).unwrap();
        std::fs::create_dir_all(&tmp_skill_dir).unwrap();
        std::fs::write(tmp_ws.join("AGENTS.md"), "Always keep functions small.").unwrap();
        std::fs::write(
            tmp_wf_dir.join("feature-delivery.toml"),
            TEST_FEATURE_DELIVERY_TOML,
        )
        .unwrap();
        std::fs::write(tmp_wf_dir.join("quick-change.toml"), TEST_QUICK_CHANGE_TOML).unwrap();
        write_test_skills(&tmp_skill_dir);

        let mut base_cfg = Config::default_providers();
        base_cfg.skill_dirs.push(tmp_skill_dir);
        let cfg = Arc::new(RwLock::new(base_cfg));

        let ws = db
            .upsert_workspace(
                "demo",
                &tmp_ws.display().to_string(),
                Some("codex"),
                Some("gpt-5.3-codex"),
            )
            .unwrap();
        let sess = db
            .create_session(
                Some(&ws.id),
                Mode::Work,
                "Work session",
                Some("codex"),
                Some("gpt-5.3-codex"),
            )
            .unwrap();

        let sink = RecordingSink::new();
        let runner = PipelineRunner::new(
            db.clone(),
            turns.clone(),
            cfg,
            reg,
            tmp_root.clone(),
            Some(tmp_wf_dir),
        )
        .with_event_sink(sink.clone());

        (db, turns, runner, sink, tmp_ws, sess.id)
    }

    #[test]
    fn user_workflows_and_skill_discovery_respect_precedence_without_concatenation() {
        assert!(load_workflows(None).is_empty());

        let root = std::env::temp_dir().join(format!("cockpit-skill-disc-{}", new_id()));
        let ws = root.join("ws");
        let home = root.join("home");
        let ext = root.join("ext-skills");
        let wf_dir = root.join("workflows");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ext).unwrap();
        std::fs::create_dir_all(&wf_dir).unwrap();

        // Configured external skill
        std::fs::create_dir_all(ext.join("review")).unwrap();
        std::fs::write(
            ext.join("review/SKILL.md"),
            "---\nname: review\ndescription: \"External review\"\n---\n\nExternal body",
        )
        .unwrap();
        std::fs::create_dir_all(ext.join("plan")).unwrap();
        std::fs::write(
            ext.join("plan/SKILL.md"),
            "---\nname: plan\ndescription: \"External plan\"\n---\n\nExternal plan body",
        )
        .unwrap();

        // Workspace override for `plan` must beat configured `ext`
        std::fs::create_dir_all(ws.join(".agents/skills/plan")).unwrap();
        std::fs::write(
            ws.join(".agents/skills/plan/SKILL.md"),
            "---\nname: plan\ndescription: Workspace plan\n---\n\nWorkspace plan body",
        )
        .unwrap();

        let discovered = discover_skills(Some(&ws), &home, &[ext.clone()]);
        assert_eq!(discovered.len(), 2);
        let plan_skill = discovered.iter().find(|s| s.name == "plan").unwrap();
        assert_eq!(plan_skill.source, "workspace");
        assert_eq!(plan_skill.description, "Workspace plan");
        let review_skill = discovered.iter().find(|s| s.name == "review").unwrap();
        assert_eq!(review_skill.source, "configured");
        assert_eq!(review_skill.description, "External review");

        // Resolved SKILL.md replaces fallback prompt completely (no concatenation).
        let body = resolve_skill_markdown(&ws, &home, &[ext.clone()], Some("plan"), "IGNORED").unwrap();
        assert!(body.contains("Workspace plan body"));
        assert!(!body.contains("IGNORED"));

        // Missing skill with no fallback prompt errors cleanly.
        assert!(resolve_skill_markdown(&ws, &home, &[ext], Some("nonexistent"), "").is_err());

        std::fs::write(wf_dir.join("quick.toml"), TEST_QUICK_CHANGE_TOML).unwrap();
        let loaded = load_workflows(Some(&wf_dir));
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].0.id, "quick-change");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn provider_switch_without_fresh_context_is_rejected() {
        let bad = WorkflowDefinition::parse_toml(
            r#"
id = "bad-switch"
title = "Bad Switch"
[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
sandbox = "read_only"
provider = "codex"
prompt = "plan"
[[steps]]
kind = "skill"
id = "review"
title = "Review"
sandbox = "read_only"
provider = "opencode"
fresh_context = false
prompt = "review"
"#,
        )
        .unwrap();
        let err = bad.validate(Some("codex")).unwrap_err();
        assert!(err.contains("fresh_context = true"), "got: {err}");

        let ok = WorkflowDefinition::parse_toml(
            r#"
id = "ok-switch"
title = "OK Switch"
[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
sandbox = "read_only"
provider = "codex"
prompt = "plan"
[[steps]]
kind = "skill"
id = "review"
title = "Review"
sandbox = "read_only"
provider = "opencode"
fresh_context = true
prompt = "review"
"#,
        )
        .unwrap();
        assert!(ok.validate(Some("codex")).is_ok());
    }

    #[tokio::test]
    async fn happy_path_feature_delivery_enforces_gates_sandboxes_and_binding_isolation() {
        let (backend, requests) = ScriptedBackend::new("codex", |idx, _req| {
            Box::pin(async move {
                let (handle, tx, _cancel) = TurnHandle::channel(8);
                let (remote_id, reply) = match idx {
                    0 => ("plan_ro_sid", "1. Edit lib.rs\n2. Run cargo test"),
                    1 => ("write_driver_sid", "Implemented lib.rs changes."),
                    2 => ("review_ro_sid", "LGTM — no bugs found."),
                    _ => ("pr_ro_sid", "## Summary\nReady to ship."),
                };
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::SessionBound {
                            provider_session_id: remote_id.into(),
                        })
                        .await;
                    let _ = tx.send(TurnEvent::TextDelta { text: reply.into() }).await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

        let run = runner
            .start_run(StartWorkflowRequest {
                session_id: session_id.clone(),
                workflow_id: "feature-delivery".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Add workflow support".into(),
                reasoning_effort: Some("high".into()),
                check_commands: HashMap::from([("test".into(), "exit 0".into())]),
                ..Default::default()
            })
            .unwrap();

        // Pauses at Gate 1 (Approve Plan).
        let at_gate1 = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
        assert_eq!(at_gate1.current_step_idx, 1);
        assert!(db.has_blocking_workflow_run(&session_id).unwrap());

        // Plan step must NOT have written to session_bindings.
        assert!(db
            .get_active_binding(&session_id, "codex", "codex_cli", "gpt-5.3-codex")
            .unwrap()
            .is_none());

        // Approve Gate 1 -> runs implement, check(0), review -> pauses at Gate 2 (Approve Ship).
        runner
            .decide_gate(&run.id, GateDecision::Approve { note: None })
            .unwrap();

        let at_gate2 = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
        assert_eq!(at_gate2.current_step_idx, 5);
        assert_eq!(
            at_gate2.approved_plan_md.as_deref(),
            Some("1. Edit lib.rs\n2. Run cargo test")
        );

        // Session's active binding must still be the WorkspaceWrite `implement` binding,
        // NOT overwritten by the fresh-context `review` step!
        let binding = db
            .get_active_binding(&session_id, "codex", "codex_cli", "gpt-5.3-codex")
            .unwrap()
            .unwrap();
        assert_eq!(binding.provider_session_id, "write_driver_sid");

        // Approve Gate 2 -> runs pr_description -> completes!
        runner
            .decide_gate(&run.id, GateDecision::Approve { note: None })
            .unwrap();

        let finished = wait_for_run_status(&db, &sink, &run.id, "completed").await;
        assert_eq!(finished.steps.len(), 7);
        assert!(!db.has_blocking_workflow_run(&session_id).unwrap());

        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 4);
        assert_eq!(reqs[0].sandbox_policy, Some(SandboxPolicy::ReadOnly));
        assert_eq!(reqs[0].workspace_root.as_ref(), Some(&tmp_ws));
        assert_eq!(reqs[1].sandbox_policy, Some(SandboxPolicy::WorkspaceWrite));
        assert!(reqs[1]
            .context_delta
            .as_deref()
            .unwrap()
            .contains("1. Edit lib.rs"));
        assert_eq!(reqs[2].sandbox_policy, Some(SandboxPolicy::ReadOnly));
        assert_eq!(reqs[2].provider_session_id, None);
        assert_eq!(reqs[3].sandbox_policy, Some(SandboxPolicy::ReadOnly));
        assert_eq!(reqs[3].provider_session_id, None);

        // Verify StepTurnStarted was emitted for all 4 skill steps.
        let wf_events = sink.workflow_events.lock().unwrap();
        let step_starts = wf_events
            .iter()
            .filter(|e| matches!(e, WorkflowEvent::StepTurnStarted { .. }))
            .count();
        assert_eq!(step_starts, 4);

        let _ = std::fs::remove_dir_all(&tmp_ws);
    }

    #[tokio::test]
    async fn gate_revise_resumes_plan_readonly_thread_and_gate2_revise_resumes_write_binding() {
        let (backend, requests) = ScriptedBackend::new("codex", |idx, _req| {
            Box::pin(async move {
                let (handle, tx, _cancel) = TurnHandle::channel(8);
                let (remote_id, reply) = match idx {
                    0 => ("plan_ro_1", "Draft plan v1"),
                    1 => ("plan_ro_1", "Revised plan v2"),
                    2 => ("write_sid_1", "Impl v1"),
                    3 => ("review_sid_1", "Needs null check"),
                    4 => ("write_sid_1", "Impl v2 with null check"),
                    5 => ("review_sid_2", "LGTM now"),
                    _ => ("pr_sid", "PR ready"),
                };
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::SessionBound {
                            provider_session_id: remote_id.into(),
                        })
                        .await;
                    let _ = tx.send(TurnEvent::TextDelta { text: reply.into() }).await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

        let run = runner
            .start_run(StartWorkflowRequest {
                session_id: session_id.clone(),
                workflow_id: "feature-delivery".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Add parser".into(),
                check_commands: HashMap::from([("test".into(), "exit 0".into())]),
                ..Default::default()
            })
            .unwrap();

        wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;

        // Revise at Gate 1 -> re-runs `plan` on `plan_ro_1`.
        runner
            .decide_gate(
                &run.id,
                GateDecision::Revise {
                    note: "Split into two functions".into(),
                },
            )
            .unwrap();

        wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;

        // Approve revised plan -> runs implement (idx 2), check, review (idx 3) -> Gate 2.
        runner
            .decide_gate(&run.id, GateDecision::Approve { note: None })
            .unwrap();
        let at_gate2 = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
        assert_eq!(at_gate2.approved_plan_md.as_deref(), Some("Revised plan v2"));

        // Revise at Gate 2 -> jumps back to `implement` resuming `write_sid_1`!
        runner
            .decide_gate(
                &run.id,
                GateDecision::Revise {
                    note: "Add the null check flagged in review".into(),
                },
            )
            .unwrap();
        wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;

        // Abort at Gate 2.
        let aborted = runner
            .decide_gate(
                &run.id,
                GateDecision::Abort {
                    note: Some("Stopping here".into()),
                },
            )
            .unwrap();
        assert_eq!(aborted.status, "aborted");

        let reqs = requests.lock().unwrap();
        // reqs[1] is Plan Revision #2 -> resumed `plan_ro_1` in ReadOnly mode!
        assert_eq!(reqs[1].provider_session_id.as_deref(), Some("plan_ro_1"));
        assert_eq!(reqs[1].sandbox_policy, Some(SandboxPolicy::ReadOnly));
        // reqs[4] is Implement Revision #2 -> resumed `write_sid_1` in WorkspaceWrite mode!
        assert_eq!(reqs[4].provider_session_id.as_deref(), Some("write_sid_1"));
        assert_eq!(reqs[4].sandbox_policy, Some(SandboxPolicy::WorkspaceWrite));
        assert!(reqs[4]
            .context_delta
            .as_deref()
            .unwrap()
            .contains("Add the null check"));

        let _ = std::fs::remove_dir_all(&tmp_ws);
    }

    #[tokio::test]
    async fn check_failure_retries_once_then_pauses_at_escalation_gate() {
        let (backend, requests) = ScriptedBackend::new("codex", |idx, _req| {
            Box::pin(async move {
                let (handle, tx, _cancel) = TurnHandle::channel(8);
                let (remote_id, reply) = match idx {
                    0 => ("plan_sid", "Plan"),
                    1 => ("write_sid", "Initial impl"),
                    _ => ("write_sid", "Auto-fix attempt"),
                };
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::SessionBound {
                            provider_session_id: remote_id.into(),
                        })
                        .await;
                    let _ = tx.send(TurnEvent::TextDelta { text: reply.into() }).await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

        let run = runner
            .start_run(StartWorkflowRequest {
                session_id,
                workflow_id: "feature-delivery".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Trigger failing test".into(),
                check_commands: HashMap::from([(
                    "test".into(),
                    "echo 'assertion failed at line 42' && exit 2".into(),
                )]),
                ..Default::default()
            })
            .unwrap();

        // Gate 1: approve plan.
        wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
        runner
            .decide_gate(&run.id, GateDecision::Approve { note: None })
            .unwrap();

        // Should run: implement (#1) -> check (#1, exit 2) -> auto-fix implement (#2) -> check (#2, exit 2) -> escalation gate!
        let escalated = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
        let last_step = escalated.steps.last().unwrap();
        assert_eq!(last_step.step_kind, "gate");
        assert!(last_step.is_escalation);
        assert_eq!(last_step.check_exit_code, Some(2));
        assert!(last_step
            .check_output
            .as_deref()
            .unwrap()
            .contains("assertion failed at line 42"));

        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        // Auto-fix turn resumed `write_sid` and received check output in `context_delta`.
        assert_eq!(reqs[2].provider_session_id.as_deref(), Some("write_sid"));
        assert!(reqs[2]
            .context_delta
            .as_deref()
            .unwrap()
            .contains("assertion failed at line 42"));

        let _ = std::fs::remove_dir_all(&tmp_ws);
    }

    #[tokio::test]
    async fn restart_at_gate_recovers_and_cancel_mid_run_aborts_cleanly() {
        let (backend, _requests) = ScriptedBackend::new("codex", |idx, _req| {
            Box::pin(async move {
                let (handle, tx, mut cancel_rx) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let _ = tx
                        .send(TurnEvent::SessionBound {
                            provider_session_id: format!("sid_{idx}"),
                        })
                        .await;
                    if idx == 1 {
                        // Block on turn 2 (`implement`) until cancelled.
                        let _ = cancel_rx.changed().await;
                        let _ = tx
                            .send(TurnEvent::TurnComplete {
                                stop_reason: Some("cancelled".into()),
                            })
                            .await;
                        return;
                    }
                    let _ = tx
                        .send(TurnEvent::TextDelta {
                            text: "Plan surviving restart".into(),
                        })
                        .await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let (db, _turns1, runner1, sink1, tmp_ws, session_id) = setup_harness(backend.clone());

        let run = runner1
            .start_run(StartWorkflowRequest {
                session_id: session_id.clone(),
                workflow_id: "quick-change".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.3-codex".into(),
                user_goal: "Restart test".into(),
                ..Default::default()
            })
            .unwrap();

        wait_for_run_status(&db, &sink1, &run.id, "awaiting_decision").await;

        // Simulate full app quit + relaunch with fresh TurnExecutor and PipelineRunner over same DB.
        drop(runner1);
        db.recover_interrupted_sessions().unwrap();
        assert_eq!(db.recover_interrupted_workflow_runs().unwrap(), 0);

        let after_boot = db.get_workflow_run(&run.id).unwrap().unwrap();
        assert_eq!(after_boot.status, "awaiting_decision");

        let turns2 = Arc::new(TurnExecutor::new(db.clone()));
        let cfg2 = Arc::new(RwLock::new(Config::default_providers()));
        let mut reg = BackendRegistry::new();
        reg.register(backend);
        let sink2 = RecordingSink::new();
        let runner2 = PipelineRunner::new(
            db.clone(),
            turns2,
            cfg2,
            Arc::new(RwLock::new(reg)),
            tmp_ws.clone(),
            None,
        )
        .with_event_sink(sink2.clone());

        // Approve Gate 1 after restart -> enters blocking `implement` turn.
        let resumed = runner2
            .decide_gate(&run.id, GateDecision::Approve { note: None })
            .unwrap();
        assert_eq!(resumed.status, "running");
        assert_eq!(
            resumed.approved_plan_md.as_deref(),
            Some("Plan surviving restart")
        );

        // Give `implement` a moment to start, then abort mid-run.
        tokio::time::sleep(Duration::from_millis(40)).await;
        let aborted = runner2.abort_run(&run.id, Some("User cancelled")).unwrap();
        assert_eq!(aborted.status, "aborted");
        assert!(!db.has_blocking_workflow_run(&session_id).unwrap());

        let _ = std::fs::remove_dir_all(&tmp_ws);
    }

    #[tokio::test]
    async fn inline_verify_per_step_check_overrides_skip_and_dotnet_detection() {
        let dotnet_dir = std::env::temp_dir().join(format!("cockpit-dotnet-{}", new_id()));
        std::fs::create_dir_all(&dotnet_dir).unwrap();
        std::fs::write(dotnet_dir.join("App.csproj"), "<Project />").unwrap();
        assert_eq!(
            detect_workspace_check_command(&dotnet_dir).as_deref(),
            Some("dotnet test")
        );
        let _ = std::fs::remove_dir_all(&dotnet_dir);

        let def = WorkflowDefinition::parse_toml(
            r#"
id = "multi-check"
title = "Multi Check"

[[steps]]
kind = "skill"
id = "build_step"
title = "Build"
sandbox = "workspace_write"
prompt = "Build feature"
verify = "auto"

[[steps]]
kind = "skill"
id = "test_step"
title = "Test"
sandbox = "workspace_write"
prompt = "Add tests"
verify = "auto"
"#,
        )
        .unwrap();
        assert_eq!(def.steps.len(), 4);
        assert_eq!(def.steps[1].id(), "build_step_verify");
        assert_eq!(def.steps[3].id(), "test_step_verify");

        let (backend, _requests) = ScriptedBackend::new("codex", |_idx, _req| {
            Box::pin(async move {
                let (handle, tx, _cancel) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let _ = tx.send(TurnEvent::TextDelta { text: "ok".into() }).await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

        let run = runner
            .start_custom_definition(
                def,
                StartWorkflowRequest {
                    session_id,
                    workflow_id: "multi-check".into(),
                    provider_id: "codex".into(),
                    model_id: "gpt-5.3-codex".into(),
                    user_goal: "Verify per-step controls".into(),
                    check_commands: HashMap::from([(
                        "build_step_verify".into(),
                        "echo build-ok".into(),
                    )]),
                    skip_checks: vec!["test_step_verify".into()],
                    ..Default::default()
                },
            )
            .unwrap();

        let finished = wait_for_run_status(&db, &sink, &run.id, "completed").await;
        assert_eq!(finished.steps.len(), 4);
        assert_eq!(finished.steps[1].step_id, "build_step_verify");
        assert_eq!(finished.steps[1].status, "completed");
        assert_eq!(finished.steps[1].check_exit_code, Some(0));
        assert!(finished.steps[1]
            .check_output
            .as_deref()
            .unwrap()
            .contains("build-ok"));

        assert_eq!(finished.steps[3].step_id, "test_step_verify");
        assert_eq!(finished.steps[3].status, "skipped");
        assert_eq!(finished.steps[3].check_exit_code, None);

        let _ = std::fs::remove_dir_all(&tmp_ws);
    }

    #[tokio::test]
    async fn emits_sandbox_not_enforced_warning_and_displays_skill_without_slash_command() {
        let def = WorkflowDefinition::parse_toml(
            r#"
id = "ro-warn"
title = "Read Only Warn"

[[steps]]
kind = "skill"
id = "review"
title = "Review"
skill = "plan"
sandbox = "read_only"
"#,
        )
        .unwrap();

        let (backend, requests) = ScriptedBackend::with_readonly_sandbox("codex", false, |_i, _r| {
            Box::pin(async move {
                let (handle, tx, _cancel) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let _ = tx.send(TurnEvent::TextDelta { text: "looks good".into() }).await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let (db, _turns, runner, sink, tmp_ws, session_id) = setup_harness(backend);

        let run = runner
            .start_custom_definition(
                def,
                StartWorkflowRequest {
                    session_id,
                    workflow_id: "ro-warn".into(),
                    provider_id: "codex".into(),
                    model_id: "gpt-5.3-codex".into(),
                    user_goal: "Check changes".into(),
                    ..Default::default()
                },
            )
            .unwrap();

        let finished = wait_for_run_status(&db, &sink, &run.id, "completed").await;
        assert_eq!(finished.status, "completed");

        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].user_text.contains("skill: plan"));
        assert!(!reqs[0].user_text.contains("\n/plan"));

        let warnings: Vec<String> = sink
            .turn_events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|env| match &env.event {
                TurnEvent::Warning { code, .. } => Some(code.clone()),
                _ => None,
            })
            .collect();
        assert!(warnings.iter().any(|c| c == "sandbox_not_enforced"));

        let _ = std::fs::remove_dir_all(&tmp_ws);
    }

    #[tokio::test]
    async fn autonomous_start_idempotency_and_checked_gate_revision_concurrency() {
        let (backend, requests) = ScriptedBackend::new("codex", |_idx, _req| {
            Box::pin(async move {
                let (handle, tx, _cancel) = TurnHandle::channel(8);
                tokio::spawn(async move {
                    let _ = tx.send(TurnEvent::TextDelta { text: "step output md".into() }).await;
                    let _ = tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("end_turn".into()),
                        })
                        .await;
                });
                Ok(handle)
            })
        });

        let (db, _turns, runner, sink, tmp_ws, _session_id) = setup_harness(backend);
        let ws = db.list_workspaces().unwrap().into_iter().next().unwrap();

        let base_req = StartWorkflowRequest {
            workspace_id: Some(ws.id.clone()),
            workflow_id: "quick-change".into(),
            provider_id: "codex".into(),
            model_id: "gpt-5.3-codex".into(),
            user_goal: "Autonomous run".into(),
            approved_plan_md: Some("# Initial plan".into()),
            idempotency_key: Some("dispatch-42".into()),
            reasoning_effort: Some("medium".into()),
            ..Default::default()
        };

        let first = runner.start_run_idempotent(base_req.clone()).unwrap();
        assert!(!first.replayed);
        assert_eq!(first.run.approved_plan_md.as_deref(), Some("# Initial plan"));
        assert_eq!(first.run.reasoning_effort.as_deref(), Some("medium"));

        // Identical idempotency_key replays without launching a second run.
        let replay = runner.start_run_idempotent(base_req.clone()).unwrap();
        assert!(replay.replayed);
        assert_eq!(replay.run.id, first.run.id);

        // Mismatched payload with same key returns IdempotencyConflict.
        let mut conflicting = base_req;
        conflicting.user_goal = "Different goal".into();
        assert!(matches!(
            runner.start_run_idempotent(conflicting),
            Err(WorkflowError::IdempotencyConflict(_))
        ));

        // Wait for Gate 1 and verify list_open_gates + assistant_output_md hydration.
        let at_gate = wait_for_run_status(&db, &sink, &first.run.id, "awaiting_decision").await;
        assert_eq!(at_gate.steps[0].assistant_output_md.as_deref(), Some("step output md"));
        let open = db.list_open_gates().unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].run_id, first.run.id);
        assert_eq!(open[0].gate_revision, 1);

        // Empty revise note returns InvalidGateAnswer (422).
        assert!(matches!(
            runner.decide_gate_checked(
                &first.run.id,
                &open[0].gate_id,
                1,
                GateDecision::Revise { note: "   ".into() },
            ),
            Err(WorkflowError::InvalidGateAnswer(_))
        ));

        // Stale gate_revision returns GateConflict (409) with authoritative run.
        assert!(matches!(
            runner.decide_gate_checked(
                &first.run.id,
                &open[0].gate_id,
                99,
                GateDecision::Approve { note: None },
            ),
            Err(WorkflowError::GateConflict { .. })
        ));

        // Correct revision succeeds and increments gate_revision; second attempt returns GateConflict.
        let approved = runner
            .decide_gate_checked(
                &first.run.id,
                &open[0].gate_id,
                1,
                GateDecision::Approve { note: None },
            )
            .unwrap();
        let resolved_gate = approved.steps.iter().find(|s| s.id == open[0].gate_id).unwrap();
        assert_eq!(resolved_gate.gate_revision, 2);
        assert!(matches!(
            runner.decide_gate_checked(
                &first.run.id,
                &open[0].gate_id,
                1,
                GateDecision::Approve { note: None },
            ),
            Err(WorkflowError::GateConflict { .. })
        ));

        // Wait for next step and verify reasoning_effort ("medium") survived Gate 1!
        wait_for_run_status(&db, &sink, &first.run.id, "awaiting_decision").await;
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].reasoning_effort.as_deref(), Some("medium"));
        assert_eq!(reqs[1].reasoning_effort.as_deref(), Some("medium"));

        let _ = std::fs::remove_dir_all(&tmp_ws);
    }
}
