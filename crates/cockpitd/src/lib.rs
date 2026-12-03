pub mod auth;
pub mod lock;
pub mod routes;
pub mod webhooks;

use auth::{resolve_or_create_token, TokenSource};
use cockpit_core::{
    config::Config, workflow::default_workflows_dir, BackendRegistry, CockpitDb, PipelineRunner,
    TurnExecutor,
};
use lock::{now_iso_utc, DaemonDiscovery, DaemonLock, DiscoveryGuard};
use routes::{build_router, DAEMON_VERSION};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::Instant,
};
use tokio::{
    net::TcpListener,
    sync::{broadcast, watch},
    task::JoinHandle,
};
use webhooks::{DaemonBroadcastEvent, DaemonEventSink};

pub const EVENT_CHANNEL_CAPACITY: usize = 512;

pub struct DaemonState {
    pub db: Arc<CockpitDb>,
    pub config_path: PathBuf,
    pub config: Arc<RwLock<Config>>,
    pub registry: Arc<RwLock<BackendRegistry>>,
    pub turns: Arc<TurnExecutor>,
    pub workflows: Arc<PipelineRunner>,
    pub events_tx: broadcast::Sender<DaemonBroadcastEvent>,
    pub shutdown_tx: watch::Sender<bool>,
    pub token: Arc<String>,
    pub started_at: Instant,
}

impl DaemonState {
    pub fn build(
        db: Arc<CockpitDb>,
        config_path: PathBuf,
        config: Config,
        registry: BackendRegistry,
        home_dir: PathBuf,
        workflows_dir: Option<PathBuf>,
        token: String,
    ) -> Arc<Self> {
        let config = Arc::new(RwLock::new(config));
        let registry = Arc::new(RwLock::new(registry));
        let turns = Arc::new(TurnExecutor::new(db.clone()));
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
                home_dir,
                workflows_dir,
            )
            .with_event_sink(sink),
        );

        Arc::new(Self {
            db,
            config_path,
            config,
            registry,
            turns,
            workflows,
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
    _discovery: DiscoveryGuard,
    _lock: DaemonLock,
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
        let lock = DaemonLock::acquire(&options.data_dir)?;

        // 2. Resolve or generate Bearer token (always enabled).
        let (token, token_source) = resolve_or_create_token(&options.data_dir, &config.daemon)?;

        // 3. Open SQLite and run crash recovery under the exclusive lock.
        let db_path = options.data_dir.join("cockpit.db");
        let db = Arc::new(
            CockpitDb::open(&db_path)
                .map_err(|e| format!("Failed to open '{}': {e}", db_path.display()))?,
        );
        let _ = db.recover_interrupted_sessions();
        let _ = db.recover_interrupted_workflow_runs();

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
            options.config_path,
            config,
            registry,
            options.home_dir,
            workflows_dir,
            token.clone(),
        );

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
            _discovery: discovery,
            _lock: lock,
        })
    }

    pub async fn shutdown(mut self) -> Result<(), String> {
        let _ = self.state.shutdown_tx.send(true);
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
