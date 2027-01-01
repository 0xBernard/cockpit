//! A bootstrap reads fresh workspace data even when a provider CLI is slow.
//! These snapshots are only for display. Explicit checks and turns still use the live backend.
use crate::{webhooks::DaemonBroadcastEvent, DaemonState};
use cockpit_core::{
    config::ProviderConfig,
    store::{now_iso, sha256_hex},
    Backend, BackendHealth, ModelSpec,
};
use futures_util::future::join_all;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::sync::watch;

const FRESH_FOR: Duration = Duration::from_secs(60);
const MAX_STALE: Duration = Duration::from_secs(300);
const FIRST_LOAD: Duration = Duration::from_millis(120);
// ACP can initialize, open a session and close it with separate 12s, 12s
// and 5s deadlines. Leave time for its own cleanup off the request path.
const PROBE_DEADLINE: Duration = Duration::from_secs(40);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadMode {
    // Compact bootstrap never launches a probe or waits for a running one.
    Cached,
    // Full bootstrap lets slow providers finish off the request path.
    Background,
    // The dedicated provider endpoint requests fresh, bounded observations.
    Refresh,
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub health: BackendHealth,
    pub models: Vec<ModelSpec>,
    pub checked_at: Option<String>,
    pub health_stale: bool,
    pub models_stale: bool,
    completed: Instant,
}

type ResultSender = watch::Sender<Option<Arc<Snapshot>>>;
type ResultSlot = watch::Receiver<Option<Arc<Snapshot>>>;

struct Entry {
    mode: ReadMode,
    fingerprint: String,
    backend: Weak<dyn Backend>,
    result: ResultSlot,
}

#[derive(Default)]
pub(crate) struct ProviderProbes(Mutex<HashMap<String, Entry>>);

impl ProviderProbes {
    pub fn invalidate(&self, id: &str) {
        self.0.lock().unwrap().remove(id);
    }

    pub fn has_results(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .values()
            .any(|e| e.result.borrow().is_some())
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    // Each new backend gets a distinct channel. A late answer from a replaced
    // adapter can only reach readers of the old channel, never the new cache.
    fn subscribe(
        &self,
        mode: ReadMode,
        id: &str,
        config: &ProviderConfig,
        backend: &Arc<dyn Backend>,
    ) -> Option<(ResultSlot, Option<ResultSender>)> {
        // A changed credential source, transport or base URL invalidates old observations.
        let fingerprint = sha256_hex(&serde_json::to_vec(config).unwrap_or_default());
        let mut entries = self.0.lock().unwrap();
        let identity = Arc::downgrade(backend);
        let old = entries.get(id).filter(|e| e.fingerprint == fingerprint);
        if mode == ReadMode::Cached {
            return old.map(|e| (e.result.clone(), None));
        }
        if let Some(e) = old.filter(|e| e.backend.ptr_eq(&identity)) {
            // A manual refresh must not wait for a slower background check.
            if !e.result.is_closed() && (mode == ReadMode::Background || e.mode == mode) {
                return Some((e.result.clone(), None));
            }
            if mode == ReadMode::Background
                && e.result
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| s.completed.elapsed() < FRESH_FOR)
            {
                return Some((e.result.clone(), None));
            }
        }
        let cached = old
            .and_then(|e| e.result.borrow().clone())
            .filter(|s| s.completed.elapsed() < MAX_STALE);
        let (sender, result) = watch::channel(cached);
        entries.insert(
            id.to_owned(),
            Entry {
                fingerprint,
                mode,
                backend: identity,
                result: result.clone(),
            },
        );
        Some((result, Some(sender)))
    }
}

pub(crate) fn unavailable(message: &str) -> BackendHealth {
    BackendHealth {
        reachable: false,
        authenticated: None,
        version: None,
        message: Some(message.into()),
    }
}

async fn check(
    mode: ReadMode,
    backend: Arc<dyn Backend>,
    cached: Option<Arc<Snapshot>>,
) -> Snapshot {
    let (health_timeout, models_timeout) = if mode == ReadMode::Refresh {
        (Duration::from_secs(3), Duration::from_secs(5))
    } else {
        (PROBE_DEADLINE, PROBE_DEADLINE)
    };
    let (health, models) = tokio::join!(
        tokio::time::timeout(health_timeout, backend.health_check()),
        tokio::time::timeout(models_timeout, backend.list_models())
    );
    let health = health.ok().and_then(Result::ok);
    let models = models.ok().and_then(Result::ok);
    Snapshot {
        health_stale: health.is_none(),
        models_stale: models.is_none(),
        checked_at: if health.is_some() {
            Some(now_iso())
        } else {
            cached.as_ref().and_then(|s| s.checked_at.clone())
        },
        health: health
            .or_else(|| cached.as_ref().map(|s| s.health.clone()))
            .unwrap_or_else(|| unavailable("Health check unavailable")),
        models: models
            .or_else(|| cached.as_ref().map(|s| s.models.clone()))
            .unwrap_or_default()
            .into_iter()
            .filter(cockpit_core::model_policy::allowed_model)
            .collect(),
        completed: Instant::now(),
    }
}

pub(crate) struct Reading {
    pub value: Option<Arc<Snapshot>>,
    pub refreshing: bool,
}

pub(crate) async fn read<'a>(
    state: &DaemonState,
    mode: ReadMode,
    enabled: impl Iterator<Item = (&'a str, &'a ProviderConfig, &'a Arc<dyn Backend>)>,
) -> HashMap<String, Reading> {
    let mut slots = HashMap::new();
    let mut jobs = Vec::new();
    for (id, cfg, backend) in enabled {
        let Some((slot, sender)) = state.provider_probes.subscribe(mode, id, cfg, backend) else {
            continue;
        };
        if let Some(sender) = sender {
            let backend = backend.clone();
            let cached = slot.borrow().clone();
            jobs.push(async move {
                let _ = sender.send(Some(Arc::new(check(mode, backend, cached).await)));
            });
        }
        slots.insert(id.to_owned(), slot);
    }
    if !jobs.is_empty() {
        let events = state.events_tx.clone();
        let mut shutdown = state.shutdown_tx.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                _ = shutdown.changed() => {},
                _ = join_all(jobs) => {
                    // A manual refresh returns results directly. Sending an SSE
                    // resync for it would make the desktop request another refresh.
                    if mode == ReadMode::Background {
                        let _ = events.send(DaemonBroadcastEvent::ProvidersRefreshed);
                    }
                }
            }
        });
    }

    // One shared grace period for cold providers only. A dropped HTTP request
    // never cancels the underlying checks or leaves other callers waiting.
    match mode {
        ReadMode::Cached => {}
        ReadMode::Background => {
            let cold = slots.values_mut().filter(|slot| slot.borrow().is_none());
            let _ =
                tokio::time::timeout(FIRST_LOAD, join_all(cold.map(|slot| slot.changed()))).await;
        }
        ReadMode::Refresh => {
            // Wait for the bounded probe, including when sharing an in-flight refresh.
            join_all(
                slots
                    .values_mut()
                    .map(|slot| async move { while slot.changed().await.is_ok() {} }),
            )
            .await;
        }
    }
    slots
        .into_iter()
        .map(|(id, slot)| {
            let refreshing = !slot.is_closed();
            let value = slot.borrow().clone();
            (id, Reading { value, refreshing })
        })
        .collect()
}
