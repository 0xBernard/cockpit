# Task: Optional Git Worktrees (Sessions & Workflows) & Workspace Environment Maps (Slice 4)

- **Date:** 2026-12-05
- **Author:** Mitchell / Antigravity
- **Status:** Implemented (Slice 4 of [003-daemon-and-workflows-roadmap.md](../design/003-daemon-and-workflows-roadmap.md); depends on Slice 3 [`deterministic-workflows-and-triggers.md`](deterministic-workflows-and-triggers.md))
- **Repo:** root of `cockpit`

---

## Goal

Enable **opt-in `git worktree` isolation** — both for regular interactive Work sessions (Claude Code style: check a `[ ] Worktree` toggle when you want isolation, leave unchecked to work directly in the repo) and for automated workflow runs — while keeping small SSDs (e.g., 256 GB Mac mini / work laptops) clean:

1. **Optional interactive session worktrees:** Starting a Work-mode session can opt into an isolated `git worktree` (`POST /api/sessions` with `worktree: { enabled: true }`, or attaching one before the first turn). Every turn in that session runs inside the worktree across every provider (`claude`, `codex`, `gemini`/`agy_acp`, `opencode`, `ollama`).
2. **Optional per-run workflow worktrees:** Workflows (via `[worktree]` in TOML) or individual `POST /api/runs` / `[trigger]` dispatches can opt into an isolated `git worktree` created from a chosen base ref, with deterministic cleanup (`on_finish`, `ttl`, or `keep`) and background orphan/TTL reaping in `cockpitd`. Runs started inside a session that already owns a worktree reuse it by default.
3. **Per-workspace `env` maps:** Machine-local defaults and per-workspace environment overrides (e.g., shared `CARGO_TARGET_DIR`, `SCCACHE_DIR`, `RUSTC_WRAPPER`, `TMPDIR`) are propagated consistently to `TurnExecutor` turns, CLI adapters, `check` / `script` steps, and `[trigger]` commands.
4. **Zero UI conflict now, one-checkbox hook later:** Pure `cockpit-core` + `cockpitd` implementation so nothing collides with `ui/mission-control-rework`; once the UI rework lands, adding a `[ ] Worktree` checkbox next to the workspace picker is a single field on `POST /api/sessions`.

Everything remains **100% generic, opt-in, and workbench-focused** — zero external-app concepts, PR-stacking engines, or personal workflow presets in the repository.

---

## Design Invariants

1. **Opt-in everywhere (never required):** Existing chats, interactive Work sessions (checkbox unchecked), and workflows without `[worktree]` run identically in `workspace.root_path`.
2. **No silent fallback:** If a session or run explicitly requests worktree isolation (`worktree.enabled = true`) and the workspace is not a git repo, the `base_ref` cannot be resolved, or a previously provisioned worktree directory is missing on a later turn or `resume`, fail fast with an error (`422` / `WorkflowError::InvalidState` / `TurnStartError`) — never silently mutate the user's primary checkout.
3. **Never silently destroy active or dirty work:**
   - Interactive session worktrees are **never** auto-reaped while the session exists (equivalent to `cleanup = "keep"`).
   - Workflow worktrees belonging to `running`, `awaiting_decision`, `interrupted`, or `unknown` runs are **never** pruned by automatic cleanup or the background reaper.
   - Under `cleanup = "on_finish"`, a `completed` run with uncommitted edits (`git status --porcelain` non-empty) is retained as `worktree_status = "retained_dirty"` unless `force_cleanup_dirty = true` — preventing silent data loss while still letting TTL or manual cleanup reclaim it later.
   - Deleting a session with a dirty worktree returns `409 Conflict` unless `force = true` or `cleanup_worktree = false`.
   - Removing a worktree checkout leaves committed local branches intact by default (`delete_branch_on_cleanup = false`).
4. **Reserved `COCKPIT_*` env vars win:** User-configured workspace `env` maps cannot override `COCKPIT_*` runtime plumbing variables (`COCKPIT_RUN_ID`, `COCKPIT_RUN_DIR`, `COCKPIT_OUT`, `COCKPIT_WORKSPACE_ROOT`, `COCKPIT_WORKTREE_*`, etc.).

---

## Deliverables

### 1. Migration `005_worktrees_and_workspace_env.sql` (`migrations/005_worktrees_and_workspace_env.sql`, `migrations.rs`, `store.rs`)

No table rebuild is required (all new columns are nullable or defaulted):

```sql
ALTER TABLE workspaces ADD COLUMN env_json TEXT NOT NULL DEFAULT '{}';

ALTER TABLE sessions ADD COLUMN worktree_path TEXT;
ALTER TABLE sessions ADD COLUMN worktree_branch TEXT;
ALTER TABLE sessions ADD COLUMN worktree_base_ref TEXT;
ALTER TABLE sessions ADD COLUMN worktree_status TEXT;
ALTER TABLE sessions ADD COLUMN worktree_cleaned_at TEXT;

ALTER TABLE workflow_runs ADD COLUMN worktree_path TEXT;
ALTER TABLE workflow_runs ADD COLUMN worktree_branch TEXT;
ALTER TABLE workflow_runs ADD COLUMN worktree_base_ref TEXT;
ALTER TABLE workflow_runs ADD COLUMN worktree_cleanup TEXT;
ALTER TABLE workflow_runs ADD COLUMN worktree_ttl_hours INTEGER;
ALTER TABLE workflow_runs ADD COLUMN worktree_status TEXT;
ALTER TABLE workflow_runs ADD COLUMN worktree_cleaned_at TEXT;

CREATE INDEX IF NOT EXISTS workflow_runs_worktree_reap
    ON workflow_runs(worktree_status, completed_at)
    WHERE worktree_path IS NOT NULL
      AND worktree_status IN ('active', 'retained_dirty', 'cleanup_failed');
```

- Bump `MIGRATIONS` in `crates/cockpit-core/src/migrations.rs` to version `5`.
- Extend `WorkspaceRecord` in `store.rs`:
  - `#[serde(default)] pub env: BTreeMap<String, String>` (deserialized from `env_json`, defaulting to empty map).
  - Add `CockpitDb::update_workspace_env(&self, workspace_id: &str, env: &BTreeMap<String, String>) -> SqlResult<Option<WorkspaceRecord>>` and optional `env` support in `upsert_workspace`.
- Extend `SessionRecord` and `SessionMeta` in `store.rs`:
  - `worktree_path: Option<String>`
  - `worktree_branch: Option<String>`
  - `worktree_base_ref: Option<String>`
  - `worktree_status: Option<String>` (`"active" | "cleaned" | "retained_dirty" | "cleanup_failed"`)
  - `worktree_cleaned_at: Option<String>`
  - All serialized with `#[serde(default, skip_serializing_if = "Option::is_none")]`.
  - Add `CockpitDb::set_session_worktree(...)` and `CockpitDb::update_session_worktree_status(...)`.
- Extend `WorkflowRunRecord` in `store.rs`:
  - `worktree_path: Option<String>`
  - `worktree_branch: Option<String>`
  - `worktree_base_ref: Option<String>`
  - `worktree_cleanup: Option<String>` (`"on_finish" | "ttl" | "keep"`)
  - `worktree_ttl_hours: Option<u64>`
  - `worktree_status: Option<String>` (`"active" | "cleaned" | "retained_dirty" | "cleanup_failed"`)
  - `worktree_cleaned_at: Option<String>`
  - All serialized with `#[serde(default, skip_serializing_if = "Option::is_none")]`.
- Add `CockpitDb` helpers:
  - `update_workflow_run_worktree_status(&self, run_id: &str, status: &str, cleaned_at: Option<&str>) -> SqlResult<()>`
  - `list_session_worktrees(&self) -> SqlResult<Vec<WorktreeEntryRecord>>`
  - `list_run_worktrees(&self) -> SqlResult<Vec<WorktreeEntryRecord>>`
  - `list_reapable_worktree_runs(&self, now_iso: &str) -> SqlResult<Vec<WorktreeRunRecord>>` (terminal runs in `completed | aborted` with `worktree_status IN ('active', 'retained_dirty', 'cleanup_failed')` and non-`keep` policy)

---

### 2. Config & Workspace Environment Resolution (`crates/cockpit-core/src/config.rs`, `config.example.toml`)

#### 2.1 New `Config` Sections
Add three optional, backwards-compatible top-level fields to `Config` (all `#[serde(default)]`):

```toml
# Global worktree storage and reaper settings
[worktrees]
# Default: <data_dir>/worktrees (override to point at an external SSD)
root_dir = "/Volumes/ssd/cockpit-worktrees"
default_cleanup = "on_finish"   # workflow run default: "on_finish" | "ttl" | "keep"
default_ttl_hours = 24
reaper_interval_mins = 15

# Machine-wide environment variables applied to every workspace
[workspace_defaults.env]
CARGO_TARGET_DIR = "/Volumes/ssd/cargo-target"
SCCACHE_DIR = "/Volumes/ssd/sccache"
RUSTC_WRAPPER = "sccache"

# Per-workspace environment overrides (keyed by workspace id, name, or root_path)
[workspaces.cockpit.env]
RUST_LOG = "info"
# Optional explicit root_path match when the table key is a friendly label:
# [workspaces.my-repo]
# root_path = "/Users/me/source/my-repo"
# [workspaces.my-repo.env]
# CARGO_TARGET_DIR = "${COCKPIT_DATA_DIR}/shared-target/my-repo"
```

#### 2.2 Precedence, Validation & Safe Value Expansion
Add `resolve_workspace_env(...) -> BTreeMap<String, String>` and `validate_env_map(...) -> Result<(), String>`:

- **Merge precedence (lowest → highest):**
  1. `config.workspace_defaults.env`
  2. Matching `config.workspaces` entry (matches `key == workspace.id`, `key == workspace.name`, or normalized `entry.root_path` / `key` == normalized `workspace.root_path`; exact `id` or `root_path` match wins over `name` match)
  3. `workspace.env` persisted in SQLite (`workspaces.env_json`)
  4. Runtime `COCKPIT_*` variables injected by Cockpit (always applied last)
- **Strict key/value validation** (enforced on API writes with `422` and warned/skipped on malformed `config.toml` entries):
  - Reject empty keys, keys containing `=` or `\0` or whitespace, and values containing `\0`.
  - Reject user keys with prefix `COCKPIT_` (reserved for Cockpit runtime plumbing).
- **Safe literal token expansion** (no shell evaluation, no arbitrary env interpolation):
  - Leading `~/` (or `~\` on Windows) expands to `home_dir`.
  - `${COCKPIT_DATA_DIR}`, `${WORKSPACE_ROOT}` (effective working dir), and `${BASE_REPO_ROOT}` (primary checkout root) expand to their resolved paths.
- Update `Config::load_or_default` to carry over `worktrees`, `workspace_defaults`, and `workspaces`, and document all three sections in `config.example.toml`.

---

### 3. Propagating Effective `workspace_root` & `env` Across Core Execution (`backend.rs`, `turn.rs`, `adapters/`)

1. **`TurnRequest` (`crates/cockpit-core/src/backend.rs`):**
   - Add `#[serde(default)] pub env: BTreeMap<String, String>`.
2. **`TurnInput` & `TurnExecutor` (`crates/cockpit-core/src/turn.rs`):**
   - Add to `TurnInput`:
     - `pub workspace_root_override: Option<PathBuf>` (defaults to `None`)
     - `pub env: BTreeMap<String, String>` (defaults to empty)
   - In `TurnExecutor::start_turn`:
     - Resolve effective `workspace_root` with clear precedence:
       1. `input.workspace_root_override` (e.g., a workflow run's own worktree)
       2. `session.worktree_path` (when the session owns a worktree; if `session.worktree_status == Some("active")` and the path no longer exists on disk, return `TurnStartError::Storage` / invalid state instead of silently falling back to `workspace.root_path`)
       3. `workspace.root_path` (standard non-worktree session)
     - Forward `env: input.env.clone()` onto `TurnRequest`.
     - Because `tools.rs` confines `Read`/`Write`/`Edit`/`Grep`/`Glob` against `TurnRequest.workspace_root`, the `openai_compat` in-process tool loop automatically operates inside the session or run worktree with zero tool-layer changes.
3. **CLI Adapters (`crates/cockpit-core/src/adapters/`):**
   - Update `spawn_streaming_cli` in `adapters/mod.rs` to accept `envs: BTreeMap<String, String>` and apply `cmd.envs(&envs)`.
   - Forward `req.env` in `codex.rs`, `claude.rs`, `opencode.rs`, and `agy.rs`.
   - **`agy_acp.rs` long-lived daemon pooling:** Because `AgyAcpAdapter` reuses a persistent `agy acp --stdio` child process, key its cached `AcpClient` by the canonical SHA-256 fingerprint of `req.env` (using the default client when `req.env.is_empty()`, capped at a small max size e.g. 4 clients so memory stays bounded). This guarantees `agy_acp` Work turns also inherit `CARGO_TARGET_DIR` / `SCCACHE_DIR` without respawning on every turn.
4. **Interactive Work Turns (`crates/cockpitd/src/routes.rs`):**
   - When `POST /api/sessions/{id}/turns` runs in a session attached to a workspace, resolve `workspace_env` via `resolve_workspace_env(...)` (using the session's effective working dir — `session.worktree_path` or `workspace.root_path`) and populate `TurnInput.env`, plus `COCKPIT_WORKSPACE_ROOT` / `COCKPIT_BASE_REPO_ROOT` / `COCKPIT_WORKTREE_*` when active. Manual interactive Work sessions then inherit shared `CARGO_TARGET_DIR` / `SCCACHE_DIR` identically to workflows.

---

### 4. Shared `git worktree` Manager (`crates/cockpit-core/src/workflow/worktree.rs` or `crates/cockpit-core/src/worktree.rs`)

Because worktrees are used by **both** interactive Work sessions and `PipelineRunner`, place the core manager in `crates/cockpit-core/src/worktree.rs` (re-exported from `cockpit_core`) so `cockpitd` session routes and `workflow/runner.rs` share the exact same implementation.

#### 4.1 Directory Layout (Unambiguous Session vs. Run Ownership)
Separate interactive sessions and workflow runs under `<worktrees_root>` (default `<data_dir>/worktrees`):

```text
<worktrees_root>/
└── <workspace_id>/
    ├── sessions/
    │   └── <session_id>/     # interactive Work sessions (never auto-reaped while session exists)
    └── runs/
        └── <run_id>/         # per-run workflow worktrees (reaped per cleanup policy / TTL)
```

#### 4.2 Workflow Schema, Session Request & Run Overrides

**Interactive session opt-in** (`SessionWorktreeRequest` on `POST /api/sessions` and `POST /api/sessions/{id}/worktree`):
```json
{
  "enabled": true,
  "base_ref": "HEAD",
  "branch": null,
  "detached": false,
  "fetch_before_create": false
}
```
- Omitting `worktree` or passing `enabled: false` creates a normal session in `workspace.root_path`.
- Default branch name for interactive sessions: `cockpit/session/<session_id_short_8>` (configurable prefix via `config.worktrees.branch_prefix`).
- `POST /api/sessions/{id}/worktree` allows attaching a worktree to an existing idle Work session with zero messages yet (supporting lazy-session composer UIs); returns `409` if the session already has messages, an active turn, or an existing worktree.
- `PATCH /api/sessions/{id}` rejects changing `workspace_id` or switching `mode` to `Chat` while a session has an active worktree (`409`).

**Workflow TOML `[worktree]` block** (`WorkflowDefinition` in `workflow/schema.rs`):
```toml
[worktree]
enabled = true
base_ref = "origin/main"           # default: "HEAD"
fetch_before_create = false        # if true, runs `git fetch --prune origin` (60s timeout) before resolving base_ref
branch_prefix = "cockpit/run"      # creates `<prefix>/<workflow_id>/<short_run_id>` unless `detached = true`
detached = false                   # if true, `git worktree add --detach`
cleanup = "on_finish"              # "on_finish" | "ttl" | "keep" (defaults to config.worktrees.default_cleanup)
ttl_hours = 24                     # defaults to config.worktrees.default_ttl_hours
force_cleanup_dirty = false        # if false, dirty worktrees on `completed` become `retained_dirty`
delete_branch_on_cleanup = false   # if true, deletes the run's created local branch on cleanup
```

**Per-run override** (`WorktreeRunOverride` on `StartWorkflowRequest`, `POST /api/runs`, and `TriggerEventItem`):
- `enabled: Option<bool>` (explicitly `false` disables even if the workflow TOML sets `enabled = true`; explicitly `true` enables even if the workflow TOML omits `[worktree]`)
- `base_ref: Option<String>`
- `branch: Option<String>` (validated with `git check-ref-format --branch`)
- `detached: Option<bool>`
- `fetch_before_create: Option<bool>`
- `cleanup: Option<WorktreeCleanupPolicy>`
- `ttl_hours: Option<u64>`
- `force_cleanup_dirty: Option<bool>`
- `delete_branch_on_cleanup: Option<bool>`

#### 4.3 Provisioning, Concurrency & Cleanup (`WorktreeManager`)

`WorktreeManager` holds a per-repository async lock map (`Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>`) keyed by canonicalized `git rev-parse --show-toplevel`, preventing `.git/worktrees` lock contention when multiple sessions or runs start/finish simultaneously:

- **Input sanitization:**
  - Reject `base_ref` or `branch` values that are empty, start with `-` (preventing git flag injection), contain control characters or whitespace, or fail `git check-ref-format --branch` (for branch names).
  - Assert target path containment strictly inside `<worktrees_root>` via canonical ancestor checks.
- **`create_worktree(repo_root, target_path, branch_spec, base_ref, fetch_before_create)`:**
  1. Verify `git -C <repo_root> rev-parse --show-toplevel` succeeds; fail fast if not a git repo.
  2. If `fetch_before_create`: run `git -C <toplevel> fetch --prune origin` with a 60s timeout (non-zero exit fails fast with stderr).
  3. Verify `base_ref` resolves to a commit: `git -C <toplevel> rev-parse --verify --end-of-options <base_ref>^{commit}`.
  4. Ensure parent directory exists, acquire per-repo mutex, and run:
     - Detached: `git -C <toplevel> worktree add --detach -- <target_path> <resolved_commit>`
     - Branched: `git -C <toplevel> worktree add -b <branch> -- <target_path> <resolved_commit>`
  5. Return `ProvisionedWorktree { path, branch, base_ref, resolved_commit, toplevel }`.
- **`cleanup_worktree(repo_root, worktree_path, branch, base_ref, opts)`:**
  1. Acquire per-repo mutex.
  2. If `worktree_path` no longer exists on disk, run `git -C <toplevel> worktree prune` and return `Cleaned`.
  3. If `opts.check_dirty`: run `git -C <worktree_path> status --porcelain`; if stdout is non-empty, leave directory intact and return `RetainedDirty`.
  4. Run `git -C <toplevel> worktree remove --force -- <worktree_path>`. If `worktree remove` fails on Windows due to transient file locks or stale registration, retry once after 250ms, then fall back to `std::fs::remove_dir_all` + `git -C <toplevel> worktree prune` (if still failing, return `CleanupFailed(err)` without panicking).
  5. Branch cleanup:
     - If `opts.delete_branch` is true, OR (`opts.delete_if_unmodified` and `git rev-list --count <base_ref>..<branch>` == `0`), delete the local branch via `git -C <toplevel> branch -D -- <branch>` (ignoring failure if checked out elsewhere).
- **`reap_expired_worktrees(db, worktrees_root, default_ttl_hours)`:**
  1. Query `db.list_reapable_worktree_runs(&now_iso)` (workflow runs only — **never** auto-reaps live `sessions`!).
  2. For each terminal run whose `completed_at + ttl_hours <= now`:
     - Under `cleanup = "ttl"`, run `cleanup_worktree(..., check_dirty: false, delete_branch: spec.delete_branch_on_cleanup)`.
     - Under `cleanup = "on_finish"` with `worktree_status = "retained_dirty"` (or `"cleanup_failed"`), retry cleanup once TTL expires (if `ttl_hours > 0`).
     - Update `worktree_status` and `worktree_cleaned_at` in SQLite.
  3. Scan `<worktrees_root>/<workspace_id>/runs/<dir_name>` and `<worktrees_root>/<workspace_id>/sessions/<dir_name>` for orphan directories whose ID no longer exists in `workflow_runs` / `sessions` (or is already marked `cleaned`) and whose mtime is older than 1 hour; remove orphan dirs and run `git worktree prune` on the corresponding repo root.

---

### 5. `PipelineRunner` Integration (`workflow/runner.rs`, `workflow/prompt.rs`, `workflow/triggers.rs`)

1. **Session worktree inheritance vs. per-run worktree (`start_with_definition`):**
   - If the target `session` already has an active `session.worktree_path`:
     - When `req.worktree` does **not** explicitly ask for a separate worktree (`req.worktree.as_ref().and_then(|w| w.enabled) != Some(true)`), **reuse `session.worktree_path`** as the effective working directory and leave `workflow_runs.worktree_path = NULL` (so the run does not clean up the user's interactive session worktree when the workflow finishes!).
   - Otherwise, merge workflow `[worktree]` spec with `req.worktree` override and `config.worktrees` defaults:
     - When enabled, provision `<worktrees_root>/<workspace_id>/runs/<run_id>` **before** spawning the driver task (rolling back the created worktree if the subsequent SQLite insert fails).
     - Persist `worktree_path`, `worktree_branch`, `worktree_base_ref`, `worktree_cleanup`, `worktree_ttl_hours`, and `worktree_status = "active"` on `workflow_runs`.
   - Snapshot `effective_workspace_root` (`run.worktree_path` → `session.worktree_path` → `workspace.root_path`) and pass it to:
     - Every `skill` step (`TurnInput.workspace_root_override = Some(effective_workspace_root)`)
     - `build_skill_turn_input` (so `include_diff = true` runs `git diff` inside the **worktree**, not the primary checkout)
     - Every `check` step (including `detect_workspace_check_command` and `run_shell_check`)
     - Every `script` step (`run_shell_check`)
2. **Environment injection on every step & trigger:**
   - Build `step_env` from `resolve_workspace_env(&config, &workspace, &home_dir, &data_dir, &effective_workspace_root)` merged with Cockpit runtime vars (Cockpit vars last):
     - `COCKPIT_WORKSPACE_ROOT` = `effective_workspace_root`
     - `COCKPIT_BASE_REPO_ROOT` = `workspace.root_path`
     - When worktree is active (from run or inherited session): `COCKPIT_WORKTREE_PATH`, `COCKPIT_WORKTREE_BASE_REF`, and (if branched) `COCKPIT_WORKTREE_BRANCH`
   - Pass `step_env` into `TurnInput.env` (for `skill` steps) and `run_shell_check` (for `check` and `script` steps).
   - Also pass resolved workspace `env` (plus `COCKPIT_WORKSPACE_ROOT` / `COCKPIT_BASE_REPO_ROOT`) into `evaluate_trigger_tick` in `workflow/triggers.rs`.
3. **Gate resume & crash recovery (`decide_gate`, `resume_interrupted_run`):**
   - Resolve `effective_workspace_root` from `run.worktree_path` (or inherited `session.worktree_path`).
   - Verify `Path::new(&wt_path).is_dir()`; if missing, return `WorkflowError::InvalidState("Worktree directory '...' no longer exists; abort the run or recreate it.")` instead of falling back to `workspace.root_path`.
4. **Terminal cleanup (`completed` / `aborted`):**
   - When a run owning its own worktree (`run.worktree_path.is_some()`) transitions to `completed` or `aborted` with `run.worktree_cleanup == Some("on_finish")`, execute `cleanup_worktree` and persist the resulting `worktree_status` (`cleaned` | `retained_dirty` | `cleanup_failed`) and `worktree_cleaned_at` before emitting the final `WorkflowEvent::RunUpdated`.

---

### 6. `cockpitd` HTTP API & Background Reaper (`crates/cockpitd/src/lib.rs`, `routes.rs`)

1. **Workspace environment endpoints:**
   - Extend `POST /api/workspaces` (`UpsertWorkspaceBody`) with optional `env: Option<BTreeMap<String, String>>`.
   - Add `PATCH /api/workspaces/{id}` accepting `{ "env"?: { ... }, "name"?: "...", "default_provider"?: "...", "default_model"?: "..." }`:
     - Validates `env` keys/values (returns `422 Unprocessable Entity` on `COCKPIT_*` keys or invalid syntax).
     - Returns updated `WorkspaceRecord` (including `env`).
2. **Session worktree endpoints:**
   - Extend `POST /api/sessions` (`CreateSessionBody`) with optional `worktree: Option<SessionWorktreeRequest>`:
     - Rejects with `422` if `worktree.enabled == true` on a `Chat` session, without a `workspace_id`, in a non-git workspace, or with an invalid `base_ref`.
     - Provisions `<worktrees_root>/<workspace_id>/sessions/<session_id>` via `spawn_blocking` / async `WorktreeManager`, returning `SessionRecord` with `worktree_*` metadata.
   - Add `POST /api/sessions/{id}/worktree` to opt an idle, empty Work session into a worktree before its first turn (`409` if already has messages, an active turn, or an existing worktree).
   - Add `POST /api/sessions/{id}/worktree/cleanup` (`{ "force": false, "delete_branch": false }`):
     - Returns `409 Conflict` if a turn or workflow run is currently active on the session, or if the worktree has uncommitted changes and `force = false`.
     - Returns `200 OK` with updated `SessionRecord`.
   - Update `DELETE /api/sessions/{id}` (optional query params `?cleanup_worktree=true&force=false&delete_branch=false`):
     - If the session owns an active worktree and `cleanup_worktree` is true (default), checks dirtiness first: returns `409 Conflict` (`worktree_dirty`) if uncommitted edits exist and `force = false`; otherwise removes the worktree checkout before deleting the session.
3. **Run creation & worktree management endpoints (Bearer-authenticated):**
   - Extend `POST /api/runs` (`StartRunBody`) with optional `worktree: Option<WorktreeRunOverride>`, executing git provisioning off the Axum worker thread (`spawn_blocking` / async `WorktreeManager`) and returning `422`/`400` synchronously on invalid git state.
   - `GET /api/runs` and `GET /api/runs/{id}` expose `worktree_*` fields.
   - `GET /api/worktrees` → returns `{ "sessions": [...], "runs": [...], "orphans": [...] }` listing all tracked session and workflow run worktrees plus any unreferenced orphan directories under `<worktrees_root>`.
   - `POST /api/runs/{id}/worktree/cleanup` → body `{ "force": false, "delete_branch": false }`:
     - Returns `409 Conflict` if the run is still active (`running | awaiting_decision | interrupted | unknown`), or if dirty and `force = false`.
     - Returns `404` if run not found or run has no worktree.
     - Returns `200 OK` with updated `WorkflowRunDetail`.
   - `POST /api/worktrees/prune` → runs `reap_expired_worktrees` immediately and returns `{ "cleaned_run_ids": [...], "retained_dirty_run_ids": [...], "pruned_orphans": [...], "errors": [...] }`.
4. **Background reaper task (`cockpitd/src/lib.rs`):**
   - Spawn `spawn_worktree_reaper(state.clone(), state.shutdown_tx.subscribe())` alongside `spawn_trigger_scheduler` in `RunningDaemon::start_with_config_and_registry`.
   - Runs one initial sweep shortly after startup (strictly *after* `recover_interrupted_workflow_runs()` has marked in-flight runs `interrupted`/`unknown`), then ticks every `config.worktrees.reaper_interval_mins` (default 15m), stopping cleanly on `shutdown_rx`.

---

### 7. UI Scope (Deferred / Zero Conflict with `ui/mission-control-rework`)

- No Svelte component or layout changes are required in Slice 4 so `ui/mission-control-rework` merges cleanly.
- Once `ui/mission-control-rework` lands, exposing interactive worktrees in the UI is a small, self-contained follow-up:
  - A `[ ] Worktree` toggle next to the workspace picker in the composer (unchecked by default, visible in Work mode for git workspaces) wired to `POST /api/sessions` (`worktree: { enabled: true }`) or `POST /api/sessions/{id}/worktree`.
  - Optional worktree branch badge in the session header + cleanup confirmation when deleting a session with uncommitted worktree edits.

---

## Tests & Verification

1. **Offline `cockpit-core` unit tests (`cargo test -p cockpit-core`):**
   - **Migration:** `v1 → v5` and `v4 → v5` preserve existing workspaces, sessions, and runs, default `workspaces.env_json = '{}'`, and create `workflow_runs_worktree_reap`.
   - **Workspace `env` resolution:** precedence (`workspace_defaults` < `config.workspaces` < SQLite `workspaces.env_json` < `COCKPIT_*`), `~/` and `${COCKPIT_DATA_DIR}` / `${WORKSPACE_ROOT}` / `${BASE_REPO_ROOT}` expansion, rejection of `COCKPIT_*` / empty / `=` / NUL keys.
   - **`WorktreeManager` (against real `tempfile::TempDir` `git init` repos, zero network):**
     - Create branched & detached worktrees from `HEAD`, named branch, and commit SHA under both `sessions/<id>` and `runs/<id>`.
     - Reject non-git directory, invalid `base_ref`, and flag-injection strings (`--orphan`, `-b`).
     - Concurrent provisioning (`tokio::join!` on 4 sessions/runs against the same repo) succeeds with zero `.git/worktrees` lock races and distinct branches.
     - Cleanup `on_finish` clean → removes worktree dir, preserves committed branch.
     - Cleanup `on_finish` dirty with `force_cleanup_dirty = false` → marks `retained_dirty`, preserves uncommitted files; with `force_cleanup_dirty = true` → removes worktree dir.
     - Cleanup on `aborted` with 0 commits ahead → removes worktree dir and deletes empty run branch; with commits ahead → preserves branch unless `delete_branch_on_cleanup = true`.
     - TTL reaper removes expired `completed`/`aborted` workflow worktrees and orphan directories while never touching live `sessions` or `running` / `awaiting_decision` / `interrupted` / `unknown` runs.
   - **`TurnExecutor` & `PipelineRunner` integration:**
     - Interactive Work session with `worktree_path` routes turns (stub `Backend` asserting `TurnRequest.workspace_root` and `TurnRequest.env`) to the session worktree; non-worktree session routes to `workspace.root_path`.
     - Deleting a session worktree externally causes the next turn (or workflow `resume`) to fail fast instead of falling back to `workspace.root_path`.
     - Workflow started inside a worktree-backed session inherits the session worktree and does not clean it up on workflow completion.
     - Two concurrent workflow runs against the same git workspace edit the same file in separate worktrees without clobbering each other or the primary checkout, and `include_diff = true` diffs the worktree.
2. **`cockpitd` HTTP integration tests (`cargo test -p cockpitd`):**
   - `PATCH /api/workspaces/{id}` sets `env` (`200`), rejects `COCKPIT_RUN_ID` (`422`), and propagates `env` to both `POST /api/sessions/{id}/turns` and `POST /api/runs`.
   - `POST /api/sessions` with `worktree: { enabled: true }` creates a real git worktree, rejects `Chat` mode (`422`), blocks `DELETE /api/sessions/{id}` with `409` when dirty unless `force=true`, and cleans up cleanly when clean.
   - `POST /api/runs` with `worktree` override provisions a real git worktree, exposes `worktree_*` fields on `GET /api/runs/{id}` and `GET /api/worktrees`, rejects `POST /api/runs/{id}/worktree/cleanup` with `409` while paused at a gate, and succeeds (`200`) after completion.
   - `POST /api/worktrees/prune` cleans expired TTL workflow worktrees and unreferenced orphans while preserving active session worktrees.
3. **Formatting & full build checks:**
   - `cargo fmt --check`
   - `cargo test`
   - `cargo build -p cockpitd -p cockpit-desktop`

---

## Explicit Non-Goals (Out of Scope for Slice 4)

- No built-in PR-stacking engine (`git rebase --update-refs`, stack tables, PR target retargeting) — those remain external scripts invoked via `script` steps.
- No downstream orchestrator `Backend` adapter — external orchestrators drive `cockpitd` directly over HTTP/SSE.
- No automatic `git push` or remote branch deletion by Cockpit core.
- No Svelte UI rework or new Mission Control panels in Slice 4 (deferred to a tiny `[ ] Worktree` checkbox follow-up once `ui/mission-control-rework` merges).
