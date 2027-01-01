use super::{
    approval,
    artifacts::{
        evaluate_count_step, extract_and_validate_output, promote_attempt_to_latest, run_dir_for,
        step_attempt_dir, step_latest_dir, validate_artifact_file, validate_safe_rel_path,
        verify_required_artifacts, write_file_atomic,
    },
    checks::{
        detect_workspace_check_command, run_shell_check, truncate_utf8_prefix, wait_cancelled,
    },
    diagnostics,
    gates::{
        build_auto_skip_answer, build_count_escalation_payload, build_gate_payload,
        selected_count_fixes, should_skip_gate, validate_gate_answer, write_decision_json,
        GateAnswer, GatePayload,
    },
    prompt::build_skill_turn_input,
    schema::{
        find_workflow_file, load_triggers, load_workflows, load_workspace_workflows,
        validate_workflow_id, workspace_workflows_dir, GateForm, ResolvedTriggerDef,
        WorkflowDefinition, WorkflowStepDef, WorkflowSummary,
    },
    skills::{discover_skills, resolve_skill_markdown, SkillSummary},
    triggers::{
        build_trigger_summaries, evaluate_trigger_tick, TriggerSummary, TriggerTickOutcome,
    },
    GateDecision, NoopEventSink, StartRunResult, StartWorkflowRequest, StepFeedback, WorkflowError,
    WorkflowEvent, WorkflowEventSink,
};
use crate::{
    accounting::{AttemptStatus, MilestoneBillingMode, NewMilestoneUsageEntry},
    budget::BudgetReservationOutcome,
    config::{resolve_workspace_env, Config, ProviderConfig},
    delegation::{DelegationCompletion, DelegationKind, DelegationStatus, NewDelegation},
    model_policy::{validate_explicit_selection, validate_provider, validate_selection},
    permissions::{check_enforcement, PermissionOverride, PermissionProfile, SandboxCapabilities},
    store::{
        new_id, now_iso, sha256_hex, SessionMeta, WorkflowRunRecord, WorkflowStepRunRecord,
        WorkspaceRecord,
    },
    timeouts::{ActivityWatchdog, DeadlineConfig, TimeoutKind, TimeoutSource},
    worktree::{
        ResolvedWorktreePlan, WorktreeCleanupOptions, WorktreeCleanupOutcome, WorktreeManager,
        WorktreeSpec,
    },
    BackendRegistry, CockpitDb, Mode, SandboxPolicy, TurnEvent, TurnEventEnvelope, TurnExecutor,
    TurnFinalStatus, UsageGranularity,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::sync::{watch, Notify};

mod admission;
mod authority;
mod local;
pub(super) mod managed;
mod review_fallback;
mod review_guard;
pub(crate) use local::LocalWorkflow;

// Apply the same host opt-in at preview, trigger admission and dispatch,
// including after a gate or restart. This adapter enforces file policy
// without claiming the failure-isolation guarantees of codex_guarded.
fn workflow_backend(
    backend: Arc<dyn crate::Backend>,
    provider: Option<&ProviderConfig>,
    config: &Config,
    workspace: &WorkspaceRecord,
    workflow: &str,
) -> Result<(Arc<dyn crate::Backend>, bool), WorkflowError> {
    let id = backend.id();
    validate_selection(&id.0, "").map_err(WorkflowError::InvalidDefinition)?;
    if let Some(provider) = provider {
        validate_provider(&id.0, provider).map_err(WorkflowError::InvalidDefinition)?;
    }
    let Some(provider) = provider.filter(|p| {
        p.transport == "codex_cli"
            && config
                .workspaces
                .get(&workspace.id)
                .is_some_and(|w| w.guarded_cli_workflows.iter().any(|id| id == workflow))
    }) else {
        return Ok((backend, false));
    };
    #[cfg(target_os = "macos")]
    {
        let guarded = crate::adapters::guarded_cli::for_workflow(backend, provider)
            .map_err(|message| WorkflowError::ProviderUnavailable(message.into()))?;
        Ok((guarded, true))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = provider;
        Err(WorkflowError::ProviderUnavailable(
            "Guarded CLI workflows require a macOS host.".into(),
        ))
    }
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

// Drop also runs when a manual poll is cancelled. Other triggers can proceed.
struct PollGuard<'a>(&'a Mutex<HashSet<String>>, &'a str);

impl Drop for PollGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(self.1);
    }
}

pub struct PipelineRunner {
    db: Arc<CockpitDb>,
    turns: Arc<TurnExecutor>,
    config: Arc<RwLock<Config>>,
    registry: Arc<RwLock<BackendRegistry>>,
    worktrees: WorktreeManager,
    home_dir: PathBuf,
    data_dir: PathBuf,
    workflows_dir: Option<PathBuf>,
    sink: Arc<dyn WorkflowEventSink>,
    active_runs: Arc<Mutex<HashMap<String, ActiveRunEntry>>>,
    polling: Mutex<HashSet<String>>,
    // New stacks and answers to parked gates compete for the same slots.
    stack_admission: Mutex<()>,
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
        let default_data = home_dir.join("data");
        Self {
            db,
            turns,
            config,
            registry,
            worktrees: WorktreeManager::new(),
            home_dir,
            data_dir: default_data,
            workflows_dir,
            sink: Arc::new(NoopEventSink),
            active_runs: Arc::new(Mutex::new(HashMap::new())),
            polling: Mutex::new(HashSet::new()),
            stack_admission: Mutex::new(()),
        }
    }

    pub fn with_data_dir(mut self, data_dir: PathBuf) -> Self {
        self.data_dir = data_dir;
        self
    }

    pub fn with_worktree_manager(mut self, worktrees: WorktreeManager) -> Self {
        self.worktrees = worktrees;
        self
    }

    pub fn with_event_sink(mut self, sink: Arc<dyn WorkflowEventSink>) -> Self {
        self.sink = sink;
        self
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn workflows_dir(&self) -> Option<&Path> {
        self.workflows_dir.as_deref()
    }

    pub fn worktrees(&self) -> &WorktreeManager {
        &self.worktrees
    }

    pub fn resolve_workspace_env_for(
        &self,
        workspace: &WorkspaceRecord,
        effective_root: &Path,
    ) -> BTreeMap<String, String> {
        let cfg = self.config.read().unwrap();
        resolve_workspace_env(
            &cfg,
            workspace,
            &self.home_dir,
            &self.data_dir,
            effective_root,
        )
    }

    fn plan_approval(&self, def: &WorkflowDefinition) -> Option<super::PlanApproval> {
        let proof = def.plan_approval()?;
        let WorkflowStepDef::Skill {
            provider: Some(id),
            model: Some(model),
            ..
        } = def.steps.first()?
        else {
            return None;
        };
        let (backend, _, _) = self.resolve_provider(id).ok()?;
        backend.validate_model(model).ok()?;
        backend
            .capabilities()
            .supports_readonly_sandbox
            .then_some(proof)
    }

    fn summary(
        &self,
        def: &WorkflowDefinition,
        source: String,
        workspace_id: Option<&str>,
        workspace: Option<&WorkspaceRecord>,
    ) -> WorkflowSummary {
        let mut summary = match workspace_id {
            Some(id) => def.to_workspace_summary(source, id),
            None => def.to_summary(source),
        };
        summary.plan_approval = self.plan_approval(def);
        if def.uses_skills() && def.trigger.is_none() && def.trigger_input_step().is_none() {
            if let Some(ws) = workspace {
                let cfg = self.config.read().unwrap();
                if let Some(settings) = cfg.workspaces.get(&ws.id) {
                    summary.native_workflow_providers = settings
                        .native_workflow_providers
                        .iter()
                        .filter(|id| !crate::model_policy::retired_provider(id))
                        .cloned()
                        .collect();
                }
            }
        }
        let selected = def
            .trigger
            .as_ref()
            .map(|trig| {
                (
                    trig.provider.clone(),
                    trig.model.clone(),
                    trig.lock_provider,
                )
            })
            .or_else(|| {
                workspace.and_then(|ws| {
                    self.local_defaults(&None, &None, ws, def)
                        .ok()
                        .map(|(p, m)| (p, m, false))
                })
            });
        let resolved_models = if !def.uses_skills() {
            Some(vec![])
        } else {
            selected.and_then(|(p, m, lock)| {
                let mut resolved = def.clone();
                self.resolve_step_models(&mut resolved, &p, &m, lock).ok()?;
                Some(
                    resolved
                        .steps
                        .into_iter()
                        .filter_map(|step| match step {
                            WorkflowStepDef::Skill {
                                id,
                                title,
                                provider: Some(provider_id),
                                model: Some(model_id),
                                ..
                            } => Some(crate::plan_run::StageModel {
                                step_id: id,
                                title,
                                provider_id,
                                model_id,
                            }),
                            _ => None,
                        })
                        .collect(),
                )
            })
        };
        let side_effecting_steps: Vec<_> = def
            .steps
            .iter()
            .filter(|s| {
                matches!(
                    s,
                    WorkflowStepDef::Skill {
                        side_effecting: true,
                        ..
                    } | WorkflowStepDef::Script {
                        side_effecting: true,
                        ..
                    }
                )
            })
            .map(|step| step.id().to_owned())
            .collect();
        let requires_trigger_input = def.trigger_input_step().is_some();
        let manual_eligible =
            !requires_trigger_input && (!def.has_plan_gate() || summary.plan_approval.is_some());
        summary.launch_requirements_v1 = Some(super::schema::LaunchRequirements {
            definition_sha256: sha256_hex(&serde_json::to_vec(def).expect("serializable workflow")),
            requires_trigger_input,
            manual_eligible,
            local_stack_eligible: manual_eligible
                && def.trigger.is_none()
                && def.on_failure.is_none()
                && side_effecting_steps.is_empty(),
            gates: def
                .steps
                .iter()
                .filter(|s| matches!(s, WorkflowStepDef::Gate { .. }))
                .map(|step| step.id().to_owned())
                .collect(),
            side_effecting_steps,
            repository_writer: admission::requires_writer(def),
            ownership_check: self
                .config
                .read()
                .unwrap()
                .trigger_resume_checks
                .contains_key(&def.id),
            resolved_models,
        });
        summary
    }

    pub fn list_available(&self) -> Vec<WorkflowSummary> {
        load_workflows(self.workflows_dir.as_deref())
            .into_iter()
            .map(|(def, source)| self.summary(&def, source, None, None))
            .collect()
    }

    /// Lists global workflows merged with workspace-local `<workspace>/.cockpit/workflows/*.toml`.
    /// When a workspace-local workflow shares an ID with a global workflow, the workspace-local
    /// definition takes deterministic precedence for that workspace.
    pub fn list_available_for_workspace(
        &self,
        workspace_id: &str,
        workspace_root: &Path,
    ) -> Vec<WorkflowSummary> {
        let workspace = self.db.get_workspace(workspace_id).ok().flatten();
        let mut map: BTreeMap<String, WorkflowSummary> = BTreeMap::new();
        for (def, source) in load_workflows(self.workflows_dir.as_deref()) {
            map.insert(
                def.id.clone(),
                self.summary(&def, source, None, workspace.as_ref()),
            );
        }
        for (def, source) in load_workspace_workflows(workspace_root) {
            map.insert(
                def.id.clone(),
                self.summary(&def, source, Some(workspace_id), workspace.as_ref()),
            );
        }
        map.into_values().collect()
    }

    pub fn list_skills(&self, workspace_root: Option<&Path>) -> Vec<SkillSummary> {
        let skill_dirs = self.config.read().unwrap().skill_dirs.clone();
        discover_skills(workspace_root, &self.home_dir, &skill_dirs)
    }

    pub fn find_definition(&self, workflow_id: &str) -> Option<WorkflowDefinition> {
        self.find_definition_for_workspace(workflow_id, None)
    }

    /// Resolves a workflow ID for a target workspace, preferring workspace-local
    /// `<workspace_root>/.cockpit/workflows/*.toml` over global definitions.
    pub fn find_definition_for_workspace(
        &self,
        workflow_id: &str,
        workspace_root: Option<&Path>,
    ) -> Option<WorkflowDefinition> {
        self.scoped_definition(workflow_id, workspace_root)
            .ok()
            .flatten()
            .map(|(def, _)| def)
    }

    fn scoped_definition(
        &self,
        workflow_id: &str,
        workspace_root: Option<&Path>,
    ) -> Result<Option<(WorkflowDefinition, &'static str)>, WorkflowError> {
        let id = validate_workflow_id(workflow_id).map_err(WorkflowError::InvalidDefinition)?;
        let local = workspace_root.map(workspace_workflows_dir);
        for (dir, scope) in [
            (local.as_deref(), "workspace"),
            (self.workflows_dir.as_deref(), "global"),
        ] {
            let Some(path) = dir.and_then(|d| find_workflow_file(d, &id)) else {
                continue;
            };
            let raw = std::fs::read_to_string(&path)
                .map_err(|e| WorkflowError::Storage(format!("{}: {e}", path.display())))?;
            let invalid =
                |e: String| WorkflowError::InvalidDefinition(format!("{}: {e}", path.display()));
            let def = WorkflowDefinition::parse_toml(&raw).map_err(invalid)?;
            if def.id != id {
                continue;
            }
            def.validate(None).map_err(invalid)?;
            return Ok(Some((def, scope)));
        }
        Ok(None)
    }

    fn lookup_request_workspace_root(&self, req: &StartWorkflowRequest) -> Option<PathBuf> {
        if !req.session_id.trim().is_empty() {
            let sid = req.session_id.trim();
            let ws_id = self
                .db
                .get_session_meta(sid)
                .ok()
                .flatten()
                .and_then(|s| s.workspace_id)?;
            return self
                .db
                .get_workspace(&ws_id)
                .ok()
                .flatten()
                .map(|w| PathBuf::from(w.root_path));
        }
        let ws_id = req
            .workspace_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        self.db
            .get_workspace(ws_id)
            .ok()
            .flatten()
            .map(|w| PathBuf::from(w.root_path))
    }

    pub fn list_triggers(&self) -> Vec<ResolvedTriggerDef> {
        load_triggers(self.workflows_dir.as_deref())
    }

    pub fn list_trigger_summaries(&self) -> Vec<TriggerSummary> {
        let defs = self.list_triggers();
        build_trigger_summaries(&self.db, &defs)
    }

    pub async fn tick_trigger(
        &self,
        trigger_id: &str,
    ) -> Result<TriggerTickOutcome, WorkflowError> {
        let def = self
            .list_triggers()
            .into_iter()
            .find(|t| t.trigger_id == trigger_id)
            .ok_or_else(|| WorkflowError::NotFound(format!("Trigger '{trigger_id}' not found.")))?;
        // A manual tick and a scheduled tick must not both claim the same
        // payload while one of them is deciding whether to give it back.
        let _poll = if def.trigger.on_start_failure.is_some() {
            if !self.polling.lock().unwrap().insert(trigger_id.to_owned()) {
                return Ok(TriggerTickOutcome {
                    trigger_id: trigger_id.to_owned(),
                    checked_at: now_iso(),
                    skipped_reasons: vec!["poll_in_progress".into()],
                    ..Default::default()
                });
            }
            Some(PollGuard(&self.polling, trigger_id))
        } else {
            None
        };
        Ok(evaluate_trigger_tick(&self.db, self, &self.data_dir, &def).await)
    }

    pub fn start_run(&self, req: StartWorkflowRequest) -> Result<WorkflowRunRecord, WorkflowError> {
        self.start_run_idempotent(req).map(|r| r.run)
    }

    pub fn start_run_idempotent(
        &self,
        req: StartWorkflowRequest,
    ) -> Result<StartRunResult, WorkflowError> {
        self.start_run_with_orchestration(req, None, None, None)
    }

    pub fn start_run_with_orchestration(
        &self,
        req: StartWorkflowRequest,
        milestone_id: Option<String>,
        permission_profile: Option<String>,
        timeouts: Option<DeadlineConfig>,
    ) -> Result<StartRunResult, WorkflowError> {
        let ws_root = self.lookup_request_workspace_root(&req);
        let (mut def, scope) = self
            .scoped_definition(&req.workflow_id, ws_root.as_deref())?
            .ok_or_else(|| {
                WorkflowError::NotFound(format!("Workflow '{}' not found", req.workflow_id))
            })?;
        if req
            .expected_scope
            .as_deref()
            .is_some_and(|expected| expected != scope)
        {
            let msg = "The workflow scope changed. Refresh the list and select the workflow again."
                .into();
            return Err(if req.expected_definition_sha256.is_some() {
                WorkflowError::InvalidDefinition(msg)
            } else {
                WorkflowError::InvalidState(msg)
            });
        }
        self.start_with_definition(
            &mut def,
            req,
            RunOrchContext {
                milestone_id,
                delegation_id: None,
                permission_profile,
                timeouts,
                ..Default::default()
            },
            None,
        )
    }

    pub fn start_custom_definition(
        &self,
        mut def: WorkflowDefinition,
        req: StartWorkflowRequest,
    ) -> Result<WorkflowRunRecord, WorkflowError> {
        self.start_with_definition(&mut def, req, RunOrchContext::default(), None)
            .map(|r| r.run)
    }

    pub fn start_custom_definition_idempotent(
        &self,
        mut def: WorkflowDefinition,
        req: StartWorkflowRequest,
    ) -> Result<StartRunResult, WorkflowError> {
        self.start_with_definition(&mut def, req, RunOrchContext::default(), None)
    }

    /// A catalog can mark an otherwise opaque ID as retired. Consult only
    /// already observed aliases, without launching a discovery request.
    pub(crate) fn check_registered_model(&self, provider: &str, model: &str) -> Result<(), String> {
        validate_explicit_selection(provider, model)?;
        if let Some(backend) = self.registry.read().unwrap().get(provider) {
            backend.validate_model(model)?;
        }
        Ok(())
    }

    fn check_authored_models(
        &self,
        def: &WorkflowDefinition,
        base: &str,
    ) -> Result<(), WorkflowError> {
        let invalid = WorkflowError::InvalidDefinition;
        def.validate_model_selections().map_err(invalid)?;
        let cfg = self.config.read().unwrap();
        let check_pin = |provider: &str, model: Option<&str>| -> Result<(), WorkflowError> {
            if let Some(settings) = cfg.providers.get(provider) {
                validate_provider(provider, settings).map_err(invalid)?;
            }
            if let Some(model) = model.map(str::trim).filter(|v| !v.is_empty()) {
                self.check_registered_model(provider, model)
                    .map_err(invalid)?;
            }
            Ok(())
        };
        for step in &def.steps {
            if let WorkflowStepDef::Skill {
                provider, model, ..
            } = step
            {
                let provider = provider
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .unwrap_or(base);
                if !provider.is_empty() {
                    check_pin(provider, model.as_deref())?;
                }
            }
        }
        if let Some(next) = &def.review_fallback {
            check_pin(&next.provider, next.model.as_deref())?;
        }
        Ok(())
    }

    fn start_with_definition(
        &self,
        def: &mut WorkflowDefinition,
        req: StartWorkflowRequest,
        mut orch: RunOrchContext,
        stack: Option<(&str, Option<diagnostics::FailureReceipt>)>,
    ) -> Result<StartRunResult, WorkflowError> {
        // Check the exact parsed definition we will execute before any session,
        // worktree, run or provider turn can be created. Never reload it by ID.
        self.check_authored_models(def, &req.provider_id)?;
        validate_selection(&req.provider_id, &req.model_id)
            .map_err(WorkflowError::InvalidDefinition)?;
        for provider in req.provider_roles.values() {
            validate_selection(provider, "").map_err(WorkflowError::InvalidDefinition)?;
        }
        let proof = self.plan_approval(def);
        if let Some(pin) = &req.expected_definition_sha256 {
            if proof.as_ref().is_none_or(|p| p.definition_sha256 != *pin) {
                return Err(WorkflowError::InvalidDefinition(
                    "Workflow approval changed or unavailable. Refresh before starting.".into(),
                ));
            }
            if !req.skip_checks.is_empty()
                || !req.check_commands.is_empty()
                || req.worktree.is_some()
            {
                return Err(WorkflowError::InvalidDefinition(
                    "A pinned workflow cannot override its checks or worktree.".into(),
                ));
            }
        }
        if def.has_plan_gate() && (req.lock_provider || proof.is_none()) {
            return Err(WorkflowError::InvalidDefinition(
                "The plan gate requires the configured read-only planner.".into(),
            ));
        }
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
        let clean_dedupe = req
            .trigger_dedupe_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let clean_trigger_payload = req
            .trigger_payload_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        if (clean_dedupe.is_none() || !req.session_id.is_empty())
            && managed::deadline(clean_trigger_payload.as_deref()).is_some()
        {
            return Err(WorkflowError::InvalidState(
                "Managed work must start from a trigger.".into(),
            ));
        }
        if clean_trigger_payload.is_none() {
            if let Some(step) = def.trigger_input_step() {
                return Err(WorkflowError::InvalidDefinition(format!(
                    "Step '{step}' requires trigger.json. Supply a JSON payload before starting this workflow."
                )));
            }
        }

        // A role selected by the caller, a managed claim or a pinned stack must
        // never silently opt into cross-provider retries. Freeze that decision.
        if req.provider_roles.contains_key("reviewer")
            || managed::deadline(clean_trigger_payload.as_deref()).is_some()
            || stack.is_some()
        {
            def.review_fallback = None;
        }
        self.apply_provider_roles(def, &req)?;
        def.normalize_finding_filters();
        let uses_skills = def.uses_skills();
        if uses_skills {
            if req.provider_id.trim().is_empty() || req.model_id.trim().is_empty() {
                return Err(WorkflowError::InvalidDefinition(
                    "Workflows with AI steps require a provider and model.".into(),
                ));
            }
            self.resolve_provider(&req.provider_id)?;
            self.resolve_step_models(def, &req.provider_id, &req.model_id, req.lock_provider)?;
        }
        def.validate(Some(&req.provider_id))
            .map_err(WorkflowError::InvalidDefinition)?;

        // Resolve workspace & session (auto-create Work session when session_id is empty).
        let (session_id, workspace_id, workspace, existing_session_meta, new_session) = if !req
            .session_id
            .trim()
            .is_empty()
        {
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
            let Some(ws_id) = session.workspace_id.clone() else {
                return Err(WorkflowError::WorkModeRequired(
                    "Attach a workspace before starting a workflow.".into(),
                ));
            };
            if req
                .workspace_id
                .as_ref()
                .is_some_and(|expected| expected != &ws_id)
            {
                return Err(WorkflowError::InvalidState(
                    "The session project changed. Select the project again.".into(),
                ));
            }
            let ws = self
                .db
                .get_workspace(&ws_id)
                .map_err(|e| WorkflowError::Storage(e.to_string()))?
                .ok_or_else(|| {
                    WorkflowError::WorkModeRequired(format!("Workspace '{ws_id}' not found"))
                })?;
            (sid, ws_id, ws, Some(session), None)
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
                        && existing.trigger_payload_json == clean_trigger_payload
                        && approval::matches_pin(&existing, &req)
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
            // Check the routed workspace, not just the trigger's default
            // project. Reject before creating a session, provisioning a
            // checkout or acknowledging the lease. Exact replays above
            // still resolve even if permissions have since changed.
            if clean_dedupe.is_some() {
                self.require_managed_policy(def, &req)?;
                self.preflight_trigger_permissions(def, &ws, orch.permission_profile.as_deref())?;
            }
            let auto_title = format!("{}: {short_goal}", def.title);
            let created = self
                .db
                .create_session(
                    Some(&ws_id),
                    Mode::Work,
                    &auto_title,
                    uses_skills.then_some(req.provider_id.as_str()),
                    uses_skills.then_some(req.model_id.as_str()),
                )
                .map_err(|e| WorkflowError::Storage(e.to_string()))?;
            (created.id.clone(), ws_id, ws, None, Some(created))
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
                    && existing.trigger_payload_json == clean_trigger_payload
                    && approval::matches_pin(&existing, &req)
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

        let base_workspace_root = PathBuf::from(&workspace.root_path);
        if !base_workspace_root.is_dir() {
            return Err(WorkflowError::WorkModeRequired(format!(
                "Workspace directory '{}' does not exist on disk.",
                workspace.root_path
            )));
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

        let run_id = new_id();
        let writer;
        let owner = stack.as_ref().map(|(id, _)| *id);
        let (worktrees_cfg, skill_dirs) = {
            let cfg = self.config.read().unwrap();
            (cfg.worktrees.clone(), cfg.skill_dirs.clone())
        };

        // Decide effective working directory:
        // 1. If the session already owns an active worktree and the request didn't ask for a
        //    fresh run worktree, reuse the session worktree (and leave run.worktree_path = None).
        // 2. Otherwise evaluate `[worktree]` + per-run override.
        let session_owns_wt = existing_session_meta.as_ref().and_then(|s| {
            let path = s.worktree_path.as_deref()?;
            if s.worktree_status.as_deref() == Some("cleaned") {
                None
            } else {
                Some(path.to_string())
            }
        });
        let explicit_run_wt = req.worktree.as_ref().and_then(|w| w.enabled) == Some(true);

        let mut provisioned_run_wt: Option<(
            crate::worktree::ProvisionedWorktree,
            ResolvedWorktreePlan,
        )> = None;
        let workspace_root: PathBuf = if let (Some(sess_wt), false) =
            (session_owns_wt.as_ref(), explicit_run_wt)
        {
            let p = PathBuf::from(sess_wt);
            if !p.is_dir() {
                return Err(WorkflowError::InvalidState(format!(
                    "Session '{}' worktree '{}' no longer exists on disk.",
                    session_id, sess_wt
                )));
            }
            writer = self.admit_writer(
                &workspace,
                def,
                &run_id,
                owner,
                admission::Target::Existing(&p),
            )?;
            p
        } else {
            let plan = ResolvedWorktreePlan::resolve(
                def.worktree.as_ref(),
                req.worktree.as_ref(),
                &worktrees_cfg,
            );
            if plan.enabled {
                let wt_root = worktrees_cfg.resolve_root_dir(&self.data_dir, &self.home_dir);
                let target_path =
                    WorktreeManager::run_worktree_path(&wt_root, &workspace_id, &run_id)
                        .map_err(|e| WorkflowError::InvalidState(e.to_string()))?;
                let branch = if plan.detached {
                    None
                } else {
                    Some(plan.branch.clone().unwrap_or_else(|| {
                        WorktreeManager::default_run_branch(&plan.branch_prefix, &def.id, &run_id)
                    }))
                };
                writer = self.admit_writer(
                    &workspace,
                    def,
                    &run_id,
                    owner,
                    admission::Target::New {
                        path: &target_path,
                        branch: branch.as_deref(),
                    },
                )?;
                let worktrees = if clean_idempotency
                    .as_deref()
                    .is_some_and(|key| key.starts_with("local-stack:"))
                {
                    self.worktrees.for_stack()
                } else {
                    self.worktrees.clone()
                };
                let prov = worktrees
                    .create_worktree_sync(
                        &base_workspace_root,
                        &wt_root,
                        &target_path,
                        &plan.base_ref,
                        branch.as_deref(),
                        plan.detached,
                        plan.fetch_before_create,
                    )
                    .map_err(|e| WorkflowError::InvalidState(e.to_string()))?;
                // Freeze resolved worktree policy into persisted definition snapshot.
                def.worktree = Some(WorktreeSpec {
                    enabled: true,
                    base_ref: Some(plan.base_ref.clone()),
                    fetch_before_create: plan.fetch_before_create,
                    branch_prefix: Some(plan.branch_prefix.clone()),
                    detached: plan.detached,
                    cleanup: Some(plan.cleanup),
                    ttl_hours: Some(plan.ttl_hours),
                    force_cleanup_dirty: plan.force_cleanup_dirty,
                    delete_branch_on_cleanup: plan.delete_branch_on_cleanup,
                });
                let path = prov.path.clone();
                provisioned_run_wt = Some((prov, plan));
                path
            } else {
                writer = self.admit_writer(
                    &workspace,
                    def,
                    &run_id,
                    owner,
                    admission::Target::Existing(&base_workspace_root),
                )?;
                base_workspace_root.clone()
            }
        };

        let rollback_wt =
            |prov: &Option<(crate::worktree::ProvisionedWorktree, ResolvedWorktreePlan)>| {
                if let Some((wt, plan)) = prov {
                    let _ = self.worktrees.cleanup_worktree_sync(
                        &base_workspace_root,
                        &wt.path,
                        wt.branch.as_deref(),
                        Some(&plan.base_ref),
                        WorktreeCleanupOptions {
                            check_dirty: false,
                            delete_branch: true,
                            delete_if_unmodified: true,
                        },
                    );
                }
            };

        for step in &def.steps {
            if let WorkflowStepDef::Skill {
                id, skill, prompt, ..
            } = step
            {
                if let Err(msg) = resolve_skill_markdown(
                    &workspace_root,
                    &self.home_dir,
                    &skill_dirs,
                    skill.as_deref(),
                    prompt,
                ) {
                    rollback_wt(&provisioned_run_wt);
                    return Err(WorkflowError::InvalidDefinition(format!(
                        "Step '{id}': {msg}"
                    )));
                }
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
                    let Some(detected) = detect_workspace_check_command(&workspace_root) else {
                        rollback_wt(&provisioned_run_wt);
                        return Err(WorkflowError::InvalidDefinition(format!(
                            "Check step '{id}' is set to 'auto', but no Cargo.toml, package.json, pyproject.toml, go.mod, or .NET project was found in '{}'. Supply a command for '{id}' or mark it skipped.",
                            workspace_root.display()
                        )));
                    };
                    *command = detected;
                }
            }
        }

        if uses_skills {
            if let Err(e) =
                self.db
                    .update_session_model(&session_id, &req.provider_id, &req.model_id)
            {
                rollback_wt(&provisioned_run_wt);
                return Err(WorkflowError::Storage(e.to_string()));
            }
        }

        let def_json = match serde_json::to_string(&def) {
            Ok(j) => j,
            Err(e) => {
                rollback_wt(&provisioned_run_wt);
                return Err(WorkflowError::InvalidDefinition(e.to_string()));
            }
        };
        let def_sha = sha256_hex(def_json.as_bytes());

        let run_dir = run_dir_for(&self.data_dir, &run_id);
        if let Err(e) = std::fs::create_dir_all(run_dir.join("steps")) {
            rollback_wt(&provisioned_run_wt);
            return Err(WorkflowError::Storage(format!(
                "Failed to create run_dir: {e}"
            )));
        }

        if let Some(ref mid) = orch.milestone_id {
            match self.db.reserve_budget_capacity(
                mid,
                orch.delegation_id.as_deref(),
                &format!("workflow_run:{run_id}:admission"),
                0,
                0.0,
            ) {
                Ok(BudgetReservationOutcome::Allowed { reservation_id, .. }) => {
                    let _ = self.db.release_budget_reservation(&reservation_id);
                }
                Ok(BudgetReservationOutcome::Blocked { reason }) => {
                    rollback_wt(&provisioned_run_wt);
                    return Err(WorkflowError::InvalidState(reason));
                }
                Err(e) => {
                    rollback_wt(&provisioned_run_wt);
                    return Err(WorkflowError::Storage(e.to_string()));
                }
            }
        }

        if orch.delegation_id.is_none() {
            if let Ok(del) = self.db.create_delegation(NewDelegation {
                id: None,
                milestone_id: orch.milestone_id.clone(),
                parent_session_id: Some(session_id.clone()),
                parent_delegation_id: None,
                child_session_id: Some(session_id.clone()),
                kind: DelegationKind::WorkflowRun,
                role_name: Some(def.id.clone()),
                stage: Some("workflow".into()),
                depth: 0,
                status: DelegationStatus::Running,
            }) {
                orch.delegation_id = Some(del.id);
            }
        }

        // Keep this with the other per-run overrides across approvals and
        // restarts. It must never be inferred from a prompt or trigger payload.
        orch.codex_fast_until = req.codex_fast_until;
        orch.codex_standard_speed = req.codex_standard_speed;
        let run_meta_json = serde_json::json!({
            "run_id": run_id,
            "workflow_id": def.id,
            "workspace_id": workspace_id,
            "provider_id": req.provider_id,
            "model_id": req.model_id,
            "lock_provider": req.lock_provider,
            "provider_roles": req.provider_roles,
            "user_goal": goal,
            "approved_plan_md": clean_plan,
            "trigger_dedupe_key": clean_dedupe,
            "expected_definition_sha256": req.expected_definition_sha256,
            "orchestration": orch,
        });
        if let Ok(meta_bytes) = serde_json::to_vec_pretty(&run_meta_json) {
            if let Err(e) = write_file_atomic(&run_dir.join("run.json"), &meta_bytes) {
                rollback_wt(&provisioned_run_wt);
                return Err(WorkflowError::Storage(e));
            }
        }
        if let Some(ref payload_json) = clean_trigger_payload {
            if let Err(e) =
                write_file_atomic(&run_dir.join("trigger.json"), payload_json.as_bytes())
            {
                rollback_wt(&provisioned_run_wt);
                return Err(WorkflowError::Storage(e));
            }
        }
        let run_dir_str = run_dir.display().to_string();

        let mut run = match self.db.create_workflow_run_with_meta(
            Some(&run_id),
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
            Some(&run_dir_str),
            clean_dedupe.as_deref(),
            clean_trigger_payload.as_deref(),
        ) {
            Ok(r) => r,
            Err(e) => {
                rollback_wt(&provisioned_run_wt);
                return Err(WorkflowError::Storage(e.to_string()));
            }
        };

        if let Some((ref wt, ref plan)) = provisioned_run_wt {
            let wt_path_str = wt.path.display().to_string();
            if let Err(e) = self.db.set_workflow_run_worktree(
                &run.id,
                &wt_path_str,
                wt.branch.as_deref(),
                &plan.base_ref,
                plan.cleanup.as_str(),
                plan.ttl_hours,
                "active",
            ) {
                rollback_wt(&provisioned_run_wt);
                return Err(WorkflowError::Storage(e.to_string()));
            }
            run.worktree_path = Some(wt_path_str);
            run.worktree_branch = wt.branch.clone();
            run.worktree_base_ref = Some(plan.base_ref.clone());
            run.worktree_cleanup = Some(plan.cleanup.as_str().into());
            run.worktree_ttl_hours = Some(plan.ttl_hours);
            run.worktree_status = Some("active".into());
        }

        // Clients already listening when a trigger fires need this session before
        // they can attach the first step's text, tool and usage events.
        if let Some(session) = new_session {
            self.sink
                .on_workflow_event(WorkflowEvent::SessionCreated { session });
        }
        self.sink
            .on_workflow_event(WorkflowEvent::RunUpdated { run: run.clone() });

        self.spawn_driver(
            writer,
            stack.and_then(|(_, receipt)| receipt),
            run.clone(),
            def.clone(),
            workspace,
            existing_session_meta,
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

    /// Frozen definitions bypass catalog loading and role/tier resolution. Validate
    /// the actual saved pairs in place, without rewriting the approved definition.
    fn check_frozen_selections(
        &self,
        def: &WorkflowDefinition,
        session: &SessionMeta,
        run: &WorkflowRunRecord,
    ) -> Result<(), WorkflowError> {
        let invalid = WorkflowError::InvalidDefinition;
        def.validate_model_selections().map_err(invalid)?;
        if !def.uses_skills() {
            return Ok(());
        }
        let base = session.active_provider.as_deref().unwrap_or_default();
        let base_model = session.active_model.as_deref().unwrap_or_default();
        validate_selection(base, base_model).map_err(invalid)?;
        let cfg = self.config.read().unwrap();
        let check_pair = |provider: &str, model: &str| -> Result<(), WorkflowError> {
            self.check_registered_model(provider, model)
                .map_err(invalid)?;
            if let Some(settings) = cfg.providers.get(provider) {
                validate_provider(provider, settings).map_err(invalid)?;
            }
            Ok(())
        };
        for step in &def.steps {
            if let WorkflowStepDef::Skill {
                provider, model, ..
            } = step
            {
                check_pair(
                    provider
                        .as_deref()
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or(base),
                    model
                        .as_deref()
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or(base_model),
                )?;
            }
        }
        if let Some(next) = &def.review_fallback {
            check_pair(&next.provider, next.model.as_deref().unwrap_or_default())?;
        }
        drop(cfg);
        for step in &run.steps {
            if let Some(id) = &step.provider_session_id {
                validate_selection(
                    step.assistant_provider_id.as_deref().unwrap_or_default(),
                    step.assistant_model_id.as_deref().unwrap_or_default(),
                )
                .map_err(invalid)?;
                self.db.validate_provider_session(id).map_err(invalid)?;
            }
        }
        Ok(())
    }

    pub fn decide_gate(
        &self,
        run_id: &str,
        decision: GateDecision,
    ) -> Result<WorkflowRunRecord, WorkflowError> {
        self.decide_gate_inner(run_id, None, None, GateAnswer::from(decision))
    }

    pub fn decide_gate_checked(
        &self,
        run_id: &str,
        gate_id: &str,
        expected_revision: i64,
        decision: GateDecision,
    ) -> Result<WorkflowRunRecord, WorkflowError> {
        self.decide_gate_inner(
            run_id,
            Some(gate_id),
            Some(expected_revision),
            GateAnswer::from(decision),
        )
    }

    pub fn decide_gate_with_answer(
        &self,
        run_id: &str,
        gate_id: &str,
        expected_revision: i64,
        answer: GateAnswer,
    ) -> Result<WorkflowRunRecord, WorkflowError> {
        self.decide_gate_inner(run_id, Some(gate_id), Some(expected_revision), answer)
    }

    /// Revalidate external ownership before consuming a decision or starting another turn.
    /// Read the host policy even for runs whose workflow snapshot predates the check.
    fn check_trigger_resume(
        &self,
        run: &WorkflowRunRecord,
        workspace: &WorkspaceRecord,
        root: &Path,
        run_dir: &Path,
    ) -> Result<(), WorkflowError> {
        let authority = authority::Authority::new(
            &self.config.read().unwrap(),
            workspace,
            &self.home_dir,
            &self.data_dir,
            root,
            run,
            run_dir,
        );
        if !authority.enabled() {
            return Ok(());
        }
        let closed = || {
            WorkflowError::InvalidState(
                "Trigger ownership could not be confirmed. The run is still paused. Check the original claim before retrying or aborting.".into(),
            )
        };
        // Synchronous gate decisions can originate on Tokio worker threads.
        let ok = std::thread::Builder::new()
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return false;
                };
                rt.block_on(authority.verify())
            })
            .map_err(|_| closed())?
            .join()
            .map_err(|_| closed())?;
        if !ok {
            return Err(closed());
        }
        Ok(())
    }

    fn decide_gate_inner(
        &self,
        run_id: &str,
        expected_gate_id: Option<&str>,
        expected_revision: Option<i64>,
        mut answer: GateAnswer,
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

        if !answer.action.trim().eq_ignore_ascii_case("abort") {
            self.db
                .check_stack_gate_owner(&run)
                .map_err(WorkflowError::InvalidState)?;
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

        let gate_form = GateForm::from_str_lossy(gate_step.gate_form.as_deref());
        let gate_payload: GatePayload = gate_step
            .gate_payload_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();

        validate_gate_answer(
            gate_form,
            &gate_payload,
            gate_step.revise_to_step_id.is_some(),
            &answer,
        )
        .map_err(WorkflowError::InvalidGateAnswer)?;

        let editing_plan = def.has_plan_gate() && gate_step.step_idx <= 1;
        if editing_plan && answer.action.trim().eq_ignore_ascii_case("approve") {
            if gate_step.is_escalation
                || gate_step.step_id != approval::PLAN_GATE
                || gate_form != GateForm::EditText
            {
                return Err(WorkflowError::InvalidGateAnswer(
                    "Revise or abort the failed planning step before approving.".into(),
                ));
            }
            approval::validate_approval(&answer).map_err(WorkflowError::InvalidGateAnswer)?;
        }

        let session_meta = self
            .db
            .get_session_meta(&run.session_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::SessionNotFound(run.session_id.clone()))?;

        if !answer.action.trim().eq_ignore_ascii_case("abort") {
            self.check_frozen_selections(&def, &session_meta, &run)?;
        }
        let workspace = self
            .db
            .get_workspace(&run.workspace_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::WorkModeRequired(run.workspace_id.clone()))?;
        let workspace_root = resolve_effective_run_workspace(&run, &session_meta, &workspace)?;

        let base_provider = session_meta.active_provider.clone().unwrap_or_default();
        let base_model = session_meta
            .active_model
            .clone()
            .unwrap_or_else(|| "default".into());
        let effort = run.reasoning_effort.clone().or_else(|| {
            self.config
                .read()
                .unwrap()
                .providers
                .get(&base_provider)
                .and_then(|p| p.default_effort.clone())
        });

        // Only count escalations route a "fix" selection back to the writer.
        // Ordinary triage choices are data for the next step, even if named "fix".
        let mut revision_context = gate_step.check_output;
        if gate_step.is_escalation
            && gate_form == GateForm::TriageList
            && matches!(
                def.steps.get(gate_step.step_idx),
                Some(WorkflowStepDef::Count { .. })
            )
            && answer.action.trim().eq_ignore_ascii_case("approve")
        {
            if let Some(fixes) = selected_count_fixes(&gate_payload, &answer) {
                answer.action = "revise".into();
                let note = answer.note.as_deref().unwrap_or("").trim();
                answer.note = Some(
                    format!("Fix only the selected findings. {note}")
                        .trim()
                        .to_owned(),
                );
                revision_context = Some(fixes);
            }
        }

        let answer_json = serde_json::to_string(&answer).ok();
        let run_dir = run
            .run_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| run_dir_for(&self.data_dir, &run.id));

        let action = answer.action.trim().to_ascii_lowercase();
        let writer = if matches!(action.as_str(), "approve" | "revise") {
            let hold = self.admit_writer(
                &workspace,
                &def,
                &run.id,
                None,
                admission::Target::Existing(&workspace_root),
            )?;
            self.check_trigger_resume(&run, &workspace, &workspace_root, &run_dir)?;
            hold
        } else {
            None
        };
        match action.as_str() {
            "abort" => {
                let applied = self
                    .db
                    .resolve_workflow_gate_with_answer(
                        &run.id,
                        &gate_step.id,
                        expected_revision,
                        "aborted",
                        run.current_step_idx,
                        "aborted",
                        "aborted",
                        answer.note.as_deref(),
                        answer_json.as_deref(),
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
                let _ =
                    write_decision_json(&run_dir, &gate_step.step_id, gate_form, &answer, false);
                let mut updated = self
                    .db
                    .get_workflow_run(&run.id)
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?
                    .unwrap();
                let effective_root = updated
                    .worktree_path
                    .as_deref()
                    .map(PathBuf::from)
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| PathBuf::from(&workspace.root_path));
                let hook_base_env = {
                    let cfg = self.config.read().unwrap();
                    let sm = self.db.get_session_meta(&updated.session_id).ok().flatten();
                    build_run_base_env(
                        &cfg,
                        &workspace,
                        &self.home_dir,
                        &self.data_dir,
                        &effective_root,
                        &updated,
                        sm.as_ref(),
                    )
                };
                run_failure_hook_sync(
                    &def,
                    &hook_base_env,
                    &updated.id,
                    &run_dir,
                    &effective_root,
                    "aborted",
                    answer.note.as_deref().unwrap_or("gate_aborted"),
                    Some(&gate_step.step_id),
                );
                cleanup_run_worktree_on_terminal_sync(
                    &self.db,
                    &self.worktrees,
                    &updated,
                    &def,
                    Path::new(&workspace.root_path),
                    true,
                );
                if let Ok(Some(reloaded)) = self.db.get_workflow_run(&run.id) {
                    updated = reloaded;
                }
                self.sink.on_workflow_event(WorkflowEvent::RunUpdated {
                    run: updated.clone(),
                });
                Ok(updated)
            }
            "revise" => {
                let clean_note = answer
                    .note
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let target_id = gate_step.revise_to_step_id.as_deref().ok_or_else(|| {
                    WorkflowError::InvalidGateAnswer(format!(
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

                let slot = self.gate_slot(&run)?;
                let applied = self
                    .db
                    .resolve_workflow_gate_with_answer(
                        &run.id,
                        &gate_step.id,
                        expected_revision,
                        "running",
                        target_idx,
                        "completed",
                        "revise",
                        Some(&clean_note),
                        answer_json.as_deref(),
                        None,
                    )
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?;
                drop(slot);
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
                let _ =
                    write_decision_json(&run_dir, &gate_step.step_id, gate_form, &answer, false);

                let updated = self
                    .db
                    .get_workflow_run(&run.id)
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?
                    .unwrap();

                let _ = self.sink.on_workflow_event(WorkflowEvent::RunUpdated {
                    run: updated.clone(),
                });
                let orch = load_orch_context(&run_dir);
                update_workflow_delegation(
                    &self.db,
                    orch.delegation_id.as_deref(),
                    DelegationStatus::Running,
                    None,
                    None,
                );

                self.spawn_driver(
                    writer,
                    None,
                    updated.clone(),
                    def,
                    workspace,
                    Some(session_meta),
                    workspace_root,
                    base_provider,
                    base_model,
                    effort,
                    StepFeedback::HumanRevision {
                        note: clean_note,
                        prior_check_output: revision_context,
                    },
                )?;
                Ok(updated)
            }
            "approve" => {
                let clean_note = answer
                    .note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);

                let captured_plan =
                    self.capture_latest_plan_before_gate(&run, &def, gate_step.step_idx)?;
                let next_idx = gate_step.step_idx + 1;
                let finished = next_idx >= def.steps.len();
                let next_status = if finished { "completed" } else { "running" };

                let slot = self.gate_slot(&run)?;
                let applied = self
                    .db
                    .resolve_workflow_gate_with_answer(
                        &run.id,
                        &gate_step.id,
                        expected_revision,
                        next_status,
                        next_idx,
                        "completed",
                        "approved",
                        clean_note.as_deref(),
                        answer_json.as_deref(),
                        captured_plan.as_deref(),
                    )
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?;
                drop(slot);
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
                // The plan decision is materialized from the committed row by spawn_driver.
                if !editing_plan {
                    let _ = write_decision_json(
                        &run_dir,
                        &gate_step.step_id,
                        gate_form,
                        &answer,
                        false,
                    );
                }

                let mut updated = self
                    .db
                    .get_workflow_run(&run.id)
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?
                    .unwrap();

                if finished {
                    let orch = load_orch_context(&run_dir);
                    update_workflow_delegation(
                        &self.db,
                        orch.delegation_id.as_deref(),
                        DelegationStatus::Completed,
                        Some("Workflow completed at gate".into()),
                        None,
                    );
                    cleanup_run_worktree_on_terminal_sync(
                        &self.db,
                        &self.worktrees,
                        &updated,
                        &def,
                        Path::new(&workspace.root_path),
                        false,
                    );
                    if let Ok(Some(reloaded)) = self.db.get_workflow_run(&run.id) {
                        updated = reloaded;
                    }
                }

                self.sink.on_workflow_event(WorkflowEvent::RunUpdated {
                    run: updated.clone(),
                });

                if !finished {
                    let orch = load_orch_context(&run_dir);
                    update_workflow_delegation(
                        &self.db,
                        orch.delegation_id.as_deref(),
                        DelegationStatus::Running,
                        None,
                        None,
                    );
                    let feedback = match clean_note {
                        Some(n) => StepFeedback::HumanRevision {
                            note: n,
                            prior_check_output: None,
                        },
                        None => StepFeedback::None,
                    };
                    self.spawn_driver(
                        writer,
                        None,
                        updated.clone(),
                        def,
                        workspace,
                        Some(session_meta),
                        workspace_root,
                        base_provider,
                        base_model,
                        effort,
                        feedback,
                    )?;
                }

                Ok(updated)
            }
            other => Err(WorkflowError::InvalidGateAnswer(format!(
                "Unsupported gate action '{other}'."
            ))),
        }
    }

    pub fn resume_interrupted_run(&self, run_id: &str) -> Result<WorkflowRunRecord, WorkflowError> {
        self.resume_run(run_id, false)
    }

    /// Resumes an `interrupted` run, or an `unknown` run only when `confirm_unknown` is `true`.
    pub fn resume_run(
        &self,
        run_id: &str,
        confirm_unknown: bool,
    ) -> Result<WorkflowRunRecord, WorkflowError> {
        let run = self
            .db
            .get_workflow_run(run_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::NotFound(format!("Workflow run '{run_id}' not found")))?;

        if run
            .idempotency_key
            .as_deref()
            .is_some_and(|key| key.starts_with("local-stack:"))
        {
            return Err(WorkflowError::InvalidState(
                "Inspect the interrupted plan in Stacks. Its workflow cannot restart separately."
                    .into(),
            ));
        }
        match run.status.as_str() {
            "interrupted" => {}
            "unknown" => {
                if !confirm_unknown {
                    return Err(WorkflowError::UnknownRequiresConfirmation {
                        message: format!(
                            "Workflow run '{run_id}' was interrupted during a side-effecting step and is in 'unknown' state. Reconcile external state and resend with confirm_unknown=true to resume."
                        ),
                        current_run: Box::new(run),
                    });
                }
            }
            other => {
                return Err(WorkflowError::InvalidState(format!(
                    "Workflow run '{run_id}' is '{other}', not interrupted or unknown."
                )));
            }
        }

        if self.turns.active_turn_id(&run.session_id).is_some()
            || self
                .db
                .has_blocking_workflow_run_excluding(&run.session_id, &run.id)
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

        self.check_frozen_selections(&def, &session_meta, &run)?;
        let workspace = self
            .db
            .get_workspace(&run.workspace_id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::WorkModeRequired(run.workspace_id.clone()))?;
        let workspace_root = resolve_effective_run_workspace(&run, &session_meta, &workspace)?;

        let resume_run_dir = run
            .run_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| run_dir_for(&self.data_dir, &run.id));
        let writer = self.admit_writer(
            &workspace,
            &def,
            &run.id,
            None,
            admission::Target::Existing(&workspace_root),
        )?;
        self.check_trigger_resume(&run, &workspace, &workspace_root, &resume_run_dir)?;
        {
            // A failed driver may still be delivering its failure hook.
            let active = self.active_runs.lock().unwrap();
            if active.contains_key(&run.session_id)
                || self.turns.active_turn_id(&run.session_id).is_some()
                || !self
                    .db
                    .claim_workflow_resume(&run)
                    .map_err(|e| WorkflowError::Storage(e.to_string()))?
            {
                return Err(WorkflowError::SessionBusy(
                    "The workflow changed or is still settling. Refresh before resuming.".into(),
                ));
            }
        }
        let _ = std::fs::remove_file(resume_run_dir.join("on_failure.ran"));

        let updated = self
            .db
            .get_workflow_run(&run.id)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .unwrap();
        if updated.status != "running" {
            // An abort won the race with resume.
            return Ok(updated);
        }

        let orch = load_orch_context(&resume_run_dir);
        update_workflow_delegation(
            &self.db,
            orch.delegation_id.as_deref(),
            DelegationStatus::Running,
            None,
            None,
        );

        self.sink.on_workflow_event(WorkflowEvent::RunUpdated {
            run: updated.clone(),
        });

        let base_provider = session_meta.active_provider.clone().unwrap_or_default();
        let base_model = session_meta
            .active_model
            .clone()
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
            writer,
            None,
            updated.clone(),
            def,
            workspace,
            Some(session_meta),
            workspace_root,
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

        if matches!(run.status.as_str(), "completed" | "aborted") {
            return Ok(run);
        }

        // An interrupted run can share a session with a newer chat or workflow.
        // Only its own driver knows which live turn (if any) it can cancel.
        if let Ok(map) = self.active_runs.lock() {
            if let Some(active) = map.get(&run.session_id) {
                if active.run_id == run.id {
                    active.cancel_tx.send_replace(true);
                }
            }
        }
        let mut aborted = self
            .db
            .abort_workflow_run_in_db(run_id, note)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .ok_or_else(|| WorkflowError::NotFound(format!("Workflow run '{run_id}' not found")))?;
        if aborted.status != "aborted" {
            // Completion beat the abort. Never run failure hooks for a successful run.
            return Ok(aborted);
        }

        if let (Ok(def), Ok(Some(ws))) = (
            serde_json::from_str::<WorkflowDefinition>(&aborted.definition_json),
            self.db.get_workspace(&aborted.workspace_id),
        ) {
            let run_dir = aborted
                .run_dir
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(|| run_dir_for(&self.data_dir, &aborted.id));
            let effective_root = aborted
                .worktree_path
                .as_deref()
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| PathBuf::from(&ws.root_path));
            let hook_base_env = {
                let cfg = self.config.read().unwrap();
                let sm = self.db.get_session_meta(&aborted.session_id).ok().flatten();
                build_run_base_env(
                    &cfg,
                    &ws,
                    &self.home_dir,
                    &self.data_dir,
                    &effective_root,
                    &aborted,
                    sm.as_ref(),
                )
            };
            let cur_step = def.steps.get(aborted.current_step_idx).map(|s| s.id());
            run_failure_hook_sync(
                &def,
                &hook_base_env,
                &aborted.id,
                &run_dir,
                &effective_root,
                "aborted",
                note.unwrap_or("run_aborted"),
                cur_step,
            );
            if aborted.worktree_path.is_some()
                && aborted.worktree_cleanup.as_deref() == Some("on_finish")
                && aborted.worktree_status.as_deref() != Some("cleaned")
            {
                cleanup_run_worktree_on_terminal_sync(
                    &self.db,
                    &self.worktrees,
                    &aborted,
                    &def,
                    Path::new(&ws.root_path),
                    true,
                );
                if let Ok(Some(reloaded)) = self.db.get_workflow_run(run_id) {
                    aborted = reloaded;
                }
            }
        }

        let run_dir_abort = aborted
            .run_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| run_dir_for(&self.data_dir, &aborted.id));
        let orch = load_orch_context(&run_dir_abort);
        update_workflow_delegation(
            &self.db,
            orch.delegation_id.as_deref(),
            DelegationStatus::Cancelled,
            None,
            note.map(String::from),
        );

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

        let Some(latest_plan_step) = run.steps.iter().rev().find(|sr| {
            sr.status == "completed"
                && plan_step_ids.contains(sr.step_id.as_str())
                && sr.assistant_message_id.is_some()
        }) else {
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
        validate_selection(provider_id, "").map_err(WorkflowError::InvalidDefinition)?;
        let pcfg = {
            let cfg = self.config.read().unwrap();
            let found = cfg.providers.get(provider_id).cloned();
            if let Some(ref p) = found {
                validate_provider(provider_id, p).map_err(WorkflowError::InvalidDefinition)?;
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
        validate_selection(&backend.id().0, "").map_err(WorkflowError::InvalidDefinition)?;
        let transport_kind = pcfg
            .as_ref()
            .map(|p| p.transport.clone())
            .unwrap_or_else(|| provider_id.to_string());
        Ok((backend, transport_kind, pcfg))
    }

    fn resolve_workflow_provider(
        &self,
        provider_id: &str,
        workspace: &WorkspaceRecord,
        workflow: &str,
    ) -> Result<(Arc<dyn crate::Backend>, Option<ProviderConfig>, bool), WorkflowError> {
        let (backend, _, provider) = self.resolve_provider(provider_id)?;
        let (backend, guarded_cli) = workflow_backend(
            backend,
            provider.as_ref(),
            &self.config.read().unwrap(),
            workspace,
            workflow,
        )?;
        Ok((backend, provider, guarded_cli))
    }

    /// Apply only explicit role assignments, after checking the catalog pin and
    /// before validating provider transitions or creating a session. Save both
    /// choices on the step so retries and gate resumes never consult live tiers.
    fn apply_provider_roles(
        &self,
        def: &mut WorkflowDefinition,
        req: &StartWorkflowRequest,
    ) -> Result<(), WorkflowError> {
        if req.provider_roles.is_empty() {
            return Ok(());
        }
        if req.lock_provider || managed::deadline(req.trigger_payload_json.as_deref()).is_some() {
            return Err(WorkflowError::InvalidDefinition(
                "provider_roles cannot be combined with lock_provider or managed claims.".into(),
            ));
        }

        let pinned_planner = def.has_plan_gate();
        let mut assigned = HashSet::new();
        for (idx, step) in def.steps.iter_mut().enumerate() {
            let WorkflowStepDef::Skill {
                id,
                provider_role: Some(role),
                provider,
                model,
                tier,
                ..
            } = step
            else {
                continue;
            };
            let Some(selected) = req.provider_roles.get(role) else {
                continue;
            };
            if idx == 0 && pinned_planner {
                return Err(WorkflowError::InvalidDefinition(
                    "A provider role cannot override the pinned read-only planner.".into(),
                ));
            }
            if selected.is_empty() || selected.trim() != selected {
                return Err(WorkflowError::InvalidDefinition(format!(
                    "Invalid provider ID for role '{role}'."
                )));
            }
            let (_, _, config) = self.resolve_provider(selected)?;
            let resolved = tier
                .and_then(|t| config.as_ref()?.tiers.resolve(t.as_str()))
                .ok_or_else(|| {
                    WorkflowError::InvalidDefinition(format!(
                        "Step '{id}' needs a tier configured for provider '{selected}' to assign role '{role}'."
                    ))
                })?;
            self.check_registered_model(selected, resolved)
                .map_err(WorkflowError::InvalidDefinition)?;
            *provider = Some(selected.clone());
            *model = Some(resolved.to_owned());
            assigned.insert(role.as_str());
        }
        for role in req.provider_roles.keys() {
            if !assigned.contains(role.as_str()) {
                return Err(WorkflowError::InvalidDefinition(format!(
                    "Workflow '{}' does not declare provider role '{role}'.",
                    def.id
                )));
            }
        }
        Ok(())
    }

    /// Freeze the effective model on each skill before checking provider transitions
    /// and saving the run, so a later decision does not change the model selection.
    fn resolve_step_models(
        &self,
        def: &mut WorkflowDefinition,
        run_provider: &str,
        run_model: &str,
        lock_provider: bool,
    ) -> Result<(), WorkflowError> {
        self.check_authored_models(def, run_provider)?;
        self.check_registered_model(run_provider, run_model)
            .map_err(WorkflowError::InvalidDefinition)?;
        if lock_provider {
            def.review_fallback = None;
        }
        let cfg = self.config.read().unwrap();
        for step in &mut def.steps {
            let WorkflowStepDef::Skill {
                id,
                provider,
                model,
                tier,
                ..
            } = step
            else {
                continue;
            };
            let selected = if lock_provider {
                run_provider
            } else {
                provider
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(run_provider)
            };
            let pinned = model
                .as_deref()
                .map(str::trim)
                .filter(|s| !lock_provider && !s.is_empty());
            let tiers = cfg.providers.get(selected).map(|p| &p.tiers);
            let tiered = tier.and_then(|t| tiers?.resolve(t.as_str()));
            let resolved = pinned.or(tiered).or_else(|| {
                if selected == run_provider {
                    Some(run_model)
                } else {
                    // Never forward the launch provider's model to a different provider.
                    tiers?.resolve("medium")
                }
            }).filter(|s| !s.trim().is_empty()).ok_or_else(|| {
                WorkflowError::InvalidDefinition(format!(
                    "Step '{id}' needs a model for provider '{selected}'. Select a model or configure its tiers."
                ))
            })?;
            self.check_registered_model(selected, resolved)
                .map_err(WorkflowError::InvalidDefinition)?;
            if let Some(p) = cfg.providers.get(selected) {
                validate_provider(selected, p).map_err(WorkflowError::InvalidDefinition)?;
            }
            *model = Some(resolved.to_owned());
            *provider = Some(selected.to_owned());
        }
        drop(cfg);
        self.freeze_review_fallback(def)
    }

    /// Pre-validates that a trigger's base provider and every installed non-exhausted
    /// candidate workflow (plus any explicit step providers) are valid and enabled before
    /// the trigger script runs — returning `(ready_workflows, missing_workflows)` so
    /// pull-style scripts never claim external leases for missing workflows.
    pub(crate) fn validate_trigger_readiness(
        &self,
        def: &super::schema::ResolvedTriggerDef,
        available_workflows: &[&str],
    ) -> Result<(Vec<String>, Vec<String>), String> {
        validate_selection(&def.trigger.provider, &def.trigger.model)?;
        let trigger_ws_root = def
            .trigger
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                def.trigger
                    .workspace_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .and_then(|id| self.db.get_workspace(id).ok().flatten())
                    .map(|w| PathBuf::from(w.root_path))
            });

        let mut ready_workflows = Vec::new();
        let mut missing_workflows = Vec::new();
        for wf_id in available_workflows {
            let Some((mut wf_def, _)) = self
                .scoped_definition(wf_id, trigger_ws_root.as_deref())
                .map_err(|error| {
                format!("Trigger '{}' preflight failed: {error}", def.trigger_id)
            })?
            else {
                missing_workflows.push((*wf_id).to_string());
                continue;
            };
            if wf_def.uses_skills() {
                self.resolve_provider(&def.trigger.provider)
                    .map_err(|e| format!("Trigger '{}' preflight failed: {e}", def.trigger_id))?;
                self.resolve_step_models(
                    &mut wf_def,
                    &def.trigger.provider,
                    &def.trigger.model,
                    def.trigger.lock_provider,
                )
                .map_err(|e| e.to_string())?;
            }
            wf_def.validate(Some(&def.trigger.provider)).map_err(|e| {
                format!(
                    "Trigger '{}' workflow '{}' failed validation for provider '{}': {e}",
                    def.trigger_id, wf_id, def.trigger.provider
                )
            })?;
            if !def.trigger.lock_provider {
                for step in &wf_def.steps {
                    if let WorkflowStepDef::Skill {
                        id: step_id,
                        provider: Some(step_prov),
                        ..
                    } = step
                    {
                        let trimmed = step_prov.trim();
                        if !trimmed.is_empty() {
                            self.resolve_provider(trimmed).map_err(|e| {
                                format!(
                                    "Trigger '{}' workflow '{}' step '{}' provider unavailable: {e}",
                                    def.trigger_id, wf_id, step_id
                                )
                            })?;
                        }
                    }
                }
            }
            ready_workflows.push((*wf_id).to_string());
        }
        if !available_workflows.is_empty() && ready_workflows.is_empty() {
            return Err(format!(
                "Trigger '{}' has no installed candidate workflows ({})",
                def.trigger_id,
                available_workflows.join(", ")
            ));
        }
        Ok((ready_workflows, missing_workflows))
    }

    /// Runs a workflow's `[on_failure]` hook — or the trigger's `[trigger.on_start_failure]`
    /// fallback when the workflow definition is missing or omits `[on_failure]` — so
    /// pull-based triggers can release external leases immediately on start failures.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_start_failure_hook(
        &self,
        workflow_id: &str,
        workspace_id: &str,
        payload_json: Option<&str>,
        reason: &str,
        fallback_hook: Option<&super::schema::FailureHookDef>,
    ) {
        let Ok(Some(ws)) = self.db.get_workspace(workspace_id) else {
            return;
        };
        let workspace_root = PathBuf::from(&ws.root_path);
        if !workspace_root.is_dir() {
            return;
        }
        let hook = self
            .find_definition_for_workspace(workflow_id, Some(&workspace_root))
            .and_then(|def| def.on_failure)
            .or_else(|| fallback_hook.cloned());
        let Some(hook) = hook else {
            return;
        };
        self.notify_start_failure(workflow_id, &ws, payload_json, reason, &hook, None)
            .await;
    }

    /// A poll that loses capacity before launch belongs to the trigger's
    /// workspace. Use the operator's hook without loading code from the event.
    pub(crate) async fn notify_start_failure(
        &self,
        workflow_id: &str,
        ws: &WorkspaceRecord,
        payload_json: Option<&str>,
        reason: &str,
        hook: &super::schema::FailureHookDef,
        acknowledgement_file: Option<&Path>,
    ) -> bool {
        let workspace_root = PathBuf::from(&ws.root_path);
        let synthetic_id = format!("start-fail-{}", new_id());
        let run_dir = run_dir_for(&self.data_dir, &synthetic_id);
        if std::fs::create_dir_all(&run_dir).is_err() {
            return false;
        }
        if let Some(payload) = payload_json {
            if write_file_atomic(&run_dir.join("trigger.json"), payload.as_bytes()).is_err() {
                return false;
            }
        }
        let base_env = {
            let cfg = self.config.read().unwrap();
            let mut env = crate::config::resolve_workspace_env(
                &cfg,
                ws,
                &self.home_dir,
                &self.data_dir,
                &workspace_root,
            );
            if let Some(path) = acknowledgement_file {
                env.insert(
                    "COCKPIT_TRIGGER_ACK_FILE".into(),
                    path.display().to_string(),
                );
            }
            env.insert("COCKPIT_RUN_ID".into(), synthetic_id.clone());
            env.insert("COCKPIT_WORKFLOW_ID".into(), workflow_id.to_string());
            env.insert("COCKPIT_RUN_DIR".into(), run_dir.display().to_string());
            env.insert(
                "COCKPIT_WORKSPACE_ROOT".into(),
                workspace_root.display().to_string(),
            );
            env.insert("COCKPIT_BASE_REPO_ROOT".into(), ws.root_path.clone());
            env
        };
        run_hook_command_async(
            hook,
            workflow_id,
            &base_env,
            &synthetic_id,
            &run_dir,
            &workspace_root,
            "start_failed",
            reason,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_driver(
        &self,
        writer: Option<crate::store::admission::WriterHold>,
        failure_receipt: Option<diagnostics::FailureReceipt>,
        initial_run: WorkflowRunRecord,
        mut def: WorkflowDefinition,
        workspace: WorkspaceRecord,
        session_meta: Option<SessionMeta>,
        workspace_root: PathBuf,
        base_provider: String,
        base_model: String,
        default_effort: Option<String>,
        initial_feedback: StepFeedback,
    ) -> Result<(), WorkflowError> {
        // Rebuild the approved artifact on every continuation, including after
        // process death between committing the answer and writing the file.
        if def.has_plan_gate() && initial_run.current_step_idx >= 2 {
            let dir = run_dir_for(&self.data_dir, &initial_run.id);
            let path = step_latest_dir(&dir, approval::PLAN_GATE).join("decision.json");
            if let Err(e) = approval::approved_decision(&initial_run)
                .and_then(|json| write_file_atomic(&path, json.as_bytes()))
            {
                self.db
                    .set_workflow_run_state(
                        &initial_run.id,
                        "interrupted",
                        initial_run.current_step_idx,
                        None,
                        None,
                    )
                    .map_err(|err| WorkflowError::Storage(err.to_string()))?;
                if let Ok(Some(run)) = self.db.get_workflow_run(&initial_run.id) {
                    self.sink
                        .on_workflow_event(WorkflowEvent::RunUpdated { run });
                }
                return Err(WorkflowError::Storage(e));
            }
        }
        // A paused run can still carry the old editor's severity values in its snapshot.
        def.normalize_finding_filters();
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
        let worktrees = self.worktrees.clone();
        let home_dir = self.home_dir.clone();
        let data_dir = self.data_dir.clone();
        let sink = self.sink.clone();

        tokio::spawn(async move {
            let _guard = guard;
            let _writer = writer;
            let run_id = initial_run.id.clone();
            let session_id = initial_run.session_id.clone();
            let local_read_only = initial_run
                .idempotency_key
                .as_deref()
                .is_some_and(|key| key.starts_with("local-stack:read_only:"));
            // Gate continuations have no live receipt. Keep enforcing the pinned
            // policy even then, without trusting saved text as proof of failure.
            let stack_policy = initial_run
                .idempotency_key
                .as_deref()
                .and_then(|key| key.strip_prefix("local-stack:write:"))
                .and_then(|suffix| suffix.split_once(':'))
                .map(|(id, _)| db.local(id));
            let isolate = failure_receipt.is_some()
                || stack_policy.as_ref().is_some_and(|saved| {
                    saved
                        .as_ref()
                        .map_or(true, |job| job.snapshot.request.isolate_guarded_failure)
                });
            let pinned_steps = stack_policy
                .as_ref()
                .and_then(|saved| saved.as_ref().ok())
                .and_then(|job| job.snapshot.isolation_steps.as_ref());
            let base_repo_root = PathBuf::from(&workspace.root_path);
            let (mut base_env, review_env) = {
                let cfg = config.read().unwrap();
                let base = build_run_base_env(
                    &cfg,
                    &workspace,
                    &home_dir,
                    &data_dir,
                    &workspace_root,
                    &initial_run,
                    session_meta.as_ref(),
                );
                // Use only trusted host defaults for the policy process. A workspace
                // override must not replace its executable, endpoint or interpreter.
                let policy: BTreeMap<_, _> = cfg
                    .workspace_defaults
                    .env
                    .iter()
                    .map(|(k, v)| {
                        let value = crate::config::expand_env_value(
                            v,
                            &home_dir,
                            &data_dir,
                            &workspace_root,
                            &base_repo_root,
                        );
                        (k.clone(), value)
                    })
                    .collect();
                (base, policy)
            };
            if review_env.contains_key("WORKFLOW_REVIEW_GUARD") {
                base_env.insert("COCKPIT_REVIEW_GUARD_VERSION".into(), "1".into());
            }
            let run_dir = initial_run
                .run_dir
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(|| run_dir_for(&data_dir, &run_id));
            let _ = std::fs::create_dir_all(run_dir.join("steps"));
            let orch = load_orch_context(&run_dir);

            let authority = authority::Authority::new(
                &config.read().unwrap(),
                &workspace,
                &home_dir,
                &data_dir,
                &workspace_root,
                &initial_run,
                &run_dir,
            );
            let mut step_idx = initial_run.current_step_idx;
            let mut pending_feedback = initial_feedback;
            // Only the immediately following iteration can switch reviewers.
            // A resume, revision or ordinary re-review starts with the primary.
            let mut pending_reviewer = None;
            // Callers enforce per-step limits first. Only workflows with an
            // explicit shared limit need a durable reservation as well.
            let reserve_repair = |step: &str| {
                let Some(limit) = def.max_auto_repairs else {
                    return true;
                };
                db.claim_auto_repair(&run_id, step, limit)
                    .unwrap_or_else(|_| {
                        eprintln!("Cannot reserve a repair for {run_id}. Escalating.");
                        false
                    })
            };

            while step_idx < def.steps.len() {
                if *cancel_rx.borrow() || authority.expired() {
                    if let Ok(Some(mut aborted)) = db.abort_workflow_run_in_db(&run_id, None) {
                        run_failure_hook_async(
                            &def,
                            &base_env,
                            &run_id,
                            &run_dir,
                            &workspace_root,
                            "aborted",
                            "cancelled",
                            def.steps.get(step_idx).map(|s| s.id()),
                        )
                        .await;
                        cleanup_run_worktree_on_terminal_async(
                            &db,
                            &worktrees,
                            &aborted,
                            &def,
                            &base_repo_root,
                            true,
                        )
                        .await;
                        if let Ok(Some(reloaded)) = db.get_workflow_run(&run_id) {
                            aborted = reloaded;
                        }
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
                        description,
                        form,
                        items_from,
                        choices,
                        revise_to,
                        skip_when,
                    } => {
                        let attempt = db.count_step_attempts(&run_id, id).unwrap_or(0) + 1;
                        let payload = match build_gate_payload(
                            &run_id,
                            Some(&run_dir),
                            title,
                            *form,
                            items_from.as_deref(),
                            choices,
                            description.as_deref(),
                        ) {
                            Ok(p) => p,
                            Err(err) => {
                                park_escalation_gate(
                                    &db,
                                    &sink,
                                    &run_id,
                                    &session_id,
                                    step_idx,
                                    &format!("{id}_payload_escalation"),
                                    &format!("Escalation: {title} payload invalid"),
                                    attempt,
                                    revise_to.as_deref(),
                                    GateForm::Approve,
                                    None,
                                    None,
                                    None,
                                    Some(&err),
                                );
                                return;
                            }
                        };

                        let payload_json = serde_json::to_string(&payload).ok();
                        let latest_dir = step_latest_dir(&run_dir, id);
                        let latest_dir_str = latest_dir.display().to_string();

                        // Evaluate optional `skip_when` condition.
                        if skip_when
                            .as_ref()
                            .is_some_and(|cond| should_skip_gate(Some(&run_dir), cond))
                        {
                            let auto_answer = build_auto_skip_answer(*form, &payload);
                            let answer_json = serde_json::to_string(&auto_answer).ok();
                            let _ = write_decision_json(&run_dir, id, *form, &auto_answer, true);
                            let Ok(gate_rec) = db.create_workflow_step_run_full(
                                &run_id,
                                &session_id,
                                step_idx,
                                id,
                                title,
                                "gate",
                                attempt,
                                false,
                                revise_to.as_deref(),
                                "skipped",
                                None,
                                None,
                                None,
                                Some(form.as_str()),
                                payload_json.as_deref(),
                                Some(&latest_dir_str),
                                false,
                            ) else {
                                return;
                            };
                            let _ = db.finish_skipped_gate(
                                &gate_rec.id,
                                auto_answer.note.as_deref(),
                                answer_json.as_deref(),
                            );
                            if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                            }
                            step_idx += 1;
                            continue;
                        }

                        let Ok(gate_rec) = db.create_workflow_step_run_full(
                            &run_id,
                            &session_id,
                            step_idx,
                            id,
                            title,
                            "gate",
                            attempt,
                            false,
                            revise_to.as_deref(),
                            "awaiting_decision",
                            None,
                            None,
                            None,
                            Some(form.as_str()),
                            payload_json.as_deref(),
                            Some(&latest_dir_str),
                            false,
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
                            update_workflow_delegation(
                                &db,
                                orch.delegation_id.as_deref(),
                                DelegationStatus::Paused,
                                None,
                                None,
                            );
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
                        instructions,
                        sandbox,
                        fresh_context,
                        captures_plan,
                        include_diff,
                        provider,
                        provider_role: _,
                        model,
                        tier: _,
                        verify: _,
                        network,
                        inputs,
                        output,
                        required_artifacts,
                        timeout_secs,
                        side_effecting,
                    } => {
                        let attempt = db.count_step_attempts(&run_id, id).unwrap_or(0) + 1;
                        let attempt_dir = step_attempt_dir(&run_dir, id, attempt);
                        let _ = std::fs::create_dir_all(&attempt_dir);
                        let attempt_dir_str = attempt_dir.display().to_string();

                        let review_policy = def.review_fallback.as_ref().filter(|_| id == "review");
                        let retrying_review = pending_reviewer.is_some();
                        let (eff_provider, eff_model) =
                            pending_reviewer.take().unwrap_or_else(|| {
                                (
                                    provider
                                        .as_deref()
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or(&base_provider)
                                        .to_string(),
                                    model
                                        .as_deref()
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or(&base_model)
                                        .to_string(),
                                )
                            });

                        let require_guarded =
                            isolate && pinned_steps.is_none_or(|steps| steps.contains(id));
                        let backend_and_transport = {
                            let pcfg = config.read().unwrap().providers.get(&eff_provider).cloned();
                            if validate_explicit_selection(&eff_provider, &eff_model).is_err()
                                || pcfg.as_ref().is_some_and(|p| {
                                    !p.enabled || validate_provider(&eff_provider, p).is_err()
                                })
                            {
                                None
                            } else {
                                let b = registry.read().unwrap().get(&eff_provider);
                                b.and_then(|backend| {
                                    backend.validate_model(&eff_model).ok()?;
                                    let (backend, guarded_cli) = workflow_backend(
                                        backend,
                                        pcfg.as_ref(),
                                        &config.read().unwrap(),
                                        &workspace,
                                        &def.id,
                                    )
                                    .ok()?;
                                    if guarded_cli && *network {
                                        return None;
                                    }
                                    // A native Codex CLI cannot enforce the triggered review's
                                    // strict read-only policy. Preserve a host-selected guarded
                                    // CLI, otherwise use its isolated subscription transport
                                    // for this one fallback turn only.
                                    #[cfg(unix)]
                                    let (backend, pcfg) = if retrying_review
                                        && !guarded_cli
                                        && backend.supports_native_workflow()
                                        && pcfg.as_ref().is_some_and(|p| p.transport == "codex_cli")
                                    {
                                        let mut guarded_cfg = pcfg?;
                                        guarded_cfg.transport = "codex_guarded".into();
                                        let guarded_backend =
                                            crate::adapters::build_backend_for_config(
                                                &eff_provider,
                                                &guarded_cfg,
                                            )?;
                                        (guarded_backend, Some(guarded_cfg))
                                    } else {
                                        (backend, pcfg)
                                    };
                                    backend.validate_model(&eff_model).ok()?;
                                    let guarded = crate::supports_guarded_failure_isolation(
                                        backend.as_ref(),
                                        pcfg.as_ref(),
                                    );
                                    if isolate && guarded != require_guarded {
                                        return None;
                                    }
                                    if (require_guarded || backend.guarded_transport().is_some())
                                        && (!guarded || *network)
                                    {
                                        return None;
                                    }
                                    let transport = pcfg
                                        .as_ref()
                                        .map(|p| p.transport.clone())
                                        .unwrap_or_else(|| eff_provider.clone());
                                    let effort = default_effort
                                        .clone()
                                        .or_else(|| pcfg.and_then(|p| p.default_effort));
                                    Some((backend, transport, effort, guarded, guarded_cli))
                                })
                            }
                        };

                        // A replacement backend must still enforce read-only decisions
                        // after a gate or restart, even if preview used a different one.
                        let backend_and_transport =
                            backend_and_transport.filter(|(backend, _, _, _, _)| {
                                if (local_read_only || review_policy.is_some())
                                    && (*sandbox != SandboxPolicy::ReadOnly
                                        || !backend.capabilities().supports_readonly_sandbox)
                                {
                                    return false;
                                }
                                step_idx != 0
                                    || !def.has_plan_gate()
                                    || backend.capabilities().supports_readonly_sandbox
                            });
                        let Ok(Some(current_run)) = db.get_workflow_run(&run_id) else {
                            return;
                        };
                        let fallback = review_policy.filter(|_| {
                            !retrying_review
                                && !isolate
                                && count_failed_steps_since_last_gate(&current_run, "skill", id)
                                    == 0
                        });

                        let Ok(mut step_rec) = db.create_workflow_step_run_full(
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
                            None,
                            None,
                            Some(&attempt_dir_str),
                            *side_effecting,
                        ) else {
                            return;
                        };

                        let Some((backend, transport_kind, effort, guarded, guarded_cli)) =
                            backend_and_transport
                        else {
                            let _ = db.fail_workflow_skill(
                                &step_rec.id,
                                None,
                                &diagnostics::describe("backend_unavailable"),
                            );
                            let _ = db.set_workflow_run_state(
                                &run_id,
                                "interrupted",
                                step_idx,
                                None,
                                None,
                            );
                            run_failure_hook_async(
                                &def,
                                &base_env,
                                &run_id,
                                &run_dir,
                                &workspace_root,
                                "interrupted",
                                "backend_unavailable",
                                Some(id.as_str()),
                            )
                            .await;
                            if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                            }
                            return;
                        };

                        let guarded_tools = guarded || guarded_cli;
                        let feedback = std::mem::replace(&mut pending_feedback, StepFeedback::None);
                        let skill_dirs = config.read().unwrap().skill_dirs.clone();
                        let mut turn_input = match build_skill_turn_input(
                            &db,
                            &home_dir,
                            &workspace_root,
                            &skill_dirs,
                            &current_run,
                            Some(&run_dir),
                            Some(&attempt_dir),
                            &def,
                            id,
                            title,
                            skill.as_deref(),
                            prompt,
                            instructions,
                            *sandbox,
                            *fresh_context || guarded_cli,
                            *captures_plan,
                            *include_diff,
                            orch.stack_paths
                                .as_deref()
                                .filter(|_| !local_read_only)
                                .map(|paths| (base_repo_root.as_path(), paths)),
                            inputs,
                            output.as_ref(),
                            required_artifacts,
                            attempt,
                            &eff_provider,
                            &transport_kind,
                            guarded_tools,
                            &eff_model,
                            effort,
                            &feedback,
                        )
                        .await
                        {
                            Ok(ti) => ti,
                            Err(err) => {
                                let _ = db.finish_workflow_step_check(
                                    &step_rec.id,
                                    "failed",
                                    None,
                                    &err,
                                );
                                park_escalation_gate(
                                    &db,
                                    &sink,
                                    &run_id,
                                    &session_id,
                                    step_idx,
                                    &format!("{id}_input_escalation"),
                                    &format!("Escalation: {title} input missing"),
                                    attempt,
                                    Some(id.as_str()),
                                    GateForm::Approve,
                                    None,
                                    None,
                                    None,
                                    Some(&err),
                                );
                                return;
                            }
                        };
                        turn_input.network_access =
                            *network && *sandbox == SandboxPolicy::WorkspaceWrite;
                        turn_input.workspace_root_override = Some(workspace_root.clone());
                        turn_input.env = build_step_env(
                            &base_env,
                            &run_id,
                            id,
                            attempt,
                            &run_dir,
                            &attempt_dir,
                            &workspace_root,
                        );

                        // Keep credentials and host variables out of file turns.
                        // Scope comes from the claim or the saved stack preview.
                        if guarded_tools {
                            turn_input.env.clear();
                            if let Some(host) = config.read().unwrap().workspaces.get(&workspace.id)
                            {
                                if !host.guarded_ci_files.is_empty() {
                                    turn_input.env.insert(
                                        "COCKPIT_GUARDED_CI_FILES".into(),
                                        serde_json::json!(&host.guarded_ci_files).to_string(),
                                    );
                                }
                            }
                            if let Some(scope) = managed::write_scope(&initial_run, &orch) {
                                turn_input.env.insert("COCKPIT_WRITE_SCOPE".into(), scope);
                            }
                        }
                        let (step_profile, step_overrides, has_explicit_policy) = {
                            let cfg = config.read().unwrap();
                            match resolve_step_permissions(
                                &cfg,
                                &db,
                                Some(&session_id),
                                &workspace,
                                orch.permission_profile.as_deref(),
                                *sandbox,
                                (initial_run.trigger_dedupe_key.is_none()
                                    && (initial_run.trigger_payload_json.is_none()
                                        || orch.stack_paths.is_some())
                                    && backend.supports_native_workflow())
                                .then_some(eff_provider.as_str()),
                            ) {
                                Ok(res) => res,
                                Err(err_msg) => {
                                    let _ = db.fail_workflow_skill(&step_rec.id, None, &err_msg);
                                    let _ = db.set_workflow_run_state(
                                        &run_id,
                                        "interrupted",
                                        step_idx,
                                        None,
                                        None,
                                    );
                                    update_workflow_delegation(
                                        &db,
                                        orch.delegation_id.as_deref(),
                                        DelegationStatus::Failed,
                                        None,
                                        Some(err_msg),
                                    );
                                    if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                        sink.on_workflow_event(WorkflowEvent::RunUpdated {
                                            run: r,
                                        });
                                    }
                                    return;
                                }
                            }
                        };

                        let backend_caps = backend.capabilities();
                        let enforce_strict = has_explicit_policy
                            || !backend_caps.sandbox.limitations.is_empty()
                            || backend_caps.sandbox != SandboxCapabilities::default();
                        if enforce_strict {
                            let effective_for_check = match step_overrides {
                                Some(ref ovr) => step_profile.with_overrides(ovr),
                                None => step_profile.clone(),
                            };
                            if let Err(gaps) =
                                check_enforcement(&effective_for_check, &backend_caps.sandbox)
                            {
                                let err_msg = format!(
                                    "Strict permission enforcement failed for profile '{}': {}",
                                    effective_for_check.name,
                                    gaps.join("; ")
                                );
                                let _ = db.fail_workflow_skill(&step_rec.id, None, &err_msg);
                                let _ = db.set_workflow_run_state(
                                    &run_id,
                                    "interrupted",
                                    step_idx,
                                    None,
                                    None,
                                );
                                update_workflow_delegation(
                                    &db,
                                    orch.delegation_id.as_deref(),
                                    DelegationStatus::Failed,
                                    None,
                                    Some(err_msg),
                                );
                                if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                    sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                                }
                                return;
                            }
                        }

                        let step_reservation_id = if let Some(ref mid) = orch.milestone_id {
                            match db.reserve_budget_capacity(
                                mid,
                                orch.delegation_id.as_deref(),
                                &format!("workflow:{run_id}:{id}:{attempt}"),
                                0,
                                0.0,
                            ) {
                                Ok(BudgetReservationOutcome::Allowed {
                                    reservation_id, ..
                                }) => Some(reservation_id),
                                Ok(BudgetReservationOutcome::Blocked { reason }) => {
                                    let _ = db.fail_workflow_skill(&step_rec.id, None, &reason);
                                    let _ = db.set_workflow_run_state(
                                        &run_id,
                                        "interrupted",
                                        step_idx,
                                        None,
                                        None,
                                    );
                                    update_workflow_delegation(
                                        &db,
                                        orch.delegation_id.as_deref(),
                                        DelegationStatus::Failed,
                                        None,
                                        Some(reason),
                                    );
                                    if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                        sink.on_workflow_event(WorkflowEvent::RunUpdated {
                                            run: r,
                                        });
                                    }
                                    return;
                                }
                                Err(err) => {
                                    let _ = db.fail_workflow_skill(
                                        &step_rec.id,
                                        None,
                                        &err.to_string(),
                                    );
                                    return;
                                }
                            }
                        } else {
                            None
                        };

                        let step_deadline = {
                            let cfg = config.read().unwrap();
                            let p_timeouts = cfg
                                .providers
                                .get(&eff_provider)
                                .and_then(|p| p.timeouts.as_ref());
                            let base = cfg.timeouts.resolve_deadline(
                                &TimeoutSource::WorkflowStep,
                                orch.timeouts.as_ref(),
                                p_timeouts,
                            );
                            if orch.timeouts.is_some() {
                                base.merge_with_fallback(&DeadlineConfig::new(
                                    None,
                                    Some(*timeout_secs),
                                ))
                            } else if *timeout_secs != 600 || base.total_secs.is_none() {
                                DeadlineConfig::new(base.inactivity_secs, Some(*timeout_secs))
                            } else {
                                base
                            }
                        };
                        let watchdog = Arc::new(ActivityWatchdog::from_deadline(&step_deadline));

                        turn_input.timeouts = Some(step_deadline);
                        if matches!(
                            transport_kind.as_str(),
                            "codex_cli" | "codex_guarded" | "codex"
                        ) {
                            turn_input.codex_fast_until = orch.codex_fast_until;
                            turn_input.codex_standard_speed = orch.codex_standard_speed;
                        }
                        if guarded_tools {
                            let cfg = config.read().unwrap();
                            if guarded
                                && *sandbox == SandboxPolicy::ReadOnly
                                && review_guard::is_review(
                                    &review_env,
                                    id,
                                    skill.as_deref(),
                                    output.as_ref(),
                                )
                            {
                                if let Some(host) = cfg.workspaces.get(&workspace.id) {
                                    turn_input.review_checks = host.review_checks.clone();
                                }
                            }
                            let policy = cfg.tool_limits.resolve_policy(
                                &eff_provider,
                                "guarded_workflow",
                                cfg.providers
                                    .get(&eff_provider)
                                    .and_then(|p| p.tool_limits.as_ref()),
                                turn_input.tool_limits.as_ref(),
                            );
                            turn_input.tool_limits = Some(crate::config::ToolLimitPolicy {
                                max_rounds: Some(policy.max_rounds),
                                on_limit: Some(policy.on_limit),
                            });
                        }
                        turn_input.permission_profile = Some(step_profile);
                        turn_input.permission_overrides = step_overrides;
                        turn_input.milestone_id = orch.milestone_id.clone();
                        turn_input.delegation_id = orch.delegation_id.clone();
                        turn_input.role_name = Some("workflow".into());
                        turn_input.stage = Some(id.clone());

                        let warns_unsandboxed_readonly = *sandbox == SandboxPolicy::ReadOnly
                            && !backend_caps.supports_readonly_sandbox;
                        let usage_granularity = backend_caps.usage_granularity;
                        if review_policy.is_some() {
                            turn_input.user_text.push_str(review_fallback::NO_TOOLS);
                        }
                        let stop_review = |reason: &str| {
                            if reason == diagnostics::REVIEW_STOP {
                                if let Some(receipt) = &failure_receipt {
                                    let _ = receipt.set((step_rec.id.clone(), "review_limit"));
                                }
                            }
                            review_guard::stop(&db, sink.as_ref(), &run_id, &step_rec.id, reason);
                        };
                        let review = match review_guard::Guard::reserve(
                            &review_env,
                            &initial_run,
                            id,
                            skill.as_deref(),
                            output.as_ref(),
                            &mut turn_input.user_text,
                        )
                        .await
                        {
                            Ok(guard) => guard,
                            Err(reason) => {
                                if let Some(ref res_id) = step_reservation_id {
                                    let _ = db.release_budget_reservation(res_id);
                                }
                                stop_review(reason);
                                return;
                            }
                        };
                        if review.is_some() && *cancel_rx.borrow() {
                            if let Some(ref res_id) = step_reservation_id {
                                let _ = db.release_budget_reservation(res_id);
                            }
                            if let Some(guard) = review {
                                let _ = guard.report(None).await;
                            }
                            stop_review("Cancelled");
                            return;
                        }
                        let step_began = std::time::Instant::now();

                        let valid = authority.verify().await;
                        if !valid || *cancel_rx.borrow() {
                            // No provider dispatch occurred.
                            if let Some(ref reservation) = step_reservation_id {
                                let _ = db.release_budget_reservation(reservation);
                            }
                            if !valid {
                                authority::pause(
                                    &db,
                                    &sink,
                                    &run_id,
                                    &step_rec.id,
                                    step_idx,
                                    false,
                                );
                            }
                            return;
                        }
                        let mut started = match turns.start_turn(backend, turn_input) {
                            Ok(s) => s,
                            Err(err) => {
                                if let Some(ref res_id) = step_reservation_id {
                                    let _ = db.release_budget_reservation(res_id);
                                }
                                if let Some(guard) = review {
                                    if let Err(reason) = guard.report(None).await {
                                        stop_review(reason);
                                        return;
                                    }
                                }
                                let _ = db.fail_workflow_skill(
                                    &step_rec.id,
                                    None,
                                    &diagnostics::start_error(&err),
                                );
                                let _ = db.set_workflow_run_state(
                                    &run_id,
                                    "interrupted",
                                    step_idx,
                                    None,
                                    None,
                                );
                                run_failure_hook_async(
                                    &def,
                                    &base_env,
                                    &run_id,
                                    &run_dir,
                                    &workspace_root,
                                    "interrupted",
                                    "turn_start_failed",
                                    Some(id.as_str()),
                                )
                                .await;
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
                        let watchdog_for_events = watchdog.clone();
                        let events_forwarder = tokio::spawn(async move {
                            let mut diagnostic = None;
                            let mut isolated = None;
                            let mut provider_failure = false;
                            let mut latest_usage: Option<StepUsageSnapshot> = None;
                            while let Some(mut env) = started.events.recv().await {
                                match &env.event {
                                    TurnEvent::TextDelta { .. }
                                    | TurnEvent::ReasoningDelta { .. }
                                    | TurnEvent::ToolCallStart { .. }
                                    | TurnEvent::ToolCallResult { .. } => {
                                        watchdog_for_events.record_progress();
                                    }
                                    TurnEvent::UsageReport {
                                        input,
                                        output,
                                        cache_read,
                                        cache_write,
                                        reasoning,
                                        ..
                                    } => {
                                        watchdog_for_events.record_progress();
                                        latest_usage = Some(StepUsageSnapshot {
                                            input: *input,
                                            output: *output,
                                            cache_read: *cache_read,
                                            cache_write: *cache_write,
                                            reasoning: *reasoning,
                                        });
                                    }
                                    _ => {}
                                }
                                if let TurnEvent::TurnError { code, message, .. } = &env.event {
                                    isolated = diagnostics::isolation_code(code);
                                    provider_failure = !message.starts_with("model_policy:")
                                        && review_fallback::terminal_failure(code);
                                }
                                if let Some(detail) = diagnostics::sanitize(&mut env.event) {
                                    diagnostic = Some(detail);
                                }
                                sink_for_events.on_turn_event(env);
                            }
                            (diagnostic, latest_usage, isolated, provider_failure)
                        });

                        enum SkillWait {
                            Done(Option<crate::TurnOutcome>),
                            TimedOut(TimeoutKind),
                            Revoked,
                            Cancelled,
                        }

                        let wait = tokio::select! {
                            res = &mut started.completion => SkillWait::Done(res.ok()),
                            _ = authority.revoked() => {
                                turns.cancel_turn(&session_id, &started.assistant_message.id);
                                let _ = started.completion.await;
                                SkillWait::Revoked
                            }
                            kind = watchdog.wait_expired() => {
                                turns.cancel_turn(&session_id, &started.assistant_message.id);
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(2),
                                    &mut started.completion,
                                )
                                .await;
                                SkillWait::TimedOut(kind)
                            }
                            _ = wait_cancelled(&mut cancel_rx) => {
                                turns.cancel_turn(&session_id, &started.assistant_message.id);
                                let _ = started.completion.await;
                                SkillWait::Cancelled
                            }
                        };
                        let (diagnostic, latest_usage, isolated, provider_failure) =
                            events_forwarder.await.unwrap_or_default();
                        let step_duration_ms = step_began.elapsed().as_millis() as u64;

                        if matches!(wait, SkillWait::Cancelled) || *cancel_rx.borrow() {
                            if let Some(ref mid) = orch.milestone_id {
                                let cfg_ro = config.read().unwrap().clone();
                                let cost = record_step_milestone_usage(
                                    &db,
                                    &cfg_ro,
                                    mid,
                                    orch.delegation_id.as_deref(),
                                    &session_id,
                                    Some(&started.assistant_message.id),
                                    &eff_provider,
                                    &eff_model,
                                    id,
                                    AttemptStatus::Cancelled,
                                    attempt > 1,
                                    latest_usage.as_ref(),
                                    usage_granularity,
                                    step_duration_ms,
                                );
                                if let Some(ref res_id) = step_reservation_id {
                                    let _ = db.settle_budget_reservation(
                                        res_id,
                                        latest_usage.as_ref().map(|u| u.total_tokens()),
                                        cost,
                                        latest_usage.is_some(),
                                    );
                                }
                            }
                            update_workflow_delegation(
                                &db,
                                orch.delegation_id.as_deref(),
                                DelegationStatus::Cancelled,
                                None,
                                Some("Workflow cancelled".into()),
                            );
                            if let Some(guard) = review {
                                let _ = guard.report(None).await;
                            }
                            if let Ok(Some(aborted)) = db.abort_workflow_run_in_db(&run_id, None) {
                                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: aborted });
                            }
                            return;
                        }

                        let revoked =
                            matches!(wait, SkillWait::Revoked) || !authority.verify().await;
                        if revoked {
                            if let Some(ref mid) = orch.milestone_id {
                                let cost = record_step_milestone_usage(
                                    &db,
                                    &config.read().unwrap().clone(),
                                    mid,
                                    orch.delegation_id.as_deref(),
                                    &session_id,
                                    Some(&started.assistant_message.id),
                                    &eff_provider,
                                    &eff_model,
                                    id,
                                    AttemptStatus::Cancelled,
                                    attempt > 1,
                                    latest_usage.as_ref(),
                                    usage_granularity,
                                    step_duration_ms,
                                );
                                if let Some(ref reservation) = step_reservation_id {
                                    let _ = db.settle_budget_reservation(
                                        reservation,
                                        latest_usage.as_ref().map(|u| u.total_tokens()),
                                        cost,
                                        latest_usage.is_some(),
                                    );
                                }
                            }
                            update_workflow_delegation(
                                &db,
                                orch.delegation_id.as_deref(),
                                DelegationStatus::Paused,
                                None,
                                Some("Ownership lost".into()),
                            );
                            authority::pause(&db, &sink, &run_id, &step_rec.id, step_idx, true);
                            return;
                        }
                        if let SkillWait::TimedOut(kind) = wait {
                            let timeout_msg = diagnostics::timeout(
                                step_deadline
                                    .total_secs
                                    .or(step_deadline.inactivity_secs)
                                    .unwrap_or(*timeout_secs),
                            );
                            if let Some(ref mid) = orch.milestone_id {
                                let cfg_ro = config.read().unwrap().clone();
                                let cost = record_step_milestone_usage(
                                    &db,
                                    &cfg_ro,
                                    mid,
                                    orch.delegation_id.as_deref(),
                                    &session_id,
                                    Some(&started.assistant_message.id),
                                    &eff_provider,
                                    &eff_model,
                                    id,
                                    AttemptStatus::TimedOut,
                                    attempt > 1,
                                    latest_usage.as_ref(),
                                    usage_granularity,
                                    step_duration_ms,
                                );
                                if let Some(ref res_id) = step_reservation_id {
                                    let total_tok = latest_usage.as_ref().map(|u| u.total_tokens());
                                    let _ = db.settle_budget_reservation(
                                        res_id,
                                        total_tok,
                                        cost,
                                        latest_usage.is_some(),
                                    );
                                }
                            }
                            if let Some(guard) = review {
                                if let Err(reason) = guard.report(None).await {
                                    stop_review(reason);
                                    return;
                                }
                            }
                            let _ = db.finish_workflow_step_check(
                                &step_rec.id,
                                "failed",
                                None,
                                &timeout_msg,
                            );
                            if *side_effecting {
                                update_workflow_delegation(
                                    &db,
                                    orch.delegation_id.as_deref(),
                                    DelegationStatus::Paused,
                                    None,
                                    Some(timeout_msg.clone()),
                                );
                                park_escalation_gate(
                                    &db,
                                    &sink,
                                    &run_id,
                                    &session_id,
                                    step_idx,
                                    &format!("{id}_timeout_escalation"),
                                    &format!("Escalation: {title} timed out"),
                                    attempt,
                                    Some(id.as_str()),
                                    GateForm::Approve,
                                    None,
                                    None,
                                    None,
                                    Some(&timeout_msg),
                                );
                            } else {
                                if let Some(del_id) = orch.delegation_id.as_deref() {
                                    let _ = db.update_delegation_status(
                                        del_id,
                                        DelegationCompletion {
                                            status: DelegationStatus::TimedOut,
                                            timeout_kind: Some(kind.as_str().into()),
                                            timeout_source: Some(
                                                TimeoutSource::WorkflowStep.as_tag(),
                                            ),
                                            partial_output: db
                                                .get_message_content(&started.assistant_message.id)
                                                .ok()
                                                .flatten()
                                                .filter(|s| !s.is_empty()),
                                            result_summary: None,
                                            error_message: Some(timeout_msg.clone()),
                                        },
                                    );
                                }
                                let _ = db.set_workflow_run_state(
                                    &run_id,
                                    "interrupted",
                                    step_idx,
                                    None,
                                    None,
                                );
                                run_failure_hook_async(
                                    &def,
                                    &base_env,
                                    &run_id,
                                    &run_dir,
                                    &workspace_root,
                                    "interrupted",
                                    "step_timed_out",
                                    Some(id.as_str()),
                                )
                                .await;
                                if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                    sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                                }
                            }
                            return;
                        }

                        let SkillWait::Done(Some(outcome)) = wait else {
                            // Dispatch succeeded. A lost result is still a paid attempt.
                            if let Some(ref mid) = orch.milestone_id {
                                let cost = record_step_milestone_usage(
                                    &db,
                                    &config.read().unwrap().clone(),
                                    mid,
                                    orch.delegation_id.as_deref(),
                                    &session_id,
                                    Some(&started.assistant_message.id),
                                    &eff_provider,
                                    &eff_model,
                                    id,
                                    AttemptStatus::Failed,
                                    attempt > 1,
                                    latest_usage.as_ref(),
                                    usage_granularity,
                                    step_duration_ms,
                                );
                                if let Some(ref res_id) = step_reservation_id {
                                    let _ = db.settle_budget_reservation(
                                        res_id,
                                        latest_usage.as_ref().map(|u| u.total_tokens()),
                                        cost,
                                        latest_usage.is_some(),
                                    );
                                }
                            }
                            if let Some(guard) = review {
                                if let Err(reason) = guard.report(None).await {
                                    stop_review(reason);
                                    return;
                                }
                            }
                            let _ = db.fail_workflow_skill(
                                &step_rec.id,
                                None,
                                &diagnostics::describe("outcome_missing"),
                            );
                            let _ = db.set_workflow_run_state(
                                &run_id,
                                "interrupted",
                                step_idx,
                                None,
                                None,
                            );
                            update_workflow_delegation(
                                &db,
                                orch.delegation_id.as_deref(),
                                DelegationStatus::Failed,
                                None,
                                Some("Turn outcome missing".into()),
                            );
                            run_failure_hook_async(
                                &def,
                                &base_env,
                                &run_id,
                                &run_dir,
                                &workspace_root,
                                "interrupted",
                                "turn_outcome_missing",
                                Some(id.as_str()),
                            )
                            .await;
                            if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                            }
                            return;
                        };

                        if let Some(ref mid) = orch.milestone_id {
                            let step_attempt_status = if outcome.timeout_kind.is_some() {
                                AttemptStatus::TimedOut
                            } else {
                                match outcome.status {
                                    TurnFinalStatus::Completed => AttemptStatus::Completed,
                                    TurnFinalStatus::Cancelled => AttemptStatus::Cancelled,
                                    TurnFinalStatus::Failed => AttemptStatus::Failed,
                                }
                            };
                            let cfg_ro = config.read().unwrap().clone();
                            let cost = record_step_milestone_usage(
                                &db,
                                &cfg_ro,
                                mid,
                                orch.delegation_id.as_deref(),
                                &session_id,
                                Some(&started.assistant_message.id),
                                &eff_provider,
                                &eff_model,
                                id,
                                step_attempt_status,
                                attempt > 1,
                                latest_usage.as_ref(),
                                usage_granularity,
                                step_duration_ms,
                            );
                            if let Some(ref res_id) = step_reservation_id {
                                let total_tok = latest_usage.as_ref().map(|u| u.total_tokens());
                                let _ = db.settle_budget_reservation(
                                    res_id,
                                    total_tok,
                                    cost,
                                    latest_usage.is_some(),
                                );
                            }
                        }

                        if let Some(guard) = review {
                            let findings = output
                                .as_ref()
                                .filter(|_| outcome.status == TurnFinalStatus::Completed)
                                .and_then(|spec| {
                                    let text = db
                                        .get_message_content(&started.assistant_message.id)
                                        .ok()??;
                                    let canonical =
                                        extract_and_validate_output(&text, spec).ok()?;
                                    serde_json::from_str(&canonical).ok()
                                });
                            if let Err(reason) = guard.report(findings.as_ref()).await {
                                // Retain evidence on the failed attempt without promoting
                                // it to the successful output consumed by later steps.
                                if let Some(report) = findings {
                                    let _ = write_file_atomic(
                                        &attempt_dir.join("review-report.json"),
                                        report.to_string().as_bytes(),
                                    );
                                }
                                stop_review(reason);
                                return;
                            }
                        }

                        match outcome.status {
                            TurnFinalStatus::Completed => {
                                let assistant_text = db
                                    .get_message_content(&started.assistant_message.id)
                                    .ok()
                                    .flatten()
                                    .unwrap_or_default();

                                // 1. Validate stdout output schema and write `$COCKPIT_OUT/<file>` if declared.
                                if let Some(spec) = output {
                                    let validated =
                                        extract_and_validate_output(&assistant_text, spec)
                                            .and_then(|canonical| {
                                                if step_idx == 0 && def.has_plan_gate() {
                                                    approval::validate_plan_draft(&canonical)?;
                                                }
                                                Ok(canonical)
                                            });
                                    match validated {
                                        Ok(canonical) => {
                                            let target = match validate_safe_rel_path(&spec.file) {
                                                Ok(rel) => attempt_dir.join(rel),
                                                Err(e) => {
                                                    let _ = db.finish_workflow_step_check(
                                                        &step_rec.id,
                                                        "failed",
                                                        None,
                                                        &e,
                                                    );
                                                    park_escalation_gate(
                                                        &db,
                                                        &sink,
                                                        &run_id,
                                                        &session_id,
                                                        step_idx,
                                                        &format!("{id}_output_escalation"),
                                                        &format!(
                                                            "Escalation: {title} output invalid"
                                                        ),
                                                        attempt,
                                                        Some(id.as_str()),
                                                        GateForm::Approve,
                                                        None,
                                                        None,
                                                        None,
                                                        Some(&e),
                                                    );
                                                    return;
                                                }
                                            };
                                            if let Err(e) =
                                                write_file_atomic(&target, canonical.as_bytes())
                                            {
                                                let _ = db.finish_workflow_step_check(
                                                    &step_rec.id,
                                                    "failed",
                                                    None,
                                                    &e,
                                                );
                                                return;
                                            }
                                        }
                                        Err(val_err) => {
                                            let _ = db.finish_workflow_step_skill(
                                                &step_rec.id,
                                                "failed",
                                                outcome.provider_session_id.as_deref(),
                                            );
                                            let _ = db.finish_workflow_step_check(
                                                &step_rec.id,
                                                "failed",
                                                None,
                                                &val_err,
                                            );
                                            let failed_count = db
                                                .get_workflow_run(&run_id)
                                                .ok()
                                                .flatten()
                                                .map(|r| {
                                                    count_failed_steps_since_last_gate(
                                                        &r, "skill", id,
                                                    )
                                                })
                                                .unwrap_or(2);
                                            if failed_count == 1 {
                                                if let Some(next) = fallback {
                                                    if review_fallback::may_replace(&assistant_text)
                                                        && reserve_repair(&step_rec.id)
                                                    {
                                                        pending_reviewer = next.frozen_pair();
                                                        if pending_reviewer.is_some() {
                                                            continue;
                                                        }
                                                    }
                                                } else if review_policy.is_none()
                                                    && reserve_repair(&step_rec.id)
                                                {
                                                    pending_feedback =
                                                        StepFeedback::SchemaValidationFailed {
                                                            file: spec.file.clone(),
                                                            schema: spec.schema.as_str().into(),
                                                            error: val_err,
                                                        };
                                                    continue;
                                                }
                                            }
                                            let excerpt =
                                                truncate_utf8_prefix(assistant_text.trim(), 1200);
                                            let detail = format!(
                                                "Output schema validation failed for '{}' ({}): {}\n\nRaw assistant excerpt:\n{}",
                                                spec.file,
                                                spec.schema.as_str(),
                                                val_err,
                                                excerpt
                                            );
                                            park_escalation_gate(
                                                &db,
                                                &sink,
                                                &run_id,
                                                &session_id,
                                                step_idx,
                                                &format!("{id}_output_escalation"),
                                                &format!(
                                                    "Escalation: {title} output validation failed"
                                                ),
                                                attempt,
                                                Some(id.as_str()),
                                                GateForm::Approve,
                                                None,
                                                None,
                                                None,
                                                Some(&detail),
                                            );
                                            return;
                                        }
                                    }
                                }

                                // 2. Verify required_artifacts exist and are non-empty.
                                if !required_artifacts.is_empty() {
                                    if let Err(art_err) =
                                        verify_required_artifacts(&attempt_dir, required_artifacts)
                                    {
                                        let _ = db.finish_workflow_step_skill(
                                            &step_rec.id,
                                            "failed",
                                            outcome.provider_session_id.as_deref(),
                                        );
                                        let _ = db.finish_workflow_step_check(
                                            &step_rec.id,
                                            "failed",
                                            None,
                                            &art_err,
                                        );
                                        let failed_count = db
                                            .get_workflow_run(&run_id)
                                            .ok()
                                            .flatten()
                                            .map(|r| {
                                                count_failed_steps_since_last_gate(&r, "skill", id)
                                            })
                                            .unwrap_or(2);
                                        if failed_count <= 1 && reserve_repair(&step_rec.id) {
                                            pending_feedback =
                                                StepFeedback::RequiredArtifactsMissing {
                                                    error: art_err,
                                                };
                                            continue;
                                        }
                                        park_escalation_gate(
                                            &db,
                                            &sink,
                                            &run_id,
                                            &session_id,
                                            step_idx,
                                            &format!("{id}_artifact_escalation"),
                                            &format!("Escalation: {title} missing artifacts"),
                                            attempt,
                                            Some(id.as_str()),
                                            GateForm::Approve,
                                            None,
                                            None,
                                            None,
                                            Some(&art_err),
                                        );
                                        return;
                                    }
                                }

                                // Promote attempt outputs to `steps/<step_id>/latest/` when present.
                                if output.is_some()
                                    || !required_artifacts.is_empty()
                                    || dir_has_entries(&attempt_dir)
                                {
                                    let _ = promote_attempt_to_latest(&run_dir, id, &attempt_dir);
                                }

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
                                if guarded && require_guarded {
                                    if let (Some(receipt), Some(code)) =
                                        (&failure_receipt, isolated)
                                    {
                                        let _ = receipt.set((step_rec.id.clone(), code));
                                    }
                                }
                                let recorded = db.fail_workflow_skill(
                                    &step_rec.id,
                                    outcome.provider_session_id.as_deref(),
                                    &diagnostic.unwrap_or_else(|| {
                                        diagnostics::describe("outcome_missing")
                                    }),
                                );
                                if let Some(next) = fallback {
                                    if recorded.is_ok()
                                        && provider_failure
                                        && outcome.timeout_kind.is_none()
                                        && outcome.content_md.trim().is_empty()
                                        && reserve_repair(&step_rec.id)
                                    {
                                        pending_reviewer = next.frozen_pair();
                                        if pending_reviewer.is_some() {
                                            continue;
                                        }
                                    }
                                }
                                let _ = db.set_workflow_run_state(
                                    &run_id,
                                    "interrupted",
                                    step_idx,
                                    None,
                                    None,
                                );
                                run_failure_hook_async(
                                    &def,
                                    &base_env,
                                    &run_id,
                                    &run_dir,
                                    &workspace_root,
                                    "interrupted",
                                    "turn_failed",
                                    Some(id.as_str()),
                                )
                                .await;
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
                        let fix_target = (!fix_step.trim().is_empty()).then_some(fix_step.as_str());
                        let attempt = db.count_step_attempts(&run_id, id).unwrap_or(0) + 1;
                        let attempt_dir = step_attempt_dir(&run_dir, id, attempt);
                        let _ = std::fs::create_dir_all(&attempt_dir);
                        let attempt_dir_str = attempt_dir.display().to_string();

                        if *skipped {
                            let Ok(skip_rec) = db.create_workflow_step_run_full(
                                &run_id,
                                &session_id,
                                step_idx,
                                id,
                                title,
                                "check",
                                attempt,
                                false,
                                fix_target,
                                "skipped",
                                Some(command.as_str()),
                                None,
                                Some("Skipped by user for this run."),
                                None,
                                None,
                                Some(&attempt_dir_str),
                                false,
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
                        let Ok(check_rec) = db.create_workflow_step_run_full(
                            &run_id,
                            &session_id,
                            step_idx,
                            id,
                            title,
                            "check",
                            attempt,
                            false,
                            fix_target,
                            "running",
                            Some(command.as_str()),
                            None,
                            None,
                            None,
                            None,
                            Some(&attempt_dir_str),
                            false,
                        ) else {
                            return;
                        };

                        if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                            sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                        }

                        let envs = build_step_env(
                            &base_env,
                            &run_id,
                            id,
                            attempt,
                            &run_dir,
                            &attempt_dir,
                            &workspace_root,
                        );
                        if !authority.verify().await {
                            authority::pause(&db, &sink, &run_id, &check_rec.id, step_idx, false);
                            return;
                        }
                        if *cancel_rx.borrow() {
                            return;
                        }
                        let Some(check_res) = authority
                            .shell(
                                &workspace_root,
                                command,
                                Duration::from_secs(*timeout_secs),
                                &envs,
                                &mut cancel_rx,
                                false,
                            )
                            .await
                        else {
                            authority::pause(&db, &sink, &run_id, &check_rec.id, step_idx, true);
                            return;
                        };

                        if check_res.cancelled || *cancel_rx.borrow() {
                            if let Ok(Some(mut aborted)) =
                                db.abort_workflow_run_in_db(&run_id, None)
                            {
                                run_failure_hook_async(
                                    &def,
                                    &base_env,
                                    &run_id,
                                    &run_dir,
                                    &workspace_root,
                                    "aborted",
                                    "cancelled",
                                    Some(id.as_str()),
                                )
                                .await;
                                cleanup_run_worktree_on_terminal_async(
                                    &db,
                                    &worktrees,
                                    &aborted,
                                    &def,
                                    &base_repo_root,
                                    true,
                                )
                                .await;
                                if let Ok(Some(reloaded)) = db.get_workflow_run(&run_id) {
                                    aborted = reloaded;
                                }
                                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: aborted });
                            }
                            return;
                        }

                        if check_res.exit_code == Some(0) {
                            if dir_has_entries(&attempt_dir) {
                                let _ = promote_attempt_to_latest(&run_dir, id, &attempt_dir);
                            }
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
                                step: updated_step.clone(),
                            });

                            let failed_since_gate =
                                count_failed_steps_since_last_gate(&run_after_fail, "check", id);

                            if failed_since_gate <= *max_auto_fix_attempts
                                && reserve_repair(&updated_step.id)
                            {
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
                                // A progress check can pause the repair before the original
                                // check or count runs again. Carry the cause into Revise
                                // without handing its contents to a shell or another writer.
                                let prior = automatic_repair(&run_after_fail, &updated_step.id)
                                    .map(|(failure, _)| failure)
                                    .filter(|f| f.revise_to_step_id.as_deref() == fix_target);
                                let detail = prior.map(|failure| {
                                    format!(
                                        "{}\n\nOriginal {} failure ({} attempt {})\n{}",
                                        check_res.output.trim_end(),
                                        failure.step_kind,
                                        failure.step_id,
                                        failure.attempt,
                                        failure.check_output.as_deref().unwrap_or_default(),
                                    )
                                });
                                park_escalation_gate(
                                    &db,
                                    &sink,
                                    &run_id,
                                    &session_id,
                                    step_idx,
                                    &format!("{id}_escalation"),
                                    &format!("Escalation: {title} failed"),
                                    attempt,
                                    fix_target,
                                    GateForm::Approve,
                                    None,
                                    prior.map_or(Some(command.as_str()), |s| {
                                        s.check_command.as_deref()
                                    }),
                                    prior.map_or(check_res.exit_code, |s| s.check_exit_code),
                                    Some(detail.as_deref().unwrap_or(&check_res.output)),
                                );
                                return;
                            }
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
                        let attempt = db.count_step_attempts(&run_id, id).unwrap_or(0) + 1;
                        let attempt_dir = step_attempt_dir(&run_dir, id, attempt);
                        let _ = std::fs::create_dir_all(&attempt_dir);
                        let attempt_dir_str = attempt_dir.display().to_string();

                        let Ok(script_rec) = db.create_workflow_step_run_full(
                            &run_id,
                            &session_id,
                            step_idx,
                            id,
                            title,
                            "script",
                            attempt,
                            false,
                            revise_to.as_deref(),
                            "running",
                            Some(command.as_str()),
                            None,
                            None,
                            None,
                            None,
                            Some(&attempt_dir_str),
                            *side_effecting,
                        ) else {
                            return;
                        };

                        let mut envs = build_step_env(
                            &base_env,
                            &run_id,
                            id,
                            attempt,
                            &run_dir,
                            &attempt_dir,
                            &workspace_root,
                        );
                        // Derive context from durable attempts, including after a restart.
                        // Never pass model text, shell output, or the trigger payload here.
                        if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                            let repair = script_repair_context(&r, &script_rec.id);
                            envs.insert(
                                "COCKPIT_REPAIR_CONTEXT".into(),
                                repair.unwrap_or(serde_json::Value::Null).to_string(),
                            );
                            sink.on_workflow_event(WorkflowEvent::RunUpdated { run: r });
                        } else {
                            envs.insert("COCKPIT_REPAIR_CONTEXT".into(), "null".into());
                        }
                        if !authority.verify().await {
                            authority::pause(&db, &sink, &run_id, &script_rec.id, step_idx, false);
                            return;
                        }
                        if *cancel_rx.borrow() {
                            return;
                        }
                        let Some(res) = authority
                            .shell(
                                &workspace_root,
                                command,
                                Duration::from_secs(*timeout_secs),
                                &envs,
                                &mut cancel_rx,
                                step_idx + 1 == def.steps.len(),
                            )
                            .await
                        else {
                            authority::pause(&db, &sink, &run_id, &script_rec.id, step_idx, true);
                            return;
                        };

                        if res.cancelled || *cancel_rx.borrow() {
                            if let Ok(Some(mut aborted)) =
                                db.abort_workflow_run_in_db(&run_id, None)
                            {
                                run_failure_hook_async(
                                    &def,
                                    &base_env,
                                    &run_id,
                                    &run_dir,
                                    &workspace_root,
                                    "aborted",
                                    "cancelled",
                                    Some(id.as_str()),
                                )
                                .await;
                                cleanup_run_worktree_on_terminal_async(
                                    &db,
                                    &worktrees,
                                    &aborted,
                                    &def,
                                    &base_repo_root,
                                    true,
                                )
                                .await;
                                if let Ok(Some(reloaded)) = db.get_workflow_run(&run_id) {
                                    aborted = reloaded;
                                }
                                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: aborted });
                            }
                            return;
                        }

                        let mut failure_reason: Option<String> = None;
                        if res.exit_code != Some(0) || res.timed_out {
                            failure_reason = Some(res.output.clone());
                        } else {
                            if let Some(cap_file) = capture_stdout_as
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                match validate_safe_rel_path(cap_file).and_then(|rel| {
                                    write_file_atomic(&attempt_dir.join(rel), &res.raw_stdout)
                                }) {
                                    Ok(()) => {}
                                    Err(e) => failure_reason = Some(e),
                                }
                            }
                            if failure_reason.is_none() && !required_artifacts.is_empty() {
                                if let Err(e) =
                                    verify_required_artifacts(&attempt_dir, required_artifacts)
                                {
                                    failure_reason = Some(format!("{}\n{e}", res.output));
                                }
                            }
                            if failure_reason.is_none() {
                                if let Some(spec) = output {
                                    if let Err(e) = validate_artifact_file(&attempt_dir, spec) {
                                        failure_reason = Some(format!("{}\n{e}", res.output));
                                    }
                                }
                            }
                        }

                        if let Some(err_out) = failure_reason {
                            let _ = db.finish_workflow_step_check(
                                &script_rec.id,
                                "failed",
                                res.exit_code,
                                &err_out,
                            );
                            if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                let updated_step = r
                                    .steps
                                    .iter()
                                    .find(|s| s.id == script_rec.id)
                                    .cloned()
                                    .unwrap_or(script_rec);
                                sink.on_workflow_event(WorkflowEvent::CheckCompleted {
                                    run: r,
                                    step: updated_step,
                                });
                            }
                            let target = revise_to.as_deref().or(Some(id.as_str()));
                            park_escalation_gate(
                                &db,
                                &sink,
                                &run_id,
                                &session_id,
                                step_idx,
                                &format!("{id}_escalation"),
                                &format!("Escalation: {title} failed"),
                                attempt,
                                target,
                                GateForm::Approve,
                                None,
                                Some(command.as_str()),
                                res.exit_code,
                                Some(err_out.as_str()),
                            );
                            return;
                        }

                        if dir_has_entries(&attempt_dir) {
                            let _ = promote_attempt_to_latest(&run_dir, id, &attempt_dir);
                        }
                        let _ = db.finish_workflow_step_check(
                            &script_rec.id,
                            "completed",
                            Some(0),
                            &res.output,
                        );
                        if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                            let updated_step = r
                                .steps
                                .iter()
                                .find(|s| s.id == script_rec.id)
                                .cloned()
                                .unwrap_or(script_rec);
                            sink.on_workflow_event(WorkflowEvent::CheckCompleted {
                                run: r,
                                step: updated_step,
                            });
                        }
                        step_idx += 1;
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
                        let fix_target = (!fix_step.trim().is_empty()).then_some(fix_step.as_str());
                        let attempt = db.count_step_attempts(&run_id, id).unwrap_or(0) + 1;
                        let Ok(count_rec) = db.create_workflow_step_run_full(
                            &run_id,
                            &session_id,
                            step_idx,
                            id,
                            title,
                            "count",
                            attempt,
                            false,
                            fix_target,
                            "running",
                            Some(&format!("{source_step}/{file}#{items_field}")),
                            None,
                            None,
                            None,
                            None,
                            None,
                            false,
                        ) else {
                            return;
                        };

                        match evaluate_count_step(
                            &run_dir,
                            source_step,
                            file,
                            items_field,
                            filter.as_ref(),
                        ) {
                            Err(err) => {
                                let _ = db.finish_workflow_step_check(
                                    &count_rec.id,
                                    "failed",
                                    Some(-1),
                                    &err,
                                );
                                park_escalation_gate(
                                    &db,
                                    &sink,
                                    &run_id,
                                    &session_id,
                                    step_idx,
                                    &format!("{id}_escalation"),
                                    &format!("Escalation: {title} evaluation failed"),
                                    attempt,
                                    fix_target,
                                    GateForm::Approve,
                                    None,
                                    Some(&format!("{source_step}/{file}")),
                                    Some(-1),
                                    Some(&err),
                                );
                                return;
                            }
                            Ok(eval) if eval.matched_count <= *max_count => {
                                let summary = format!(
                                    "Matched {}/{} item(s) (max allowed: {max_count}).",
                                    eval.matched_count, eval.total_count
                                );
                                let _ = db.finish_workflow_step_check(
                                    &count_rec.id,
                                    "completed",
                                    Some(0),
                                    &summary,
                                );
                                if let Ok(Some(r)) = db.get_workflow_run(&run_id) {
                                    let updated_step = r
                                        .steps
                                        .iter()
                                        .find(|s| s.id == count_rec.id)
                                        .cloned()
                                        .unwrap_or(count_rec);
                                    sink.on_workflow_event(WorkflowEvent::CheckCompleted {
                                        run: r,
                                        step: updated_step,
                                    });
                                }
                                step_idx += 1;
                            }
                            Ok(eval) => {
                                let items_json = serde_json::to_string_pretty(&eval.matched_items)
                                    .unwrap_or_else(|_| "[]".into());
                                let out_text = format!(
                                    "Matched {}/{} item(s) (max allowed: {max_count}):\n{items_json}",
                                    eval.matched_count, eval.total_count
                                );
                                let _ = db.finish_workflow_step_check(
                                    &count_rec.id,
                                    "failed",
                                    Some(eval.matched_count as i32),
                                    &out_text,
                                );

                                let Ok(Some(run_after_fail)) = db.get_workflow_run(&run_id) else {
                                    return;
                                };
                                let updated_step = run_after_fail
                                    .steps
                                    .iter()
                                    .find(|s| s.id == count_rec.id)
                                    .cloned()
                                    .unwrap_or(count_rec);
                                sink.on_workflow_event(WorkflowEvent::CheckCompleted {
                                    run: run_after_fail.clone(),
                                    step: updated_step.clone(),
                                });

                                let failed_since_gate = count_failed_steps_since_last_gate(
                                    &run_after_fail,
                                    "count",
                                    id,
                                );
                                // After a human chooses a subset, never use a fresh automatic
                                // budget to silently send ignored items back to the writer.
                                let reviewed = run_after_fail.steps.iter().any(|s| {
                                    s.step_idx == step_idx
                                        && s.is_escalation
                                        && s.gate_form.as_deref() == Some("triage_list")
                                        && s.decision.as_deref() == Some("revise")
                                });
                                if !reviewed
                                    && failed_since_gate <= *max_auto_fix_attempts
                                    && reserve_repair(&updated_step.id)
                                {
                                    let Some(fix_idx) =
                                        def.steps.iter().position(|s| s.id() == fix_step)
                                    else {
                                        return;
                                    };
                                    pending_feedback = StepFeedback::CountRuleFailed {
                                        step_title: title.clone(),
                                        matched_count: eval.matched_count,
                                        max_count: *max_count,
                                        items_json,
                                    };
                                    step_idx = fix_idx;
                                } else {
                                    // Without a writer, ask for an override or abort.
                                    // Never offer a "fix" action that has nowhere to go.
                                    let (form, payload_json) = if fix_target.is_some() {
                                        let triage = build_count_escalation_payload(
                                            title,
                                            eval.matched_count,
                                            *max_count,
                                            &eval.matched_items,
                                        );
                                        (GateForm::TriageList, serde_json::to_string(&triage).ok())
                                    } else {
                                        (GateForm::Approve, None)
                                    };
                                    park_escalation_gate(
                                        &db,
                                        &sink,
                                        &run_id,
                                        &session_id,
                                        step_idx,
                                        &format!("{id}_escalation"),
                                        &format!(
                                            "Escalation: {title} ({} remaining)",
                                            eval.matched_count
                                        ),
                                        attempt,
                                        fix_target,
                                        form,
                                        payload_json.as_deref(),
                                        Some(&format!("{source_step}/{file}")),
                                        Some(eval.matched_count as i32),
                                        Some(&out_text),
                                    );
                                    return;
                                }
                            }
                        }
                    }
                }
            }

            // Completed all steps! Clean up `on_finish` worktree BEFORE marking the run
            // `completed` so observers polling `status == "completed"` always see final `worktree_status`.
            if let Ok(Some(pre_complete)) = db.get_workflow_run(&run_id) {
                cleanup_run_worktree_on_terminal_async(
                    &db,
                    &worktrees,
                    &pre_complete,
                    &def,
                    &base_repo_root,
                    false,
                )
                .await;
            }
            let now = now_iso();
            let _ =
                db.set_workflow_run_state(&run_id, "completed", def.steps.len(), None, Some(&now));
            update_workflow_delegation(
                &db,
                orch.delegation_id.as_deref(),
                DelegationStatus::Completed,
                Some("Workflow completed".into()),
                None,
            );
            if let Ok(Some(completed)) = db.get_workflow_run(&run_id) {
                sink.on_workflow_event(WorkflowEvent::RunUpdated { run: completed });
            }
        });

        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn park_escalation_gate(
    db: &CockpitDb,
    sink: &Arc<dyn WorkflowEventSink>,
    run_id: &str,
    session_id: &str,
    step_idx: usize,
    gate_step_id: &str,
    gate_title: &str,
    attempt: u32,
    revise_to: Option<&str>,
    form: GateForm,
    payload_json: Option<&str>,
    check_command: Option<&str>,
    check_exit_code: Option<i32>,
    check_output: Option<&str>,
) {
    let Ok(esc_gate) = db.create_workflow_step_run_full(
        run_id,
        session_id,
        step_idx,
        gate_step_id,
        gate_title,
        "gate",
        attempt,
        true,
        revise_to,
        "awaiting_decision",
        check_command,
        check_exit_code,
        check_output,
        Some(form.as_str()),
        payload_json,
        None,
        false,
    ) else {
        return;
    };
    let _ = db.set_workflow_run_state(run_id, "awaiting_decision", step_idx, None, None);
    if let Ok(Some(parked)) = db.get_workflow_run(run_id) {
        sink.on_workflow_event(WorkflowEvent::GateAwaitingDecision {
            run: parked,
            gate: esc_gate,
        });
    }
}

fn resolve_effective_run_workspace(
    run: &WorkflowRunRecord,
    session_meta: &SessionMeta,
    workspace: &WorkspaceRecord,
) -> Result<PathBuf, WorkflowError> {
    if let Some(ref wt_path) = run.worktree_path {
        if run.worktree_status.as_deref() == Some("cleaned") {
            return Err(WorkflowError::InvalidState(format!(
                "Worktree directory '{wt_path}' for run '{}' was already cleaned up.",
                run.id
            )));
        }
        let p = PathBuf::from(wt_path);
        if !p.is_dir() {
            return Err(WorkflowError::InvalidState(format!(
                "Worktree directory '{wt_path}' no longer exists on disk; abort the run or recreate it."
            )));
        }
        return Ok(p);
    }
    if let Some(ref sess_wt) = session_meta.worktree_path {
        if session_meta.worktree_status.as_deref() == Some("cleaned") {
            return Err(WorkflowError::InvalidState(format!(
                "Session '{}' worktree '{}' was already cleaned up.",
                session_meta.id, sess_wt
            )));
        }
        let p = PathBuf::from(sess_wt);
        if !p.is_dir() {
            return Err(WorkflowError::InvalidState(format!(
                "Session '{}' worktree '{}' no longer exists on disk.",
                session_meta.id, sess_wt
            )));
        }
        return Ok(p);
    }
    Ok(PathBuf::from(&workspace.root_path))
}

fn cleanup_opts_for_run(def: &WorkflowDefinition, is_aborted: bool) -> WorktreeCleanupOptions {
    let spec = def.worktree.as_ref();
    let force_dirty = spec.is_some_and(|s| s.force_cleanup_dirty);
    let delete_branch = spec.is_some_and(|s| s.delete_branch_on_cleanup);
    WorktreeCleanupOptions {
        check_dirty: !is_aborted && !force_dirty,
        delete_branch,
        delete_if_unmodified: is_aborted,
    }
}

fn persist_cleanup_outcome(db: &CockpitDb, run_id: &str, outcome: WorktreeCleanupOutcome) {
    match outcome {
        WorktreeCleanupOutcome::Cleaned => {
            let cleaned_at = now_iso();
            let _ = db.update_workflow_run_worktree_status(run_id, "cleaned", Some(&cleaned_at));
        }
        WorktreeCleanupOutcome::RetainedDirty => {
            let _ = db.update_workflow_run_worktree_status(run_id, "retained_dirty", None);
        }
        WorktreeCleanupOutcome::Failed(_) => {
            let _ = db.update_workflow_run_worktree_status(run_id, "cleanup_failed", None);
        }
    }
}

fn claim_failure_hook_marker(run_dir: &Path) -> bool {
    let _ = std::fs::create_dir_all(run_dir);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(run_dir.join("on_failure.ran"))
        .is_ok()
}

fn build_failure_hook_env(
    base_env: &BTreeMap<String, String>,
    workflow_id: &str,
    run_id: &str,
    run_dir: &Path,
    workspace_root: &Path,
    status: &str,
    reason: &str,
    step_id: Option<&str>,
) -> BTreeMap<String, String> {
    let mut env = base_env.clone();
    env.insert("COCKPIT_RUN_ID".into(), run_id.to_string());
    env.insert("COCKPIT_WORKFLOW_ID".into(), workflow_id.to_string());
    env.insert("COCKPIT_RUN_DIR".into(), run_dir.display().to_string());
    env.insert(
        "COCKPIT_WORKSPACE_ROOT".into(),
        workspace_root.display().to_string(),
    );
    env.insert("COCKPIT_FAILURE_STATUS".into(), status.to_string());
    env.insert("COCKPIT_FAILURE_REASON".into(), reason.to_string());
    if let Some(sid) = step_id {
        env.insert("COCKPIT_FAILURE_STEP_ID".into(), sid.to_string());
    }
    let trigger_json = run_dir.join("trigger.json");
    if trigger_json.is_file() {
        env.insert(
            "COCKPIT_TRIGGER_JSON".into(),
            trigger_json.display().to_string(),
        );
    }
    let run_meta = run_dir.join("run.json");
    if run_meta.is_file() {
        env.insert("COCKPIT_RUN_META".into(), run_meta.display().to_string());
    }
    env
}

fn write_failure_hook_log(
    run_dir: &Path,
    status: &str,
    reason: &str,
    res: &super::checks::ShellCheckResult,
) {
    let body = format!(
        "status={status}\nreason={reason}\nexit_code={:?}\ntimed_out={}\n\n{}\n",
        res.exit_code, res.timed_out, res.output
    );
    let _ = write_file_atomic(&run_dir.join("on_failure.log"), body.as_bytes());
}

#[allow(clippy::too_many_arguments)]
async fn run_hook_command_async(
    hook: &super::schema::FailureHookDef,
    workflow_id: &str,
    base_env: &BTreeMap<String, String>,
    run_id: &str,
    run_dir: &Path,
    workspace_root: &Path,
    status: &str,
    reason: &str,
    step_id: Option<&str>,
) -> bool {
    if !claim_failure_hook_marker(run_dir) {
        return false;
    }
    let env = build_failure_hook_env(
        base_env,
        workflow_id,
        run_id,
        run_dir,
        workspace_root,
        status,
        reason,
        step_id,
    );
    let (_tx, mut cancel_rx) = watch::channel(false);
    let res = run_shell_check(
        workspace_root,
        &hook.command,
        Duration::from_secs(hook.timeout_secs),
        &env,
        &mut cancel_rx,
    )
    .await;
    write_failure_hook_log(run_dir, status, reason, &res);
    !res.timed_out && !res.cancelled && res.exit_code == Some(0)
}

#[allow(clippy::too_many_arguments)]
async fn run_failure_hook_async(
    def: &WorkflowDefinition,
    base_env: &BTreeMap<String, String>,
    run_id: &str,
    run_dir: &Path,
    workspace_root: &Path,
    status: &str,
    reason: &str,
    step_id: Option<&str>,
) {
    let Some(ref hook) = def.on_failure else {
        return;
    };
    run_hook_command_async(
        hook,
        &def.id,
        base_env,
        run_id,
        run_dir,
        workspace_root,
        status,
        reason,
        step_id,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
fn run_failure_hook_sync(
    def: &WorkflowDefinition,
    base_env: &BTreeMap<String, String>,
    run_id: &str,
    run_dir: &Path,
    workspace_root: &Path,
    status: &str,
    reason: &str,
    step_id: Option<&str>,
) {
    let Some(ref hook) = def.on_failure else {
        return;
    };
    if !claim_failure_hook_marker(run_dir) {
        return;
    }
    let env = build_failure_hook_env(
        base_env,
        &def.id,
        run_id,
        run_dir,
        workspace_root,
        status,
        reason,
        step_id,
    );
    let cmd = hook.command.clone();
    let timeout = Duration::from_secs(hook.timeout_secs);
    let cwd = workspace_root.to_path_buf();
    let dir = run_dir.to_path_buf();
    let st = status.to_string();
    let rsn = reason.to_string();
    let _ = std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            let res = rt.block_on(async move {
                let (_tx, mut cancel_rx) = watch::channel(false);
                run_shell_check(&cwd, &cmd, timeout, &env, &mut cancel_rx).await
            });
            write_failure_hook_log(&dir, &st, &rsn, &res);
        }
    })
    .join();
}

fn cleanup_run_worktree_on_terminal_sync(
    db: &CockpitDb,
    worktrees: &WorktreeManager,
    run: &WorkflowRunRecord,
    def: &WorkflowDefinition,
    base_repo_root: &Path,
    is_aborted: bool,
) {
    let Some(ref wt_path) = run.worktree_path else {
        return;
    };
    if run.worktree_cleanup.as_deref() != Some("on_finish")
        || run.worktree_status.as_deref() == Some("cleaned")
    {
        return;
    }
    let opts = cleanup_opts_for_run(def, is_aborted);
    let outcome = worktrees.cleanup_worktree_sync(
        base_repo_root,
        Path::new(wt_path),
        run.worktree_branch.as_deref(),
        run.worktree_base_ref.as_deref(),
        opts,
    );
    persist_cleanup_outcome(db, &run.id, outcome);
}

async fn cleanup_run_worktree_on_terminal_async(
    db: &CockpitDb,
    worktrees: &WorktreeManager,
    run: &WorkflowRunRecord,
    def: &WorkflowDefinition,
    base_repo_root: &Path,
    is_aborted: bool,
) {
    let Some(ref wt_path) = run.worktree_path else {
        return;
    };
    if run.worktree_cleanup.as_deref() != Some("on_finish")
        || run.worktree_status.as_deref() == Some("cleaned")
    {
        return;
    }
    let opts = cleanup_opts_for_run(def, is_aborted);
    let outcome = worktrees
        .cleanup_worktree(
            base_repo_root.to_path_buf(),
            PathBuf::from(wt_path),
            run.worktree_branch.clone(),
            run.worktree_base_ref.clone(),
            opts,
        )
        .await;
    persist_cleanup_outcome(db, &run.id, outcome);
}

fn build_run_base_env(
    config: &Config,
    workspace: &WorkspaceRecord,
    home_dir: &Path,
    data_dir: &Path,
    effective_root: &Path,
    run: &WorkflowRunRecord,
    session_meta: Option<&SessionMeta>,
) -> BTreeMap<String, String> {
    let mut env = resolve_workspace_env(config, workspace, home_dir, data_dir, effective_root);
    env.insert("COCKPIT_BASE_REPO_ROOT".into(), workspace.root_path.clone());
    env.insert("COCKPIT_USER_GOAL".into(), run.user_goal.clone());
    let (wt_path, wt_branch, wt_base) = if let Some(ref p) = run.worktree_path {
        (
            Some(p.as_str()),
            run.worktree_branch.as_deref(),
            run.worktree_base_ref.as_deref(),
        )
    } else if let Some(s) = session_meta {
        (
            s.worktree_path.as_deref(),
            s.worktree_branch.as_deref(),
            s.worktree_base_ref.as_deref(),
        )
    } else {
        (None, None, None)
    };
    if let Some(p) = wt_path {
        env.insert("COCKPIT_WORKTREE_PATH".into(), p.to_string());
    }
    if let Some(b) = wt_branch {
        env.insert("COCKPIT_WORKTREE_BRANCH".into(), b.to_string());
    }
    if let Some(base) = wt_base {
        env.insert("COCKPIT_WORKTREE_BASE_REF".into(), base.to_string());
    }
    env
}

/// Find what triggered the repair and the last successful attempt of this
/// intermediate step. A manual revision has an intervening gate.
fn automatic_repair<'a>(
    run: &'a WorkflowRunRecord,
    step_run_id: &str,
) -> Option<(&'a WorkflowStepRunRecord, u32)> {
    let (current, history) = run.steps.split_last()?;
    if current.id != step_run_id || current.attempt <= 1 {
        return None;
    }
    let failure_index = history.iter().rposition(|s| {
        (s.step_kind == "gate" && s.status != "skipped")
            || (matches!(s.step_kind.as_str(), "check" | "count") && s.status == "failed")
    })?;
    let failure = &history[failure_index];
    let writer = history.get(failure_index + 1)?;
    if failure.step_kind == "gate"
        || failure.revise_to_step_id.as_deref() != Some(&writer.step_id)
        || writer.step_kind != "skill"
        || writer.status != "completed"
        || current.step_idx <= writer.step_idx
        || current.step_idx >= failure.step_idx
    {
        return None;
    }
    let previous = history[..failure_index]
        .iter()
        .rev()
        .find(|s| s.step_id == current.step_id && s.status == "completed")?;
    Some((failure, previous.attempt))
}

fn script_repair_context(run: &WorkflowRunRecord, step_run_id: &str) -> Option<serde_json::Value> {
    let (failure, previous_attempt) = automatic_repair(run, step_run_id)?;
    Some(serde_json::json!({
        "failed_step": failure.step_id,
        "failed_attempt": failure.attempt,
        "failed_kind": failure.step_kind,
        "repair_step": failure.revise_to_step_id,
        "previous_attempt": previous_attempt,
    }))
}

fn build_step_env(
    base_env: &BTreeMap<String, String>,
    run_id: &str,
    step_id: &str,
    attempt: u32,
    run_dir: &Path,
    attempt_dir: &Path,
    workspace_root: &Path,
) -> BTreeMap<String, String> {
    let mut env = base_env.clone();
    env.insert("COCKPIT_RUN_ID".into(), run_id.to_string());
    env.insert("COCKPIT_STEP_ID".into(), step_id.to_string());
    env.insert("COCKPIT_ATTEMPT".into(), attempt.to_string());
    env.insert("COCKPIT_RUN_DIR".into(), run_dir.display().to_string());
    env.insert("COCKPIT_OUT".into(), attempt_dir.display().to_string());
    env.insert(
        "COCKPIT_WORKSPACE_ROOT".into(),
        workspace_root.display().to_string(),
    );
    let trigger_json = run_dir.join("trigger.json");
    if trigger_json.is_file() {
        env.insert(
            "COCKPIT_TRIGGER_JSON".into(),
            trigger_json.display().to_string(),
        );
    }
    let run_meta = run_dir.join("run.json");
    if run_meta.is_file() {
        env.insert("COCKPIT_RUN_META".into(), run_meta.display().to_string());
    }
    env
}

fn dir_has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .ok()
        .and_then(|mut it| it.next())
        .is_some()
}

pub(crate) fn count_failed_steps_since_last_gate(
    run: &WorkflowRunRecord,
    step_kind: &str,
    step_id: &str,
) -> u32 {
    let mut count = 0u32;
    for s in run.steps.iter().rev() {
        if s.step_kind == "gate" && s.status == "completed" {
            break;
        }
        // No model output was produced to validate if the provider never started.
        if s.step_kind == "skill" && s.assistant_message_id.is_none() {
            continue;
        }
        if s.step_kind == step_kind && s.step_id == step_id && s.status == "failed" {
            count += 1;
        }
    }
    count
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct RunOrchContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    codex_fast_until: Option<crate::CodexFastUntil>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    codex_standard_speed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stack_paths: Option<Vec<String>>,
    #[serde(default)]
    milestone_id: Option<String>,
    #[serde(default)]
    delegation_id: Option<String>,
    #[serde(default)]
    permission_profile: Option<String>,
    #[serde(default)]
    timeouts: Option<DeadlineConfig>,
}

#[derive(Clone, Debug)]
struct StepUsageSnapshot {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    reasoning: Option<u64>,
}

impl StepUsageSnapshot {
    fn total_tokens(&self) -> u64 {
        self.input
            .unwrap_or(0)
            .saturating_add(self.output.unwrap_or(0))
            .saturating_add(self.cache_read.unwrap_or(0))
            .saturating_add(self.cache_write.unwrap_or(0))
            .saturating_add(self.reasoning.unwrap_or(0))
    }
}

fn load_orch_context(run_dir: &Path) -> RunOrchContext {
    let Ok(raw) = std::fs::read_to_string(run_dir.join("run.json")) else {
        return RunOrchContext::default();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return RunOrchContext::default();
    };
    val.get("orchestration")
        .and_then(|v| serde_json::from_value::<RunOrchContext>(v.clone()).ok())
        .unwrap_or_default()
}

fn update_workflow_delegation(
    db: &CockpitDb,
    delegation_id: Option<&str>,
    status: DelegationStatus,
    result_summary: Option<String>,
    error_message: Option<String>,
) {
    let Some(del_id) = delegation_id else {
        return;
    };
    let _ = db.update_delegation_status(
        del_id,
        DelegationCompletion {
            status,
            timeout_kind: None,
            timeout_source: None,
            partial_output: None,
            result_summary,
            error_message,
        },
    );
}

fn resolve_step_permissions(
    cfg: &Config,
    db: &CockpitDb,
    session_id: Option<&str>,
    workspace: &WorkspaceRecord,
    explicit_profile: Option<&str>,
    step_sandbox: SandboxPolicy,
    native_provider: Option<&str>,
) -> Result<(PermissionProfile, Option<PermissionOverride>, bool), String> {
    let ws_profile = cfg
        .workspaces
        .get(&workspace.id)
        .or_else(|| cfg.workspaces.get(&workspace.name))
        .and_then(|w| w.permission_profile.clone());
    let session_rec = session_id
        .map(|id| db.get_session_permission_override_record(id))
        .transpose()
        .map_err(|e| e.to_string())?
        .flatten();
    let chosen_name = explicit_profile
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| {
            session_rec
                .as_ref()
                .and_then(|r| r.profile_name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        })
        .or_else(|| ws_profile.clone());
    let has_explicit = explicit_profile.is_some() || session_rec.is_some() || ws_profile.is_some();

    let profiles = cfg.effective_permission_profiles();
    let mut profile = if let Some(ref name) = chosen_name {
        profiles
            .get(name)
            .cloned()
            .ok_or_else(|| format!("Unknown permission profile '{name}'."))?
    } else {
        cfg.resolve_permission_profile(None)
    };

    // Trust is pinned to a workspace ID and a provider ID by the host.
    // Never relax an explicit selection, a custom policy or session overrides.
    let native = !has_explicit
        && profile == PermissionProfile::workspace_edit_supervised()
        && native_provider.is_some_and(|id| {
            cfg.workspaces
                .get(&workspace.id)
                .is_some_and(|w| w.native_workflow_providers.iter().any(|p| p == id))
        });
    constrain_step_profile(&mut profile, step_sandbox);
    if native {
        profile.name = "provider_native".into();
        profile.strict_enforcement = false;
    }
    Ok((profile, session_rec.map(|r| r.overrides), has_explicit))
}

fn constrain_step_profile(profile: &mut PermissionProfile, step_sandbox: SandboxPolicy) {
    if step_sandbox == SandboxPolicy::ReadOnly {
        let ro = PermissionProfile::read_only();
        profile.workspace_write = profile.workspace_write.strictest(ro.workspace_write);
        profile.workspace_delete_move = profile
            .workspace_delete_move
            .strictest(ro.workspace_delete_move);
        profile.out_of_workspace = profile.out_of_workspace.strictest(ro.out_of_workspace);
        profile.shell = profile.shell.strictest(ro.shell);
        profile.network = profile.network.strictest(ro.network);
        profile.external_mcp = profile.external_mcp.strictest(ro.external_mcp);
        profile.git_write = profile.git_write.strictest(ro.git_write);
        profile.strict_enforcement = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn record_step_milestone_usage(
    db: &CockpitDb,
    cfg: &Config,
    milestone_id: &str,
    delegation_id: Option<&str>,
    session_id: &str,
    message_id: Option<&str>,
    provider_id: &str,
    model_id: &str,
    step_id: &str,
    attempt_status: AttemptStatus,
    is_retry: bool,
    usage: Option<&StepUsageSnapshot>,
    granularity: UsageGranularity,
    duration_ms: u64,
) -> Option<f64> {
    let pcfg = cfg.providers.get(provider_id);
    let has_tokens = usage.is_some_and(|u| {
        u.input.is_some()
            || u.output.is_some()
            || u.cache_read.is_some()
            || u.cache_write.is_some()
            || u.reasoning.is_some()
    });
    let usage_available = granularity != UsageGranularity::None && has_tokens;
    let billing_mode = if !usage_available {
        MilestoneBillingMode::Unavailable
    } else {
        match pcfg.map(|p| p.resolved_billing_mode()) {
            Some("payg") => MilestoneBillingMode::MeasuredPayg,
            Some("local") => MilestoneBillingMode::Local,
            _ => MilestoneBillingMode::Subscription,
        }
    };
    let estimated_cost_usd = match billing_mode {
        MilestoneBillingMode::Local => Some(0.0),
        MilestoneBillingMode::MeasuredPayg | MilestoneBillingMode::Subscription => {
            if let (Some(u), Some(p)) = (usage, pcfg) {
                match (p.input_price_per_mtok, p.output_price_per_mtok) {
                    (Some(in_p), Some(out_p)) => Some(
                        (u.input.unwrap_or(0) as f64 * in_p + u.output.unwrap_or(0) as f64 * out_p)
                            / 1_000_000.0,
                    ),
                    _ => None,
                }
            } else {
                None
            }
        }
        MilestoneBillingMode::Unavailable => None,
    };
    let _ = db.record_milestone_usage(NewMilestoneUsageEntry {
        id: None,
        milestone_id: milestone_id.to_string(),
        delegation_id: delegation_id.map(String::from),
        parent_delegation_id: None,
        session_id: Some(session_id.to_string()),
        message_id: message_id.map(String::from),
        provider_id: provider_id.to_string(),
        model_id: model_id.to_string(),
        role_name: format!("workflow:{step_id}"),
        stage: "workflow".into(),
        attempt_status,
        is_retry,
        billing_mode,
        usage_available,
        input_tokens: usage.and_then(|u| u.input),
        output_tokens: usage.and_then(|u| u.output),
        cache_read_tokens: usage.and_then(|u| u.cache_read),
        cache_write_tokens: usage.and_then(|u| u.cache_write),
        reasoning_tokens: usage.and_then(|u| u.reasoning),
        estimated_cost_usd,
        duration_ms,
    });
    estimated_cost_usd
}
