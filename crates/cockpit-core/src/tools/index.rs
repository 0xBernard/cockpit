//! Native workspace index. Parsed file facts are shared across sessions, but
//! graph traversal and automatic context only see the current authorized walk.
mod cache;
mod context;
mod graph;
mod imports;
mod parse;
mod query;
mod resolve;
#[cfg(test)]
mod tests;

use super::{check_cancel, Cancellation};
use crate::{config::CodeIndexConfig, PermissionProfile, PolicyAction, TurnRequest};
use graph::Graph;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch, Notify};

pub use cache::Stats;
pub(crate) use context::Selection;

const MAX_FILE: u64 = 512 * 1024;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILES: usize = 5000;
const MAX_SYMBOLS: usize = 150_000;

struct SourceFile {
    path: String,
    stamp: cache::Stamp,
    hash: [u8; 32],
    family: parse::Family,
    symbols: Arc<parse::Symbols>,
}

struct Active {
    root: PathBuf,
    protected: Vec<String>,
    touched: Instant,
    due: Instant,
}

struct Service {
    cache: cache::Cache,
    active: Mutex<VecDeque<Active>>,
    notify: Notify,
}

#[derive(Clone)]
pub struct CodeIndex {
    pub config: CodeIndexConfig,
    service: Arc<Service>,
}

impl std::fmt::Debug for CodeIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeIndex")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Default for CodeIndex {
    fn default() -> Self {
        Self::new(None, CodeIndexConfig::default())
    }
}

impl CodeIndex {
    pub fn new(dir: Option<&Path>, config: CodeIndexConfig) -> Self {
        let cache = dir
            .filter(|_| config.enabled && config.persist)
            .map(cache::Cache::open)
            .unwrap_or_default();
        Self {
            config,
            service: Arc::new(Service {
                cache,
                active: Mutex::default(),
                notify: Notify::new(),
            }),
        }
    }
    pub fn persistent(&self) -> bool {
        self.service.cache.persistent()
    }
    pub fn stats(&self, root: &Path) -> Option<Stats> {
        self.service.cache.stats(root)
    }

    pub fn activate(&self, root: PathBuf, profile: &PermissionProfile) {
        if !self.config.enabled || !self.config.background || !root.is_absolute() {
            return;
        }
        let mut active = self.service.active.lock().unwrap();
        let previous = active
            .iter()
            .position(|p| p.root == root)
            .and_then(|i| active.remove(i));
        if profile.workspace_read != PolicyAction::Allow {
            return;
        }
        let now = Instant::now();
        let due = previous
            .filter(|p| p.protected == profile.protected_paths)
            .map_or(now, |p| p.due);
        active.push_front(Active {
            root,
            protected: profile.protected_paths.clone(),
            touched: now,
            due,
        });
        active.truncate(cache::MAX_ROOTS);
        self.service.notify.notify_one();
    }

    // One background worker per daemon. Never recursively watch a whole disk or
    // hold a worktree open. Foreground queries also refresh before returning.
    pub async fn run_background(self, mut shutdown: watch::Receiver<bool>) {
        if !self.config.enabled || !self.config.background {
            return;
        }
        let mut interval = tokio::time::interval(Duration::from_secs(10));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while !*shutdown.borrow() {
            tokio::select! {
                _ = shutdown.changed() => break,
                _ = self.service.notify.notified() => {},
                _ = interval.tick() => {},
            }
            let work = {
                let mut active = self.service.active.lock().unwrap();
                active.retain(|p| p.touched.elapsed() < Duration::from_secs(300));
                let now = Instant::now();
                active
                    .iter_mut()
                    .filter(|p| p.due <= now)
                    .map(|p| {
                        p.due = now + Duration::from_secs(10);
                        (p.root.clone(), p.protected.clone())
                    })
                    .collect::<Vec<_>>()
            };
            for (root, protected) in work {
                let index = self.clone();
                let (cancel, receiver) = oneshot::channel();
                let mut job = tokio::task::spawn_blocking(move || {
                    if let Ok(root) = root.canonicalize() {
                        if root.parent().is_some() {
                            let _ = index.graph(&root, &root, protected, &cancel);
                        }
                    }
                });
                tokio::select! {
                    _ = shutdown.changed() => {
                        drop(receiver);
                        let _ = job.await;
                        return;
                    }
                    _ = &mut job => {},
                }
            }
        }
    }

    fn graph(
        &self,
        root: &Path,
        path: &Path,
        protected: Vec<String>,
        cancel: &Cancellation,
    ) -> Result<Arc<Graph>, String> {
        if !self.config.enabled {
            return Err("CodeIndex is disabled".into());
        }
        if crate::permissions::is_protected_path(path, Some(root), None, &protected) {
            return Err("index path is protected".into());
        }
        self.service.cache.graph(root, path, protected, cancel)
    }

    pub(super) fn query(
        &self,
        args: &serde_json::Value,
        root: &Path,
        path: &Path,
        protected: Vec<String>,
        cancel: &Cancellation,
    ) -> Result<String, String> {
        let request = query::Request::parse(args)?;
        let graph = self.graph(root, path, protected, cancel)?;
        request.render(&graph)
    }
}

pub(super) fn profile(req: &TurnRequest) -> PermissionProfile {
    let base = req.permission_profile.clone().unwrap_or_default();
    if let Some(overrides) = &req.permission_overrides {
        base.with_overrides(overrides)
    } else {
        base
    }
}
