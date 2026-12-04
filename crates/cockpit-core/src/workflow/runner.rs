use super::{
    checks::{
        detect_workspace_check_command, run_shell_check, truncate_utf8_prefix, wait_cancelled,
    },
    prompt::build_skill_turn_input,
    schema::{load_workflows, WorkflowDefinition, WorkflowStepDef, WorkflowSummary},
    skills::{discover_skills, resolve_skill_markdown, SkillSummary},
    GateDecision, NoopEventSink, StartRunResult, StartWorkflowRequest, StepFeedback,
    WorkflowError, WorkflowEvent, WorkflowEventSink,
};
use crate::{
    config::{Config, ProviderConfig},
    store::{now_iso, sha256_hex, WorkflowRunRecord},
    BackendRegistry, CockpitDb, Mode, SandboxPolicy, TurnEvent, TurnEventEnvelope, TurnExecutor,
    TurnFinalStatus,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::sync::{watch, Notify};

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

pub(crate) fn count_failed_checks_since_last_gate(
    run: &WorkflowRunRecord,
    check_step_id: &str,
) -> u32 {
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
