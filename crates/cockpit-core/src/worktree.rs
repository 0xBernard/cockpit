//! Shared git worktree manager for both interactive Work sessions and automated workflow runs.
//!
//! Directory layout under `<worktrees_root>` (default `<data_dir>/worktrees`):
//! ```text
//! <worktrees_root>/<workspace_id>/
//! ├── sessions/<session_id>/
//! └── runs/<run_id>/
//! ```
//!
//! Concurrent `git worktree add` / `remove` / `prune` calls against the same repository
//! are serialized through a per-repo mutex keyed by canonicalized `git --show-toplevel`.

use crate::{
    config::{WorktreeCleanupPolicy, WorktreesConfig},
    store::{now_iso, now_unix_secs, parse_rfc3339_unix_secs, CockpitDb, WorktreeEntryRecord},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
const GIT_OP_TIMEOUT: Duration = Duration::from_secs(30);
const ORPHAN_GRACE_SECS: u64 = 3600;

/// Opt-in worktree request for an interactive Work-mode session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWorktreeRequest {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub detached: bool,
    #[serde(default)]
    pub fetch_before_create: bool,
}

/// Optional `[worktree]` block in a workflow TOML definition.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeSpec {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub fetch_before_create: bool,
    #[serde(default)]
    pub branch_prefix: Option<String>,
    #[serde(default)]
    pub detached: bool,
    #[serde(default)]
    pub cleanup: Option<WorktreeCleanupPolicy>,
    #[serde(default)]
    pub ttl_hours: Option<u64>,
    #[serde(default)]
    pub force_cleanup_dirty: bool,
    #[serde(default)]
    pub delete_branch_on_cleanup: bool,
}

/// Optional per-run or trigger override for workflow worktree settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRunOverride {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub detached: Option<bool>,
    #[serde(default)]
    pub fetch_before_create: Option<bool>,
    #[serde(default)]
    pub cleanup: Option<WorktreeCleanupPolicy>,
    #[serde(default)]
    pub ttl_hours: Option<u64>,
    #[serde(default)]
    pub force_cleanup_dirty: Option<bool>,
    #[serde(default)]
    pub delete_branch_on_cleanup: Option<bool>,
}

/// Concrete worktree execution plan after merging workflow defaults, run overrides, and global config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedWorktreePlan {
    pub enabled: bool,
    pub base_ref: String,
    pub branch: Option<String>,
    pub branch_prefix: String,
    pub detached: bool,
    pub fetch_before_create: bool,
    pub cleanup: WorktreeCleanupPolicy,
    pub ttl_hours: u64,
    pub force_cleanup_dirty: bool,
    pub delete_branch_on_cleanup: bool,
}

impl ResolvedWorktreePlan {
    pub fn resolve(
        workflow_spec: Option<&WorktreeSpec>,
        run_override: Option<&WorktreeRunOverride>,
        global: &WorktreesConfig,
    ) -> Self {
        let wf = workflow_spec.cloned().unwrap_or_default();
        let ov = run_override.cloned().unwrap_or_default();
        let enabled = ov.enabled.unwrap_or(wf.enabled);
        let base_ref = ov
            .base_ref
            .or(wf.base_ref)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HEAD".into());
        let branch = ov
            .branch
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let branch_prefix = wf
            .branch_prefix
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                let p = global.branch_prefix.trim().trim_end_matches('/');
                if p.is_empty() {
                    "cockpit/run".into()
                } else {
                    format!("{p}/run")
                }
            });
        let detached = ov.detached.unwrap_or(wf.detached);
        let fetch_before_create = ov.fetch_before_create.unwrap_or(wf.fetch_before_create);
        let cleanup = ov.cleanup.or(wf.cleanup).unwrap_or(global.default_cleanup);
        let ttl_hours = ov
            .ttl_hours
            .or(wf.ttl_hours)
            .unwrap_or(global.default_ttl_hours);
        let force_cleanup_dirty = ov.force_cleanup_dirty.unwrap_or(wf.force_cleanup_dirty);
        let delete_branch_on_cleanup = ov
            .delete_branch_on_cleanup
            .unwrap_or(wf.delete_branch_on_cleanup);
        Self {
            enabled,
            base_ref,
            branch,
            branch_prefix,
            detached,
            fetch_before_create,
            cleanup,
            ttl_hours,
            force_cleanup_dirty,
            delete_branch_on_cleanup,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProvisionedWorktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub base_ref: String,
    pub resolved_commit: String,
    pub toplevel: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorktreeCleanupOptions {
    pub check_dirty: bool,
    pub delete_branch: bool,
    pub delete_if_unmodified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeCleanupOutcome {
    Cleaned,
    RetainedDirty,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeOrphanRecord {
    pub owner_kind: String,
    pub owner_id: String,
    pub workspace_id: String,
    pub path: String,
    pub age_secs: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreePruneSummary {
    pub cleaned_run_ids: Vec<String>,
    pub retained_dirty_run_ids: Vec<String>,
    pub pruned_orphans: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeError {
    InvalidInput(String),
    NotAGitRepo(String),
    GitFailed(String),
    Io(String),
}

impl fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(m) | Self::NotAGitRepo(m) | Self::GitFailed(m) | Self::Io(m) => {
                write!(f, "{m}")
            }
        }
    }
}

impl std::error::Error for WorktreeError {}

/// Thread-safe, per-repository serialized git worktree manager.
#[derive(Clone, Default)]
pub struct WorktreeManager {
    stack_checkout: bool,
    repo_locks: Arc<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>>,
}

impl WorktreeManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Preserve per-repository serialization while isolating stack checkouts.
    pub(crate) fn for_stack(&self) -> Self {
        Self {
            stack_checkout: true,
            repo_locks: self.repo_locks.clone(),
        }
    }

    fn repo_lock(&self, toplevel: &Path) -> Arc<Mutex<()>> {
        let key = std::fs::canonicalize(toplevel).unwrap_or_else(|_| toplevel.to_path_buf());
        let mut map = self.repo_locks.lock().unwrap();
        map.entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Pin a single clean base before dispatch. Never broaden a subdirectory
    /// workspace to the whole repository, or create checkouts inside it.
    pub(crate) fn swarm_base(repo: &Path, root: &Path) -> Result<String, String> {
        let top = resolve_git_toplevel(repo).map_err(|e| e.to_string())?;
        let top = top.canonicalize().map_err(|e| e.to_string())?;
        if repo.canonicalize().map_err(|e| e.to_string())? != top {
            return Err("Open the Git repository root or use /swarm --read-only.".into());
        }
        if !root.is_absolute() || canonicalize_deepest_ancestor(root).starts_with(&top) {
            return Err("Choose a worktree directory outside the project.".into());
        }
        let base = run_git(
            repo,
            &["rev-parse", "--verify", "HEAD^{commit}"],
            GIT_OP_TIMEOUT,
        )?;
        if is_worktree_dirty(repo)? {
            return Err("Commit or stash project changes first, or use /swarm --read-only.".into());
        }
        Ok(base.trim().to_owned())
    }

    /// Computes `<worktrees_root>/<workspace_id>/sessions/<session_id>`.
    pub fn session_worktree_path(
        worktrees_root: &Path,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<PathBuf, WorktreeError> {
        let ws = sanitize_path_segment(workspace_id, "workspace_id")?;
        let sid = sanitize_path_segment(session_id, "session_id")?;
        Ok(worktrees_root.join(ws).join("sessions").join(sid))
    }

    /// Computes `<worktrees_root>/<workspace_id>/runs/<run_id>`.
    pub fn run_worktree_path(
        worktrees_root: &Path,
        workspace_id: &str,
        run_id: &str,
    ) -> Result<PathBuf, WorktreeError> {
        let parent = Self::run_worktree_dir(worktrees_root, workspace_id)?;
        Ok(parent.join(sanitize_path_segment(run_id, "run_id")?))
    }

    pub(crate) fn run_worktree_dir(
        worktrees_root: &Path,
        workspace_id: &str,
    ) -> Result<PathBuf, WorktreeError> {
        let ws = sanitize_path_segment(workspace_id, "workspace_id")?;
        Ok(worktrees_root.join(ws).join("runs"))
    }

    /// Generates a default branch name for an interactive session worktree.
    pub fn default_session_branch(branch_prefix: &str, session_id: &str) -> String {
        let prefix = sanitize_branch_prefix(branch_prefix);
        let short_id = short_id_slug(session_id);
        format!("{prefix}/session/{short_id}")
    }

    /// Generates a default branch name for a workflow run worktree.
    pub fn default_run_branch(branch_prefix: &str, workflow_id: &str, run_id: &str) -> String {
        let prefix = sanitize_branch_prefix(branch_prefix);
        let wf = slugify(workflow_id);
        let short_id = short_id_slug(run_id);
        format!("{prefix}/{wf}/{short_id}")
    }

    /// Synchronous worktree provisioning (serialized per git repository).
    pub fn create_worktree_sync(
        &self,
        repo_root: &Path,
        worktrees_root: &Path,
        target_path: &Path,
        base_ref: &str,
        branch: Option<&str>,
        detached: bool,
        fetch_before_create: bool,
    ) -> Result<ProvisionedWorktree, WorktreeError> {
        let base_ref = validate_git_ref_arg(base_ref, "base_ref")?;
        if !detached {
            if let Some(b) = branch {
                validate_git_ref_arg(b, "branch")?;
            }
        }
        verify_path_under_root(worktrees_root, target_path)?;

        let toplevel = resolve_git_toplevel(repo_root)?;
        let lock = self.repo_lock(&toplevel);
        let _guard = lock.lock().unwrap();

        if !detached {
            if let Some(b) = branch {
                validate_git_branch_name(&toplevel, b)?;
            }
        }

        if fetch_before_create {
            run_git(&toplevel, &["fetch", "--prune", "origin"], FETCH_TIMEOUT)
                .map_err(|e| WorktreeError::GitFailed(format!("git fetch origin failed: {e}")))?;
        }

        let commit_spec = format!("{base_ref}^{{commit}}");
        let resolved_commit = run_git(
            &toplevel,
            &["rev-parse", "--verify", "--end-of-options", &commit_spec],
            GIT_OP_TIMEOUT,
        )
        .map_err(|e| {
            WorktreeError::InvalidInput(format!(
                "Cannot resolve worktree base_ref '{base_ref}': {e}"
            ))
        })?
        .trim()
        .to_string();

        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                WorktreeError::Io(format!("Failed to create worktree parent dir: {e}"))
            })?;
        }

        let target_str = target_path.to_string_lossy().into_owned();
        let chosen_branch = if detached {
            let git = if self.stack_checkout {
                crate::plan_run::stack_git()
            } else {
                Command::new("git")
            };
            run_git_command(
                git,
                &toplevel,
                &[
                    "worktree",
                    "add",
                    "--detach",
                    "--",
                    &target_str,
                    &resolved_commit,
                ],
                GIT_OP_TIMEOUT,
            )
            .map_err(|e| {
                WorktreeError::GitFailed(format!("git worktree add --detach failed: {e}"))
            })?;
            None
        } else {
            let b = branch.ok_or_else(|| {
                WorktreeError::InvalidInput("Branch name is required when detached=false.".into())
            })?;
            run_git(
                &toplevel,
                &[
                    "worktree",
                    "add",
                    "-b",
                    b,
                    "--",
                    &target_str,
                    &resolved_commit,
                ],
                GIT_OP_TIMEOUT,
            )
            .map_err(|e| {
                WorktreeError::GitFailed(format!("git worktree add -b {b} failed: {e}"))
            })?;
            Some(b.to_string())
        };

        Ok(ProvisionedWorktree {
            path: target_path.to_path_buf(),
            branch: chosen_branch,
            base_ref: base_ref.to_string(),
            resolved_commit,
            toplevel,
        })
    }

    /// Async wrapper for `create_worktree_sync` off the Tokio worker thread.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_worktree(
        &self,
        repo_root: PathBuf,
        worktrees_root: PathBuf,
        target_path: PathBuf,
        base_ref: String,
        branch: Option<String>,
        detached: bool,
        fetch_before_create: bool,
    ) -> Result<ProvisionedWorktree, WorktreeError> {
        let mgr = self.clone();
        tokio::task::spawn_blocking(move || {
            mgr.create_worktree_sync(
                &repo_root,
                &worktrees_root,
                &target_path,
                &base_ref,
                branch.as_deref(),
                detached,
                fetch_before_create,
            )
        })
        .await
        .map_err(|e| WorktreeError::Io(format!("Worktree provisioning task panicked: {e}")))?
    }

    /// Synchronous worktree cleanup with dirty-tree guard and optional branch cleanup.
    pub fn cleanup_worktree_sync(
        &self,
        repo_root: &Path,
        worktree_path: &Path,
        branch: Option<&str>,
        base_ref: Option<&str>,
        opts: WorktreeCleanupOptions,
    ) -> WorktreeCleanupOutcome {
        let toplevel = match resolve_git_toplevel(repo_root) {
            Ok(p) => p,
            Err(e) => {
                // If the primary repo is gone, fall back to removing the directory if it exists.
                if !worktree_path.exists() {
                    return WorktreeCleanupOutcome::Cleaned;
                }
                return WorktreeCleanupOutcome::Failed(e.to_string());
            }
        };

        let lock = self.repo_lock(&toplevel);
        let _guard = lock.lock().unwrap();

        if !worktree_path.exists() {
            let _ = run_git(&toplevel, &["worktree", "prune"], GIT_OP_TIMEOUT);
            self.maybe_delete_branch(&toplevel, branch, base_ref, opts);
            return WorktreeCleanupOutcome::Cleaned;
        }

        if opts.check_dirty {
            match is_worktree_dirty(worktree_path) {
                Ok(true) => return WorktreeCleanupOutcome::RetainedDirty,
                Ok(false) => {}
                Err(e) => return WorktreeCleanupOutcome::Failed(e),
            }
        }

        let target_str = worktree_path.to_string_lossy().into_owned();
        let mut removed = run_git(
            &toplevel,
            &["worktree", "remove", "--force", "--", &target_str],
            GIT_OP_TIMEOUT,
        )
        .is_ok();

        if !removed {
            // Brief retry for Windows file handle release before falling back.
            std::thread::sleep(Duration::from_millis(250));
            removed = run_git(
                &toplevel,
                &["worktree", "remove", "--force", "--", &target_str],
                GIT_OP_TIMEOUT,
            )
            .is_ok();
        }

        if !removed && worktree_path.exists() {
            if let Err(err) = std::fs::remove_dir_all(worktree_path) {
                return WorktreeCleanupOutcome::Failed(format!(
                    "Failed to remove worktree '{}': {err}",
                    worktree_path.display()
                ));
            }
        }
        let _ = run_git(&toplevel, &["worktree", "prune"], GIT_OP_TIMEOUT);

        self.maybe_delete_branch(&toplevel, branch, base_ref, opts);
        WorktreeCleanupOutcome::Cleaned
    }

    fn maybe_delete_branch(
        &self,
        toplevel: &Path,
        branch: Option<&str>,
        base_ref: Option<&str>,
        opts: WorktreeCleanupOptions,
    ) {
        let Some(b) = branch.map(str::trim).filter(|s| !s.is_empty()) else {
            return;
        };
        if validate_git_ref_arg(b, "branch").is_err() {
            return;
        }
        let should_delete = if opts.delete_branch {
            true
        } else if opts.delete_if_unmodified {
            let base = base_ref
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("HEAD");
            if validate_git_ref_arg(base, "base_ref").is_err() {
                false
            } else {
                let range = format!("{base}..{b}");
                run_git(toplevel, &["rev-list", "--count", &range], GIT_OP_TIMEOUT)
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .is_some_and(|count| count == 0)
            }
        } else {
            false
        };

        if should_delete {
            let _ = run_git(toplevel, &["branch", "-D", "--", b], GIT_OP_TIMEOUT);
        }
    }

    /// Async wrapper for `cleanup_worktree_sync`.
    pub async fn cleanup_worktree(
        &self,
        repo_root: PathBuf,
        worktree_path: PathBuf,
        branch: Option<String>,
        base_ref: Option<String>,
        opts: WorktreeCleanupOptions,
    ) -> WorktreeCleanupOutcome {
        let mgr = self.clone();
        match tokio::task::spawn_blocking(move || {
            mgr.cleanup_worktree_sync(
                &repo_root,
                &worktree_path,
                branch.as_deref(),
                base_ref.as_deref(),
                opts,
            )
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(e) => {
                WorktreeCleanupOutcome::Failed(format!("Worktree cleanup task panicked: {e}"))
            }
        }
    }

    /// Lists unreferenced orphan directories under `<worktrees_root>`.
    pub fn scan_orphans_sync(
        &self,
        db: &CockpitDb,
        worktrees_root: &Path,
    ) -> Vec<WorktreeOrphanRecord> {
        let mut orphans = Vec::new();
        let Ok(ws_dirs) = std::fs::read_dir(worktrees_root) else {
            return orphans;
        };
        let now = SystemTime::now();

        for ws_entry in ws_dirs.flatten() {
            let ws_path = ws_entry.path();
            if !ws_path.is_dir() {
                continue;
            }
            let workspace_id = ws_entry.file_name().to_string_lossy().into_owned();
            for (kind, subdir) in [("session", "sessions"), ("run", "runs")] {
                let kind_dir = ws_path.join(subdir);
                let Ok(entries) = std::fs::read_dir(&kind_dir) else {
                    continue;
                };
                for item in entries.flatten() {
                    let item_path = item.path();
                    if !item_path.is_dir() {
                        continue;
                    }
                    let owner_id = item.file_name().to_string_lossy().into_owned();
                    let tracked = if kind == "session" {
                        db.session_has_active_worktree(&owner_id).unwrap_or(true)
                    } else {
                        db.workflow_run_has_non_cleaned_worktree(&owner_id)
                            .unwrap_or(true)
                    };
                    if tracked {
                        continue;
                    }
                    let age_secs = item
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|mtime| now.duration_since(mtime).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    orphans.push(WorktreeOrphanRecord {
                        owner_kind: kind.into(),
                        owner_id,
                        workspace_id: workspace_id.clone(),
                        path: item_path.display().to_string(),
                        age_secs,
                    });
                }
            }
        }

        orphans
    }

    /// Reaps expired terminal workflow-run worktrees and aged orphan directories.
    /// Never touches live interactive `sessions` or active/interrupted/unknown workflow runs.
    pub fn reap_expired_worktrees_sync(
        &self,
        db: &CockpitDb,
        worktrees_root: &Path,
        default_ttl_hours: u64,
        orphan_grace_secs: u64,
    ) -> WorktreePruneSummary {
        let mut summary = WorktreePruneSummary::default();
        let now_secs = now_unix_secs();

        let candidates = match db.list_reapable_worktree_runs() {
            Ok(list) => list,
            Err(err) => {
                summary
                    .errors
                    .push(format!("Failed to list reapable worktree runs: {err}"));
                return summary;
            }
        };

        for entry in candidates {
            let ttl_hours = entry.worktree_ttl_hours.unwrap_or(default_ttl_hours);
            let completed_secs = entry
                .completed_at
                .as_deref()
                .and_then(parse_rfc3339_unix_secs)
                .or_else(|| parse_rfc3339_unix_secs(&entry.created_at))
                .unwrap_or(now_secs);
            let expires_at = completed_secs.saturating_add(ttl_hours.saturating_mul(3600));
            if now_secs < expires_at {
                continue;
            }

            let opts = WorktreeCleanupOptions {
                check_dirty: false,
                delete_branch: false,
                delete_if_unmodified: entry.owner_status == "aborted",
            };
            match self.cleanup_worktree_sync(
                Path::new(&entry.workspace_root),
                Path::new(&entry.worktree_path),
                entry.worktree_branch.as_deref(),
                entry.worktree_base_ref.as_deref(),
                opts,
            ) {
                WorktreeCleanupOutcome::Cleaned => {
                    let cleaned_at = now_iso();
                    let _ = db.update_workflow_run_worktree_status(
                        &entry.owner_id,
                        "cleaned",
                        Some(&cleaned_at),
                    );
                    summary.cleaned_run_ids.push(entry.owner_id);
                }
                WorktreeCleanupOutcome::RetainedDirty => {
                    let _ = db.update_workflow_run_worktree_status(
                        &entry.owner_id,
                        "retained_dirty",
                        None,
                    );
                    summary.retained_dirty_run_ids.push(entry.owner_id);
                }
                WorktreeCleanupOutcome::Failed(err) => {
                    let _ = db.update_workflow_run_worktree_status(
                        &entry.owner_id,
                        "cleanup_failed",
                        None,
                    );
                    summary.errors.push(format!(
                        "Run '{}' worktree cleanup failed: {err}",
                        entry.owner_id
                    ));
                }
            }
        }

        // Sweep aged unreferenced orphan directories and prune their repo worktree registries.
        let orphans = self.scan_orphans_sync(db, worktrees_root);
        let mut repos_to_prune: HashSet<PathBuf> = HashSet::new();
        for orphan in orphans {
            if orphan.age_secs < orphan_grace_secs {
                continue;
            }
            let orphan_path = PathBuf::from(&orphan.path);
            if verify_path_under_root(worktrees_root, &orphan_path).is_err() {
                continue;
            }
            match std::fs::remove_dir_all(&orphan_path) {
                Ok(()) => {
                    summary.pruned_orphans.push(orphan.path.clone());
                    if let Ok(Some(ws)) = db.get_workspace(&orphan.workspace_id) {
                        repos_to_prune.insert(PathBuf::from(ws.root_path));
                    }
                }
                Err(err) => {
                    summary.errors.push(format!(
                        "Failed to remove orphan worktree '{}': {err}",
                        orphan.path
                    ));
                }
            }
        }

        for repo in repos_to_prune {
            if let Ok(toplevel) = resolve_git_toplevel(&repo) {
                let lock = self.repo_lock(&toplevel);
                let _guard = lock.lock().unwrap();
                let _ = run_git(&toplevel, &["worktree", "prune"], GIT_OP_TIMEOUT);
            }
        }

        summary
    }

    pub async fn reap_expired_worktrees(
        &self,
        db: Arc<CockpitDb>,
        worktrees_root: PathBuf,
        default_ttl_hours: u64,
    ) -> WorktreePruneSummary {
        let mgr = self.clone();
        match tokio::task::spawn_blocking(move || {
            mgr.reap_expired_worktrees_sync(
                &db,
                &worktrees_root,
                default_ttl_hours,
                ORPHAN_GRACE_SECS,
            )
        })
        .await
        {
            Ok(summary) => summary,
            Err(e) => WorktreePruneSummary {
                errors: vec![format!("Worktree reaper task panicked: {e}")],
                ..Default::default()
            },
        }
    }

    pub async fn scan_orphans(
        &self,
        db: Arc<CockpitDb>,
        worktrees_root: PathBuf,
    ) -> Vec<WorktreeOrphanRecord> {
        let mgr = self.clone();
        tokio::task::spawn_blocking(move || mgr.scan_orphans_sync(&db, &worktrees_root))
            .await
            .unwrap_or_default()
    }
}

/// Checks whether a git worktree has uncommitted tracked or untracked changes.
pub fn is_worktree_dirty(worktree_path: &Path) -> Result<bool, String> {
    let out = run_git(worktree_path, &["status", "--porcelain"], GIT_OP_TIMEOUT)?;
    Ok(!out.trim().is_empty())
}

/// Resolves the canonical top-level git repository root for `path`.
pub fn resolve_git_toplevel(path: &Path) -> Result<PathBuf, WorktreeError> {
    if !path.is_dir() {
        return Err(WorktreeError::NotAGitRepo(format!(
            "Workspace path '{}' does not exist.",
            path.display()
        )));
    }
    let out = run_git(path, &["rev-parse", "--show-toplevel"], GIT_OP_TIMEOUT).map_err(|e| {
        WorktreeError::NotAGitRepo(format!(
            "Workspace '{}' is not a git repository: {e}",
            path.display()
        ))
    })?;
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return Err(WorktreeError::NotAGitRepo(format!(
            "Workspace '{}' is not a git repository.",
            path.display()
        )));
    }
    Ok(PathBuf::from(trimmed))
}

/// Validates a git ref/branch argument against flag injection and malformed characters.
pub fn validate_git_ref_arg<'a>(raw: &'a str, field: &str) -> Result<&'a str, WorktreeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(WorktreeError::InvalidInput(format!(
            "{field} must not be empty."
        )));
    }
    if trimmed.starts_with('-') {
        return Err(WorktreeError::InvalidInput(format!(
            "{field} '{trimmed}' must not start with '-'."
        )));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\0')
    {
        return Err(WorktreeError::InvalidInput(format!(
            "{field} '{trimmed}' contains invalid whitespace or control characters."
        )));
    }
    Ok(trimmed)
}

fn validate_git_branch_name(toplevel: &Path, branch: &str) -> Result<(), WorktreeError> {
    run_git(
        toplevel,
        &["check-ref-format", "--branch", branch],
        GIT_OP_TIMEOUT,
    )
    .map_err(|e| WorktreeError::InvalidInput(format!("Invalid git branch name '{branch}': {e}")))?;
    Ok(())
}

fn sanitize_path_segment(raw: &str, field: &str) -> Result<String, WorktreeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(WorktreeError::InvalidInput(format!(
            "{field} must not be empty."
        )));
    }
    let path = Path::new(trimmed);
    let mut comps = path.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None)
            if !trimmed.contains('/')
                && !trimmed.contains('\\')
                && trimmed != "."
                && trimmed != ".." =>
        {
            Ok(trimmed.to_string())
        }
        _ => Err(WorktreeError::InvalidInput(format!(
            "{field} '{trimmed}' is not a valid single path segment."
        ))),
    }
}

fn verify_path_under_root(root: &Path, target: &Path) -> Result<(), WorktreeError> {
    if target
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(WorktreeError::InvalidInput(format!(
            "Worktree path '{}' must not contain '..'.",
            target.display()
        )));
    }
    let root_canon = canonicalize_deepest_ancestor(root);
    let target_canon = canonicalize_deepest_ancestor(target);
    if !target_canon.starts_with(&root_canon) {
        return Err(WorktreeError::InvalidInput(format!(
            "Worktree path '{}' escapes configured worktrees root '{}'.",
            target.display(),
            root.display()
        )));
    }
    Ok(())
}

fn canonicalize_deepest_ancestor(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        if let Some(name) = existing.file_name() {
            suffix.push(name.to_os_string());
        } else {
            break;
        }
        if !existing.pop() {
            break;
        }
    }
    let mut resolved = std::fs::canonicalize(&existing).unwrap_or(existing);
    for seg in suffix.into_iter().rev() {
        resolved.push(seg);
    }
    resolved
}

fn sanitize_branch_prefix(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() || trimmed.starts_with('-') {
        "cockpit".into()
    } else {
        trimmed
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/') {
                    c
                } else {
                    '-'
                }
            })
            .collect()
    }
}

fn slugify(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() {
        "workflow".into()
    } else {
        trimmed.chars().take(32).collect()
    }
}

fn short_id_slug(id: &str) -> String {
    let clean: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if clean.len() <= 8 {
        if clean.is_empty() {
            "00000000".into()
        } else {
            clean
        }
    } else {
        clean[clean.len() - 8..].to_string()
    }
}

fn run_git(cwd: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    run_git_command(Command::new("git"), cwd, args, timeout)
}

fn run_git_command(
    mut cmd: Command,
    cwd: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    cmd.current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn git {:?}: {e}", args))?;

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let output = child
                    .wait_with_output()
                    .map_err(|e| format!("Failed reading git output: {e}"))?;
                if output.status.success() {
                    return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
                }
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let detail = if !stderr.is_empty() {
                    stderr
                } else if !stdout.is_empty() {
                    stdout
                } else {
                    format!("exit status {}", output.status)
                };
                return Err(detail);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "git {:?} timed out after {}s",
                        args,
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("Failed waiting for git {:?}: {e}", args));
            }
        }
    }
}

/// Converts a tracked `WorktreeEntryRecord` plus disk check into a JSON-friendly inspect view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeStatusView {
    #[serde(flatten)]
    pub entry: WorktreeEntryRecord,
    pub exists_on_disk: bool,
}

impl WorktreeStatusView {
    pub fn from_entry(entry: WorktreeEntryRecord) -> Self {
        let exists_on_disk = Path::new(&entry.worktree_path).is_dir();
        Self {
            entry,
            exists_on_disk,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{store::new_id, Mode};

    struct TestDir(PathBuf);
    impl TestDir {
        fn new(label: &str) -> Self {
            let p = std::env::temp_dir().join(format!("cockpit-{label}-{}", new_id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn init_git_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        assert!(run_git(dir, &["init"], GIT_OP_TIMEOUT).is_ok());
        assert!(run_git(
            dir,
            &["config", "user.email", "test@cockpit.dev"],
            GIT_OP_TIMEOUT
        )
        .is_ok());
        assert!(run_git(
            dir,
            &["config", "user.name", "Cockpit Test"],
            GIT_OP_TIMEOUT
        )
        .is_ok());
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        assert!(run_git(dir, &["add", "."], GIT_OP_TIMEOUT).is_ok());
        assert!(run_git(dir, &["commit", "-m", "initial"], GIT_OP_TIMEOUT).is_ok());
    }

    #[test]
    fn creates_branched_and_detached_worktrees_and_rejects_bad_inputs() {
        let tmp = TestDir::new("wt-basic");
        let repo = tmp.path().join("repo");
        let wt_root = tmp.path().join("worktrees");
        init_git_repo(&repo);

        let mgr = WorktreeManager::new();
        let target_b = WorktreeManager::run_worktree_path(&wt_root, "ws1", "run-1").unwrap();
        let prov = mgr
            .create_worktree_sync(
                &repo,
                &wt_root,
                &target_b,
                "HEAD",
                Some("cockpit/run/wf/1"),
                false,
                false,
            )
            .unwrap();
        assert!(prov.path.join("README.md").is_file());
        assert_eq!(prov.branch.as_deref(), Some("cockpit/run/wf/1"));

        let target_d = WorktreeManager::session_worktree_path(&wt_root, "ws1", "sess-1").unwrap();
        let prov_d = mgr
            .create_worktree_sync(&repo, &wt_root, &target_d, "HEAD", None, true, false)
            .unwrap();
        assert!(prov_d.path.join("README.md").is_file());
        assert_eq!(prov_d.branch, None);

        // Reject option injection and invalid base_ref.
        let target_bad = WorktreeManager::run_worktree_path(&wt_root, "ws1", "run-bad").unwrap();
        assert!(mgr
            .create_worktree_sync(
                &repo,
                &wt_root,
                &target_bad,
                "--orphan",
                Some("b"),
                false,
                false
            )
            .is_err());
        assert!(mgr
            .create_worktree_sync(
                &repo,
                &wt_root,
                &target_bad,
                "refs/heads/does-not-exist",
                Some("b2"),
                false,
                false
            )
            .is_err());

        // Reject non-git directory.
        let non_git = tmp.path().join("plain");
        std::fs::create_dir_all(&non_git).unwrap();
        assert!(matches!(
            mgr.create_worktree_sync(
                &non_git,
                &wt_root,
                &target_bad,
                "HEAD",
                Some("b3"),
                false,
                false
            ),
            Err(WorktreeError::NotAGitRepo(_))
        ));
    }

    #[tokio::test]
    async fn concurrent_worktree_provisioning_has_no_git_lock_races() {
        let tmp = TestDir::new("wt-concurrent");
        let repo = tmp.path().join("repo");
        let wt_root = tmp.path().join("worktrees");
        init_git_repo(&repo);

        let mgr = WorktreeManager::new();
        let mut futs = Vec::new();
        for i in 0..4 {
            let m = mgr.clone();
            let r = repo.clone();
            let wr = wt_root.clone();
            let target =
                WorktreeManager::run_worktree_path(&wt_root, "ws1", &format!("run-{i}")).unwrap();
            let branch = format!("cockpit/run/concurrent/{i}");
            futs.push(async move {
                m.create_worktree(r, wr, target, "HEAD".into(), Some(branch), false, false)
                    .await
            });
        }
        let results = futures_util::future::join_all(futs).await;
        for res in results {
            let prov = res.expect("concurrent worktree add should succeed");
            assert!(prov.path.join("README.md").is_file());
        }
    }

    #[test]
    fn cleanup_respects_dirty_guard_and_aborted_unmodified_branch_deletion() {
        let tmp = TestDir::new("wt-dirty");
        let repo = tmp.path().join("repo");
        let wt_root = tmp.path().join("worktrees");
        init_git_repo(&repo);

        let mgr = WorktreeManager::new();
        let target = WorktreeManager::run_worktree_path(&wt_root, "ws1", "run-dirty").unwrap();
        let prov = mgr
            .create_worktree_sync(
                &repo,
                &wt_root,
                &target,
                "HEAD",
                Some("cockpit/run/wf/dirty"),
                false,
                false,
            )
            .unwrap();
        std::fs::write(prov.path.join("untracked.txt"), "wip\n").unwrap();

        // check_dirty=true retains dirty worktree.
        let retained = mgr.cleanup_worktree_sync(
            &repo,
            &prov.path,
            prov.branch.as_deref(),
            Some("HEAD"),
            WorktreeCleanupOptions {
                check_dirty: true,
                delete_branch: false,
                delete_if_unmodified: false,
            },
        );
        assert_eq!(retained, WorktreeCleanupOutcome::RetainedDirty);
        assert!(prov.path.join("untracked.txt").is_file());

        // Forced cleanup removes directory and deletes unmodified branch when delete_if_unmodified=true.
        let cleaned = mgr.cleanup_worktree_sync(
            &repo,
            &prov.path,
            prov.branch.as_deref(),
            Some("HEAD"),
            WorktreeCleanupOptions {
                check_dirty: false,
                delete_branch: false,
                delete_if_unmodified: true,
            },
        );
        assert_eq!(cleaned, WorktreeCleanupOutcome::Cleaned);
        assert!(!prov.path.exists());
        assert!(run_git(
            &repo,
            &["rev-parse", "--verify", "cockpit/run/wf/dirty"],
            GIT_OP_TIMEOUT
        )
        .is_err());
    }

    #[test]
    fn ttl_reaper_cleans_expired_runs_and_orphans_but_never_touches_live_sessions() {
        let tmp = TestDir::new("wt-reap");
        let repo = tmp.path().join("repo");
        let wt_root = tmp.path().join("worktrees");
        init_git_repo(&repo);

        let db = CockpitDb::open_in_memory().unwrap();
        let ws = db
            .upsert_workspace("demo", &repo.display().to_string(), None, None)
            .unwrap();
        let sess = db
            .create_session(Some(&ws.id), Mode::Work, "Live", None, None)
            .unwrap();

        let mgr = WorktreeManager::new();
        // 1. Live session worktree (must NEVER be reaped).
        let sess_wt = WorktreeManager::session_worktree_path(&wt_root, &ws.id, &sess.id).unwrap();
        mgr.create_worktree_sync(
            &repo,
            &wt_root,
            &sess_wt,
            "HEAD",
            Some("cockpit/session/live"),
            false,
            false,
        )
        .unwrap();
        db.set_session_worktree(
            &sess.id,
            &sess_wt.display().to_string(),
            Some("cockpit/session/live"),
            "HEAD",
            "active",
        )
        .unwrap();

        // 2. Expired completed workflow run worktree (ttl_hours = 0 -> immediately eligible).
        let run = db
            .create_workflow_run(&sess.id, &ws.id, "wf", "WF", "{}", "sha", "goal")
            .unwrap();
        let run_wt = WorktreeManager::run_worktree_path(&wt_root, &ws.id, &run.id).unwrap();
        mgr.create_worktree_sync(
            &repo,
            &wt_root,
            &run_wt,
            "HEAD",
            Some("cockpit/run/wf/expired"),
            false,
            false,
        )
        .unwrap();
        db.set_workflow_run_worktree(
            &run.id,
            &run_wt.display().to_string(),
            Some("cockpit/run/wf/expired"),
            "HEAD",
            "ttl",
            0,
            "active",
        )
        .unwrap();
        db.set_workflow_run_state(&run.id, "completed", 1, None, Some("2020-01-01T00:00:00Z"))
            .unwrap();

        // 3. Unreferenced orphan directory.
        let orphan = WorktreeManager::run_worktree_path(&wt_root, &ws.id, "ghost-run").unwrap();
        std::fs::create_dir_all(&orphan).unwrap();

        let summary = mgr.reap_expired_worktrees_sync(&db, &wt_root, 24, 0);
        assert_eq!(summary.cleaned_run_ids, vec![run.id.clone()]);
        assert_eq!(summary.pruned_orphans.len(), 1);
        assert!(summary.errors.is_empty());
        assert!(!run_wt.exists());
        assert!(!orphan.exists());
        // Live session worktree must remain untouched!
        assert!(sess_wt.join("README.md").is_file());
    }
}
