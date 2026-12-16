//! Admission, idempotency and lifecycle for one daemon. No remote queue is required.
use super::{git, runner::CodexRunner, Executor, Journal, Mode, Preview, Request, Run, Submission};
use crate::{
    adapters::resolve_binary,
    config::Config,
    store::{now_unix_secs, sha256_hex},
    CockpitDb,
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
    repository: String,
    pub cancel: Arc<AtomicBool>,
    stop_at: u64,
    request: Option<String>,
}

pub struct Controller {
    db: Arc<CockpitDb>,
    pub(super) data_dir: PathBuf,
    config: Arc<RwLock<Config>>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    // Serializes admission, user actions and checkpoints. Never held around
    // provider calls, project checks or long-running repository operations.
    active: Mutex<HashMap<String, Active>>,
    closing: AtomicBool,
    #[cfg(test)]
    fake: Option<Arc<dyn Executor>>,
}

fn hash(value: impl serde::Serialize) -> Outcome<String> {
    serde_json::to_vec(&value)
        .map(|b| sha256_hex(&b))
        .map_err(|_| "Cannot pin these settings".into())
}

impl Controller {
    pub fn new(db: Arc<CockpitDb>, data_dir: PathBuf, config: Arc<RwLock<Config>>) -> Arc<Self> {
        Arc::new(Self {
            db,
            data_dir,
            config,
            clock: Arc::new(now_unix_secs),
            active: Mutex::default(),
            closing: AtomicBool::new(false),
            #[cfg(test)]
            fake: None,
        })
    }

    #[cfg(test)]
    pub(super) fn for_test(
        db: Arc<CockpitDb>,
        data_dir: PathBuf,
        executor: Arc<dyn Executor>,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Arc<Self> {
        let mut ctrl = Self::new(db, data_dir, Arc::new(RwLock::new(Config::default())));
        let c = Arc::get_mut(&mut ctrl).unwrap();
        c.fake = Some(executor);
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

    fn provider(&self) -> Outcome<(String, Arc<dyn Executor>)> {
        #[cfg(test)]
        if let Some(e) = &self.fake {
            return Ok(("fixture".into(), e.clone()));
        }
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err("Local agent isolation requires macOS or Linux".into());
        }
        let cfg = self
            .config
            .read()
            .map_err(|_| "Provider settings unavailable")?;
        let p = cfg
            .providers
            .get("codex")
            .filter(|p| p.enabled && p.transport == "codex_cli")
            .ok_or("Enable the Codex CLI provider before starting a local run")?;
        let binary = resolve_binary(p.binary.as_deref().unwrap_or(Path::new("codex")))
            .and_then(|p| p.canonicalize().ok())
            .ok_or("The configured Codex executable is unavailable")?;
        let meta = binary
            .metadata()
            .map_err(|_| "Cannot inspect the configured Codex executable")?;
        let identity = hash((&binary, meta.len(), meta.modified().ok(), &p.model_catalog))?;
        Ok((identity, Arc::new(CodexRunner::new(binary))))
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
        let repository = hash(git::repo_key(&root)?)?;
        let base = git::head(&root)?;
        Ok((root, repository, Some(base)))
    }

    fn pin(q: &Request, repo: &str, base: &Option<String>, provider: &str) -> Outcome<String> {
        hash(("local-run-v1", q, repo, base, provider))
    }

    fn resolve(&self, q: Request) -> Outcome<(Preview, String)> {
        let max_sessions = q.validate()?;
        let (root, repo, base) = self.workspace(&q)?;
        let (provider, mut readiness) = match self.provider() {
            Ok((identity, _)) => (identity, None),
            Err(why) => (String::new(), Some(why)),
        };
        if self.capacity()? == 0 {
            readiness = Some("New local runs are disabled in daemon settings".into());
        }
        let digest = Self::pin(&q, &repo, &base, &provider)?;
        let mut branches = vec![];
        if q.mode != Mode::ReadOnly {
            for i in 1..=q.items.len() {
                let branch = format!("{}/{}-{i}", q.branch_prefix, &digest[..12]);
                if git::tip(&root, &branch)?.is_some() {
                    readiness =
                        Some("An output branch already exists. Choose a fresh prefix.".into());
                }
                branches.push(branch);
            }
        }
        Ok((
            Preview {
                digest,
                base,
                branches,
                max_sessions,
                request: q,
                readiness,
            },
            repo,
        ))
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
            return Err("Workspace, provider or run settings changed. Preview again.".into());
        }
        if let Some(why) = preview.readiness {
            return Err(why);
        }
        let job = Journal::new(preview, repo, self.now());
        self.db.insert_local(&job, &sub.key, &fingerprint)?;
        Ok(job.run)
    }

    pub fn list(&self) -> Outcome<Vec<Run>> {
        Ok(self
            .db
            .local_rows(None)?
            .into_iter()
            .map(|j| j.run)
            .collect())
    }

    pub fn get(&self, id: &str) -> Outcome<Run> {
        Ok(self.db.local(id)?.run)
    }

    pub fn action(&self, id: &str, action: &str) -> Outcome<Run> {
        let mut guard = self.lock()?;
        let mut job = self.db.local(id)?;
        match (action, job.run.status.as_str()) {
            ("resume", "paused") => {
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
            ("pause", "scheduled" | "queued") => job.finish("paused", "Paused before start"),
            ("stop", "paused" | "scheduled" | "queued") => job.finish("stopped", "Stopped by user"),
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
        for mut j in self
            .db
            .local_rows(None)?
            .into_iter()
            .filter(|j| j.run.status == "running")
        {
            if j.requested.as_deref() == Some("stop") {
                j.finish("stopped", "Stopped before the daemon restarted");
            } else if j.in_flight {
                j.finish(
                    "uncertain",
                    "Interrupted during an agent session. Inspect the result before starting new work.",
                );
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
        for mut job in self.db.local_rows(Some(now))? {
            if now >= job.run.stop_at
                || (job
                    .run
                    .items
                    .get(job.index)
                    .is_some_and(|item| item.status == "waiting")
                    && job.snapshot.request.last_start.is_some_and(|t| now > t))
            {
                job.finish(
                    "missed",
                    "The start window closed. This run will not roll over.",
                );
                self.db.save_local(&job)?;
                continue;
            }
            if guard.len() >= limit || guard.values().any(|w| w.repository == job.repository) {
                continue;
            }
            let id = job.run.id.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            job.run.status = "running".into();
            job.run.phase = "Checking the workspace and coding tool".into();
            self.db.save_local(&job)?;
            guard.insert(
                id.clone(),
                Active {
                    repository: job.repository.clone(),
                    stop_at: job.run.stop_at,
                    cancel: cancel.clone(),
                    request: None,
                },
            );
            let controller = self.clone();
            tokio::task::spawn_blocking(move || {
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

    pub(super) fn verify(&self, job: &Journal) -> Outcome<(PathBuf, Arc<dyn Executor>)> {
        let snap = &job.snapshot;
        let (root, repo, base) = self.workspace(&snap.request)?;
        let (provider, executor) = self.provider()?;
        if job.repository != repo
            || snap.digest != Self::pin(&snap.request, &repo, &base, &provider)?
        {
            return Err("Workspace, base revision or provider changed. Preview again.".into());
        }
        Ok((root, executor))
    }

    /// Authorize the next action and persist it while holding the same mutex
    /// that processes pause and stop. No race between admitting and recording a call.
    pub(super) fn checkpoint(&self, job: &mut Journal, starting_session: bool) -> Outcome<bool> {
        let guard = self.lock()?;
        let owner = guard.get(&job.run.id).ok_or("Worker ownership lost")?;
        job.requested = owner.request.clone();
        if owner.request.as_deref() == Some("stop") {
            return Err("Stopped by user".into());
        }
        // Complete a pending ref transaction before pausing. No new call starts.
        if owner.request.as_deref() == Some("pause") && !job.in_flight && job.candidate.is_none() {
            job.finish("paused", "Paused at a safe checkpoint");
            return Ok(false);
        }
        if starting_session {
            if job.run.sessions >= job.run.max_sessions {
                return Err("Session limit reached".into());
            }
            if owner.cancel.load(Ordering::Acquire) || self.now() >= job.run.stop_at {
                return Err("No time left to start another session".into());
            }
            job.in_flight = true;
            job.run.sessions += 1;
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
