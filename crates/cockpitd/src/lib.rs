pub mod auth;
mod editor_toml;
pub mod lock;
mod provider_probes;
pub mod routes;
pub mod webhooks;

use auth::{resolve_or_create_token, TokenSource};
use cockpit_core::{
    config::Config, plan_run::Controller, workflow::default_workflows_dir, BackendRegistry,
    CockpitDb, PipelineRunner, TurnExecutor, WorktreeManager,
};
use lock::{now_iso_utc, DaemonDiscovery, DaemonLock, DiscoveryGuard};
use routes::{build_router, DAEMON_VERSION};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{broadcast, watch},
    task::JoinHandle,
};
use webhooks::{DaemonBroadcastEvent, DaemonEventSink};

pub const EVENT_CHANNEL_CAPACITY: usize = 512;

// Only the service operator may opt this daemon in. A typo or unavailable
// power probe must never silently turn a voluntary worker into a permanent one.
fn worker_policy() -> Option<fn() -> bool> {
    let mode = std::env::var_os("COCKPIT_WORKER_OFFER")?;
    Some(match mode.to_str() {
        Some("manual") => || true,
        #[cfg(target_os = "macos")]
        Some("ac") => || {
            std::process::Command::new("/usr/bin/pmset")
                .args(["-g", "batt"])
                .output()
                .is_ok_and(|out| {
                    out.status.success()
                        && out.stdout.starts_with(b"Now drawing from 'AC Power'")
                })
        },
        _ => {
            eprintln!("cockpitd: unsupported COCKPIT_WORKER_OFFER, blocking trigger polls");
            || false
        }
    })
}

pub struct DaemonState {
    provider_probes: provider_probes::ProviderProbes,
    quotas: cockpit_core::quota::QuotaCache,
    consult_locks: std::sync::Mutex<std::collections::HashSet<String>>,
    pub db: Arc<CockpitDb>,
    pub data_dir: PathBuf,
    pub home_dir: PathBuf,
    pub config_path: PathBuf,
    pub config: Arc<RwLock<Config>>,
    pub registry: Arc<RwLock<BackendRegistry>>,
    pub worktrees: WorktreeManager,
    pub turns: Arc<TurnExecutor>,
    pub workflows: Arc<PipelineRunner>,
    pub local_runs: Arc<Controller>,
    pub sink: Arc<DaemonEventSink>,
    pub events_tx: broadcast::Sender<DaemonBroadcastEvent>,
    pub shutdown_tx: watch::Sender<bool>,
    pub token: Arc<String>,
    pub started_at: Instant,
}

impl DaemonState {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        db: Arc<CockpitDb>,
        data_dir: PathBuf,
        config_path: PathBuf,
        config: Config,
        registry: BackendRegistry,
        home_dir: PathBuf,
        workflows_dir: Option<PathBuf>,
        token: String,
    ) -> Arc<Self> {
        let index = cockpit_core::tools::CodeIndex::new(Some(&data_dir), config.code_index);
        let config = Arc::new(RwLock::new(config));
        let registry = Arc::new(RwLock::new(registry));
        let worktrees = WorktreeManager::new();
        let turns = Arc::new(TurnExecutor::new(db.clone()).with_code_index(index));
        let (events_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let (shutdown_tx, _) = watch::channel(false);
        let sink = Arc::new(DaemonEventSink::new(
            db.clone(),
            config.clone(),
            events_tx.clone(),
        ));
        let workflows = Arc::new(
            PipelineRunner::new(
                db.clone(),
                turns.clone(),
                config.clone(),
                registry.clone(),
                home_dir.clone(),
                workflows_dir,
            )
            .with_data_dir(data_dir.clone())
            .with_worker_offer(worker_policy())
            .with_worktree_manager(worktrees.clone())
            .with_event_sink(sink.clone()),
        );

        let local_runs = Controller::new(db.clone(), workflows.clone(), config.clone());
        Arc::new(Self {
            provider_probes: Default::default(),
            quotas: Default::default(),
            consult_locks: Default::default(),
            db,
            data_dir,
            home_dir,
            config_path,
            config,
            registry,
            worktrees,
            turns,
            workflows,
            local_runs,
            sink,
            events_tx,
            shutdown_tx,
            token: Arc::new(token),
            started_at: Instant::now(),
        })
    }
}

pub struct DaemonOptions {
    pub bind_addr: Option<String>,
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub home_dir: PathBuf,
    pub workflows_dir: Option<PathBuf>,
}

/// Handle to a running `cockpitd` HTTP/SSE server with lock & discovery file guards.
pub struct RunningDaemon {
    pub addr: SocketAddr,
    pub base_url: String,
    pub token: String,
    pub token_source: TokenSource,
    pub state: Arc<DaemonState>,
    join_handle: Option<JoinHandle<Result<(), String>>>,
    trigger_handle: Option<JoinHandle<()>>,
    local_run_handle: Option<JoinHandle<()>>,
    reaper_handle: Option<JoinHandle<()>>,
    index_handle: Option<JoinHandle<()>>,
    _discovery: DiscoveryGuard,
    _lock: Arc<DaemonLock>,
}

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        // Even an embedding which forgets to await shutdown must not leave a
        // detached scheduler starting new jobs after losing daemon ownership.
        let _ = self.state.shutdown_tx.send(true);
    }
}

impl RunningDaemon {
    pub async fn start(options: DaemonOptions) -> Result<Self, String> {
        let config = Config::load_or_default(&options.config_path);
        let registry = BackendRegistry::from_config(&config);
        Self::start_with_config_and_registry(options, config, registry).await
    }

    pub async fn start_with_config_and_registry(
        options: DaemonOptions,
        config: Config,
        registry: BackendRegistry,
    ) -> Result<Self, String> {
        // 1. Acquire exclusive single-writer lock BEFORE opening SQLite or running recovery.
        let lock = Arc::new(DaemonLock::acquire(&options.data_dir)?);

        // 2. Resolve or generate Bearer token (always enabled).
        let (token, token_source) = resolve_or_create_token(&options.data_dir, &config.daemon)?;

        // 3. Open SQLite and run crash recovery under the exclusive lock.
        let db_path = options.data_dir.join("cockpit.db");
        let db = Arc::new(
            CockpitDb::open(&db_path)
                .map_err(|e| format!("Failed to open '{}': {e}", db_path.display()))?,
        );
        db.recover_interrupted_sessions()
            .map_err(|e| format!("Session recovery failed: {e}"))?;
        db.recover_plan_tasks()?;
        db.recover_assignments().map_err(|e| e.to_string())?;
        db.recover_interrupted_workflow_runs()
            .map_err(|e| format!("Workflow recovery failed: {e}"))?;
        db.recover_interrupted_delegations()
            .map_err(|e| format!("Delegation recovery failed: {e}"))?;

        let bind_str = options
            .bind_addr
            .unwrap_or_else(|| config.daemon.bind.clone());
        let listener = TcpListener::bind(&bind_str)
            .await
            .map_err(|e| format!("Failed to bind cockpitd on '{bind_str}': {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("Failed to read bound socket address: {e}"))?;
        let base_url = format!("http://{addr}");

        let workflows_dir = options
            .workflows_dir
            .or_else(|| Some(default_workflows_dir(&options.home_dir)));

        let state = DaemonState::build(
            db,
            options.data_dir.clone(),
            options.config_path,
            config,
            registry,
            options.home_dir,
            workflows_dir,
            token.clone(),
        );

        // Reconcile interrupted work under the daemon lock before accepting a
        // new start or waking a one-shot schedule.
        state.workflows.recover_writer_reservations()?;
        state.local_runs.recover()?;
        state.workflows.close_managed_gates()?;
        let discovery = DiscoveryGuard::write(
            &options.data_dir,
            &DaemonDiscovery {
                pid: std::process::id(),
                base_url: base_url.clone(),
                version: DAEMON_VERSION.into(),
                started_at: now_iso_utc(),
            },
        )?;

        let router = build_router(state.clone());
        let mut shutdown_rx = state.shutdown_tx.subscribe();
        let trigger_handle = spawn_trigger_scheduler(state.clone(), state.shutdown_tx.subscribe());
        let local_run_handle = spawn_local_runs(
            state.local_runs.clone(),
            state.workflows.clone(),
            state.shutdown_tx.subscribe(),
            lock.clone(),
        );
        let reaper_handle = spawn_worktree_reaper(state.clone(), state.shutdown_tx.subscribe());
        let index_handle = tokio::spawn(
            state.turns.code_index.clone().run_background(state.shutdown_tx.subscribe()),
        );

        let join_handle = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    while !*shutdown_rx.borrow() {
                        if shutdown_rx.changed().await.is_err() {
                            break;
                        }
                    }
                })
                .await
                .map_err(|e| format!("cockpitd server error: {e}"))
        });

        Ok(Self {
            addr,
            base_url,
            token,
            token_source,
            state,
            join_handle: Some(join_handle),
            trigger_handle: Some(trigger_handle),
            local_run_handle: Some(local_run_handle),
            reaper_handle: Some(reaper_handle),
            index_handle: Some(index_handle),
            _discovery: discovery,
            _lock: lock,
        })
    }

    pub async fn shutdown(mut self) -> Result<(), String> {
        let _ = self.state.shutdown_tx.send(true);
        if let Some(handle) = self.local_run_handle.take() {
            if handle.await.is_err() {
                // Even when the timer itself exits abnormally, workers must
                // lose permission to write before releasing the daemon lock.
                self.state.local_runs.shutdown().await;
            }
        }
        if let Some(th) = self.trigger_handle.take() {
            let _ = th.await;
        }
        if let Some(rh) = self.reaper_handle.take() {
            let _ = rh.await;
        }
        if let Some(ih) = self.index_handle.take() {
            let _ = ih.await;
        }
        if let Some(handle) = self.join_handle.take() {
            match handle.await {
                Ok(res) => res?,
                Err(e) => return Err(format!("cockpitd server task panicked: {e}")),
            }
        }
        // `_discovery` and `_lock` drop here, removing `daemon.json` and releasing `cockpitd.lock`.
        Ok(())
    }
}

// Keep the clock independent of trigger scripts, which can block their own
// loop for minutes. The controller owns admission, persistence and worker jobs.
fn spawn_local_runs(
    controller: Arc<Controller>,
    workflows: Arc<PipelineRunner>,
    mut shutdown: watch::Receiver<bool>,
    lock: Arc<DaemonLock>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut gates = tokio::task::JoinSet::new();
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() { break; }
                }
                _ = interval.tick() => {
                    while let Some(result) = gates.try_join_next() {
                        if !matches!(result, Ok(Ok(()))) {
                            eprintln!("cockpitd could not reconcile managed gates");
                        }
                    }
                    if gates.is_empty() {
                        let runner = workflows.clone();
                        gates.spawn_blocking(move || runner.close_managed_gates());
                    }
                    if let Err(err) = controller.tick() {
                        eprintln!("cockpitd local run clock error: {err}");
                    }
                }
            }
        }
        controller.shutdown().await;
        while gates.join_next().await.is_some() {}
        drop(lock);
    })
}

fn spawn_trigger_scheduler(
    state: Arc<DaemonState>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut last_tick: HashMap<String, Instant> = HashMap::new();
        let mut delay = Duration::ZERO;
        loop {
            tokio::select! {
                biased;
                _ = shutdown_rx.changed() => return,
                _ = tokio::time::sleep(delay) => {}
            }
            // Leave the normal directory refresh rate at 15s. During a managed
            // night wake at the next scheduled poll, without overlapping polls.
            let now = Instant::now();
            delay = Duration::from_secs(15);
            let triggers = state.workflows.list_triggers();
            last_tick.retain(|id, _| {
                triggers
                    .iter()
                    .any(|t| t.trigger.enabled && &t.trigger_id == id)
            });
            for trig in triggers.into_iter().filter(|t| t.trigger.enabled) {
                if *shutdown_rx.borrow() {
                    return;
                }
                let managed = trig.trigger.managed_poll_seconds;
                let period = Duration::from_secs(
                    managed.unwrap_or_else(|| trig.trigger.every_minutes.saturating_mul(60)),
                );
                let first = !last_tick.contains_key(&trig.trigger_id);
                let prev = last_tick.entry(trig.trigger_id.clone()).or_insert(now);
                let elapsed = now.saturating_duration_since(*prev);
                if !(first && managed.is_some()) && elapsed < period {
                    delay = delay.min(period - elapsed);
                    continue;
                }
                *prev = now;
                delay = delay.min(period);
                match state.workflows.tick_trigger(&trig.trigger_id).await {
                    Ok(outcome) => {
                        if let Some(ref err) = outcome.error {
                            eprintln!(
                                "{} cockpitd trigger '{}' error: {err}",
                                outcome.checked_at, trig.trigger_id
                            );
                        }
                        if !outcome.fired_run_ids.is_empty() {
                            eprintln!(
                                "{} cockpitd trigger '{}' fired runs: {:?}",
                                outcome.checked_at, trig.trigger_id, outcome.fired_run_ids
                            );
                        }
                        if !outcome.skipped_reasons.is_empty() {
                            eprintln!(
                                "{} cockpitd trigger '{}' skipped: {:?}",
                                outcome.checked_at, trig.trigger_id, outcome.skipped_reasons
                            );
                        }
                    }
                    Err(err) => {
                        eprintln!(
                            "{} cockpitd trigger '{}' tick failed: {err}",
                            now_iso_utc(),
                            trig.trigger_id
                        );
                    }
                }
            }
            delay = delay
                .saturating_sub(now.elapsed())
                .max(Duration::from_millis(250));
        }
    })
}

fn spawn_worktree_reaper(
    state: Arc<DaemonState>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let interval_mins = {
            let cfg = state.config.read().unwrap();
            cfg.worktrees.reaper_interval_mins.max(1)
        };
        let mut interval = tokio::time::interval(Duration::from_secs(interval_mins * 60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        return;
                    }
                }
                _ = interval.tick() => {
                    if *shutdown_rx.borrow() {
                        return;
                    }
                    let (wt_root, default_ttl) = {
                        let cfg = state.config.read().unwrap();
                        (
                            cfg.worktrees.resolve_root_dir(&state.data_dir, &state.home_dir),
                            cfg.worktrees.default_ttl_hours,
                        )
                    };
                    let _ = state
                        .worktrees
                        .reap_expired_worktrees(state.db.clone(), wt_root, default_ttl)
                        .await;
                }
            }
        }
    })
}

pub fn default_home_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            if !profile.trim().is_empty() {
                return PathBuf::from(profile);
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(".")
}

pub fn resolve_token_status(data_dir: &Path, config_path: &Path) -> Result<String, String> {
    let config = Config::load_or_default(config_path);
    let (_token, source) = resolve_or_create_token(data_dir, &config.daemon)?;
    Ok(format!("{} configured=true", source.describe()))
}
