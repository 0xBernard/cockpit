//! Admission, idempotency and lifecycle for one daemon. No remote queue is required.
use super::{git, Journal, Mode, Preview, Request, Run, StageModel, Submission};
use crate::{
    config::Config,
    store::{now_unix_secs, sha256_hex},
    workflow::{LocalWorkflow, WorkflowStepDef},
    CockpitDb, PipelineRunner,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, RwLock,
    },
    time::Duration,
};

pub(super) type Outcome<T> = Result<T, String>;

pub(super) struct Active {
    pub cancel: Arc<AtomicBool>,
    stop_at: u64,
    request: Option<String>,
}

pub struct Controller {
    pub(super) db: Arc<CockpitDb>,
    pub(super) workflows: Arc<PipelineRunner>,
    config: Arc<RwLock<Config>>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    // Serializes admission, user actions and checkpoints. Never held around
    // provider calls, project checks or long-running repository operations.
    active: Mutex<HashMap<String, Active>>,
    pub(super) closing: AtomicBool,
}

fn hash(value: impl serde::Serialize) -> Outcome<String> {
    serde_json::to_vec(&value)
        .map(|b| sha256_hex(&b))
        .map_err(|_| "Cannot pin these settings".into())
}

pub(crate) fn repository_id(root: &Path) -> Outcome<String> {
    hash(git::repo_key(root)?)
}

impl Controller {
    pub fn new(
        db: Arc<CockpitDb>,
        workflows: Arc<PipelineRunner>,
        config: Arc<RwLock<Config>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            workflows,
            config,
            clock: Arc::new(now_unix_secs),
            active: Mutex::default(),
            closing: AtomicBool::new(false),
        })
    }

    #[cfg(test)]
    pub(super) fn for_test(
        db: Arc<CockpitDb>,
        workflows: Arc<PipelineRunner>,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Arc<Self> {
        let mut ctrl = Self::new(db, workflows, Arc::new(RwLock::new(Config::default())));
        let c = Arc::get_mut(&mut ctrl).unwrap();
        c.clock = clock;
        ctrl
    }

    pub(super) fn now(&self) -> u64 {
        (self.clock)()
    }

    fn lock(&self) -> Outcome<MutexGuard<'_, HashMap<String, Active>>> {
        self.active
            .lock()
            .map_err(|_| "Local run controller unavailable".into())
    }

    fn workspace(&self, q: &Request) -> Outcome<(PathBuf, String, Option<String>)> {
        let w = self
            .db
            .get_workspace(&q.workspace_id)
            .map_err(|_| "Cannot load the workspace")?
            .ok_or("Choose a registered workspace")?;
        let root = PathBuf::from(w.root_path)
            .canonicalize()
            .map_err(|_| "Workspace is missing")?;
        if !root.is_dir() {
            return Err("Workspace is missing".into());
        }
        if q.mode == Mode::ReadOnly
            && !root
                .join(".git")
                .try_exists()
                .map_err(|_| "Cannot inspect workspace")?
        {
            return Ok((root.clone(), hash(&root)?, None));
        }
        let repository = repository_id(&root)?;
        let base = git::head(&root)?;
        Ok((root, repository, Some(base)))
    }

    fn resolve(&self, q: Request) -> Outcome<(Preview, String)> {
        q.validate()?;
        let (root, repo, base) = self.workspace(&q)?;
        let workflow = self.workflows.resolve_local_workflow(&root, &q)?;
        let digest = hash((
            "local-stack-v2",
            &q,
            &repo,
            &root,
            &base,
            &workflow.identity,
        ))?;
        let mut readiness = (self.capacity()? == 0)
            .then(|| "New local runs are disabled in daemon settings".to_string())
            .or(workflow.permission_blocker)
            .or_else(|| self.check_storage(&root, &q, base.is_some()).err());
        let mut branches = vec![];
        if q.mode != Mode::ReadOnly {
            for (index, item) in q.items.iter().enumerate() {
                let slug = item
                    .title
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("-")
                    .to_ascii_lowercase();
                let stem = slug[..slug.len().min(36)].trim_end_matches('-');
                let label = if stem.is_empty() { "plan" } else { stem };
                let branch = format!(
                    "{}/{:02}-{label}-{}",
                    q.branch_prefix,
                    index + 1,
                    &digest[..8]
                );
                if git::tip(&root, &branch)?.is_some() {
                    readiness =
                        Some("An output branch already exists. Choose a fresh prefix.".into());
                }
                branches.push(branch);
            }
        }
        let def = workflow.definition;
        let mut preview = Preview {
            digest,
            base,
            branches,
            request: q,
            readiness,
            permission_notes: workflow.permission_notes,
            isolation_steps: workflow.isolation_steps,
            workflow_title: def.title,
            step_count: def.steps.len(),
            provider_id: workflow.provider_id,
            model_id: workflow.model_id,
            ..Preview::default()
        };
        for step in def.steps {
            match step {
                WorkflowStepDef::Skill {
                    id,
                    title,
                    provider: Some(provider_id),
                    model: Some(model_id),
                    ..
                } => preview.models.push(StageModel {
                    step_id: id,
                    title,
                    provider_id,
                    model_id,
                }),
                WorkflowStepDef::Gate { .. } => preview.gate_count += 1,
                WorkflowStepDef::Check {
                    command,
                    skipped: false,
                    ..
                } => {
                    preview.check_count += 1;
                    preview.commands.push(command);
                }
                WorkflowStepDef::Script { command, .. } => preview.commands.push(command),
                _ => (),
            }
        }
        Ok((preview, repo))
    }

    pub fn preview(&self, q: Request) -> Outcome<Preview> {
        Ok(self.resolve(q)?.0)
    }

    pub fn start(&self, sub: Submission) -> Outcome<Run> {
        if sub.key.is_empty()
            || sub.key.len() > 128
            || !sub.key.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err("Supply a unique request key".into());
        }
        let fingerprint = hash((&sub.digest, &sub.request))?;
        if let Some(old) = self.db.local_by_key(&sub.key, &fingerprint)? {
            return Ok(old.run);
        }
        let (preview, repo) = self.resolve(sub.request)?;
        let _guard = self.lock()?;
        if self.closing.load(Ordering::Acquire) {
            return Err("Daemon is shutting down".into());
        }
        // Another request may have been admitted while resolving the preview.
        if let Some(old) = self.db.local_by_key(&sub.key, &fingerprint)? {
            return Ok(old.run);
        }
        if sub.digest != preview.digest {
            return Err("Project, workflow or settings changed. Preview again.".into());
        }
        if let Some(why) = preview.readiness {
            return Err(why);
        }
        let job = Journal::new(preview, repo, self.now());
        self.db.insert_local(&job, &sub.key, &fingerprint)?;
        Ok(job.run)
    }

    pub fn list(&self) -> Outcome<Vec<Run>> {
        let (jobs, unreadable) = self.db.local_rows(None)?;
        let mut runs: Vec<_> = jobs.into_iter().map(|j| j.run).collect();
        // List-only notices. Never construct a recoverable journal or expose
        // untrusted fields from the damaged payload.
        runs.extend(unreadable.into_iter().map(|id| Run {
            id,
            status: "unavailable".into(),
            reason: "Could not read this completed stack. Its record was left untouched.".into(),
            ..Run::default()
        }));
        Ok(runs)
    }

    pub fn get(&self, id: &str) -> Outcome<Run> {
        Ok(self.db.local(id)?.run)
    }

    pub fn action(&self, id: &str, action: &str) -> Outcome<Run> {
        let mut guard = self.lock()?;
        let mut job = self.db.local(id)?;
        match (action, job.run.status.as_str()) {
            ("resume", "paused") => {
                job.snapshot.validate_model_selections(&self.workflows)?;
                if self.now() >= job.run.stop_at {
                    return Err("Time limit reached. Preview a new run.".into());
                }
                job.run.status = if job.run.start_at > self.now() {
                    "scheduled"
                } else {
                    "queued"
                }
                .into();
                job.run.phase = "Waiting to resume".into();
                job.run.reason.clear();
            }
            ("pause", "scheduled" | "queued") if !job.in_flight => {
                job.finish("paused", "Paused before start")
            }
            ("stop", "paused" | "scheduled" | "queued") => {
                self.close_gate(&job)?;
                job.finish("stopped", "Stopped by user");
            }
            ("pause" | "stop", "running") => {
                let worker = guard.get_mut(id).ok_or("Worker is no longer active")?;
                if worker.request.as_deref() == Some("stop") {
                    return Ok(job.run);
                }
                job.requested = Some(action.into());
                job.run.reason = if action == "stop" {
                    "Stopping"
                } else {
                    "Pausing at the next checkpoint"
                }
                .into();
                self.db.save_local(&job)?;
                worker.request = job.requested.clone();
                if action == "stop" {
                    worker.cancel.store(true, Ordering::Release);
                }
                return Ok(job.run);
            }
            _ => return Err("This action is unavailable for the current run state".into()),
        }
        self.db.save_local(&job)?;
        Ok(job.run)
    }

    /// Invoked once under the daemon's exclusive lock. Never assume a paid
    /// operation was not sent. Resume only from a known, durable boundary.
    pub fn recover(&self) -> Outcome<()> {
        let guard = self.lock()?;
        if !guard.is_empty() {
            return Err("Local workers are still active".into());
        }
        let (jobs, unreadable) = self.db.local_rows(None)?;
        for id in unreadable {
            eprintln!("Could not read completed stack {id:?}. Its record was left untouched.");
        }
        for mut j in jobs {
            if j.run.workflow_id.is_empty() {
                // Preserve history from the pre-workflow experimental build.
                // It did not ask the user to choose a workflow.
                if matches!(
                    j.run.status.as_str(),
                    "running" | "scheduled" | "queued" | "paused"
                ) {
                    j.finish(
                        "blocked",
                        "This earlier run has no workflow. Preview a new stack.",
                    );
                    self.db.save_local(&j)?;
                }
                continue;
            }
            if j.run.status != "running" {
                continue;
            }
            let stopping = j.requested.as_deref() == Some("stop");
            if j.in_flight {
                // A crash between creating the child row and attaching its
                // worktree must only quarantine that stack, never the daemon.
                match self.find_child(&j) {
                    Ok(Some(child)) if child.status == "awaiting_decision" => {
                        j.run.items[j.index].workflow_run_id = Some(child.id);
                        if stopping || self.now() >= j.run.stop_at {
                            self.close_gate(&j)?;
                            j.finish(
                                "stopped",
                                "Stack stopped or expired before the daemon restarted",
                            );
                        } else {
                            j.run.status = "queued".into();
                        }
                    }
                    other => {
                        let reason = other.ok().flatten().and_then(|child| {
                            j.run.items[j.index].workflow_run_id = Some(child.id.clone());
                            crate::workflow::diagnostics::interruption(&child)
                        });
                        j.finish("uncertain", reason.as_deref().unwrap_or(
                            "Interrupted during a workflow. Inspect its run before starting new work.",
                        ));
                    }
                }
            } else if stopping {
                j.finish("stopped", "Stopped before the daemon restarted");
            } else {
                j.finish(
                    "paused",
                    "Daemon restarted. Resume to verify the last checkpoint.",
                );
            }
            self.db.save_local(&j)?;
        }
        Ok(())
    }

    pub fn tick(self: &Arc<Self>) -> Outcome<()> {
        self.tick_with_capacity(self.capacity()?)
    }

    fn capacity(&self) -> Outcome<usize> {
        let config = self
            .config
            .read()
            .map_err(|_| "Daemon settings unavailable")?;
        Ok(config.daemon.local_run_capacity.min(32))
    }

    fn tick_with_capacity(self: &Arc<Self>, limit: usize) -> Outcome<()> {
        let mut guard = self.lock()?;
        if self.closing.load(Ordering::Acquire) {
            return Ok(());
        }
        let now = self.now();
        for worker in guard.values().filter(|w| w.stop_at <= now) {
            worker.cancel.store(true, Ordering::Release);
        }
        for mut job in self.db.local_rows(Some(now))?.0 {
            if now >= job.run.stop_at
                || (job
                    .run
                    .items
                    .get(job.index)
                    .is_some_and(|item| item.status == "waiting")
                    && job.snapshot.request.last_start.is_some_and(|t| now > t))
            {
                self.close_gate(&job)?;
                job.finish(
                    "missed",
                    "The start window closed. This run will not roll over.",
                );
                self.db.save_local(&job)?;
                continue;
            }
            if limit == 0 || guard.contains_key(&job.run.id) {
                continue;
            }
            if guard.len() >= limit && self.db.local_compute_in_use()? >= limit {
                continue;
            }
            if let Err(why) = job.snapshot.validate_model_selections(&self.workflows) {
                job.finish("blocked", &why);
                self.db.save_local(&job)?;
                continue;
            }
            let id = job.run.id.clone();
            let hold = if job.run.mode == Mode::ReadOnly {
                None
            } else {
                match self.workflows.reserve_stack(&job) {
                    Ok(Some(hold)) => Some(hold),
                    Ok(None) => continue,
                    Err(why) => {
                        job.finish("blocked", &why);
                        self.db.save_local(&job)?;
                        continue;
                    }
                }
            };
            let cancel = Arc::new(AtomicBool::new(false));
            job.run.status = "running".into();
            job.run.phase = "Checking the project and workflow".into();
            let Some(slot) = self.workflows.admit_local_compute(limit)? else {
                continue;
            };
            self.db.save_local(&job)?;
            drop(slot);
            guard.insert(
                id.clone(),
                Active {
                    stop_at: job.run.stop_at,
                    cancel: cancel.clone(),
                    request: job.requested.clone(),
                },
            );
            let controller = self.clone();
            tokio::task::spawn_blocking(move || {
                let _writer = hold;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    controller.execute(&mut job, &cancel)
                }));
                if let Ok(mut guard) = controller.lock() {
                    let Some(active) = guard.remove(&id) else {
                        return;
                    };
                    let failed = match result {
                        Ok(r) => r.err(),
                        Err(_) => Some("Worker interrupted".to_owned()),
                    };
                    if active.request.as_deref() == Some("stop") {
                        let _ = controller.close_gate(&job);
                        job.finish("stopped", "Stopped by user");
                    } else if let Some(why) = failed {
                        if job.in_flight {
                            job.finish("uncertain", &why);
                        } else if controller.now() >= job.run.stop_at {
                            job.finish("blocked", "Time limit reached");
                        } else if controller.closing.load(Ordering::Acquire) {
                            job.finish("paused", "Daemon stopped at a safe checkpoint");
                        } else {
                            job.finish("blocked", &why);
                        }
                    }
                    if controller.db.save_local(&job).is_err() {
                        eprintln!("Could not finalize the local run journal. Recovery required.");
                    }
                }
            });
        }
        Ok(())
    }

    /// Execute this exact resolved definition, even if a catalog file is
    /// replaced while the runner is creating the worktree.
    pub(super) fn verify(&self, job: &Journal) -> Outcome<(PathBuf, LocalWorkflow)> {
        let snap = &job.snapshot;
        snap.validate_model_selections(&self.workflows)?;
        let (root, repo, base) = self.workspace(&snap.request)?;
        let workflow = self
            .workflows
            .resolve_local_workflow(&root, &snap.request)?;
        if let Some(why) = workflow.permission_blocker {
            return Err(why);
        }
        let digest = hash((
            "local-stack-v2",
            &snap.request,
            &repo,
            &root,
            &base,
            &workflow.identity,
        ))?;
        if job.repository != repo || snap.digest != digest {
            return Err("Project, base revision or workflow changed. Preview again.".into());
        }
        Ok((root, workflow))
    }

    /// Authorize a dispatch under the same lock as pause and stop.
    pub(super) fn checkpoint(&self, job: &mut Journal, dispatch: bool) -> Outcome<bool> {
        let guard = self.lock()?;
        let owner = guard.get(&job.run.id).ok_or("Worker ownership lost")?;
        job.requested = owner.request.clone();
        if owner.request.as_deref() == Some("stop") {
            return Err("Stopped by user".into());
        }
        if owner.request.as_deref() == Some("pause") && !job.in_flight && job.candidate.is_none() {
            job.finish("paused", "Paused between plans");
            return Ok(false);
        }
        if dispatch {
            if owner.cancel.load(Ordering::Acquire) || self.now() >= job.run.stop_at {
                return Err("No time left to start another workflow".into());
            }
            job.run.items[job.index].status = "running".into();
            job.in_flight = true;
        }
        self.db.save_local(job)?;
        Ok(true)
    }

    pub async fn shutdown(&self) {
        self.closing.store(true, Ordering::Release);
        loop {
            {
                let Ok(guard) = self.lock() else {
                    return;
                };
                if guard.is_empty() {
                    return;
                }
                for active in guard.values() {
                    active.cancel.store(true, Ordering::Release);
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}
