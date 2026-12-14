# Stage R1 Plan: Runner Stability, Trigger Hardening & Daemon Observability

> **Repo:** `cockpit` (`github.com/miranorthstar/cockpit`)
> **Parent roadmap:** [`docs/design/003-daemon-and-workflows-roadmap.md`](../design/003-daemon-and-workflows-roadmap.md) (post–Slice 4 runner increment; also grounded in [`docs/tasks/cockpit-handoff.md`](../tasks/cockpit-handoff.md), [`docs/deploy/dev-box.md`](../deploy/dev-box.md), [`docs/deploy/cockpit-devbox.service`](../deploy/cockpit-devbox.service), and [`CHANGELOG.md`](../../CHANGELOG.md))
> **Updated:** 2026-12-11
> **Status / Gates:** Proposed — pure Rust runner increment (`crates/cockpit-core`, `crates/cockpitd`). Zero SQLite schema migrations (stays on `user_version = 9`), zero new Cargo dependencies, additive HTTP/CLI surface only, and 100% offline tests (`cargo test --locked -p cockpit-core -p cockpitd`). No live provider calls, no UI changes, no release signing/publishing.

## Objective

Harden the headless `cockpitd` runner and `cockpit-core` workflow/trigger engine for 24/7 unattended operation on always-on Linux dev boxes and macOS/Windows background hosts. Slices 1–4 of Roadmap 003 are implemented, but code inspection and deployment docs reveal concrete gaps in trigger safety (watermark corruption on failed start, missing single-flight exclusion, non-cancellable trigger scripts, unbacked-off failure loops, no state-reset API), graceful shutdown (active turns, workflow drivers, and trigger scripts are not drained or terminated on `SIGINT`/`SIGTERM`, and `POST /api/runs/{id}/abort` blocks an Axum worker thread), and runtime observability (startup recovery counts/errors, worktree reaper errors, and webhook delivery failures are discarded or stderr-only, and `notified_finished_runs` grows unboundedly).

## Scope boundary

- **In scope (`crates/cockpit-core` + `crates/cockpitd`):**
  - Trigger watermark integrity, orphan temp-file cleanup, batch active-dedupe queries, per-trigger single-flight locks, cancellable trigger execution, persisted cadence hydration, exponential failure backoff, and per-trigger state inspection/reset endpoints.
  - Honest daemon shutdown draining for `TurnExecutor` and `PipelineRunner` (`interrupted` vs `unknown` for `side_effecting` steps, without triggering `[on_failure]` or deleting worktrees), unified `SkillWait::Cancelled` abort cleanup, non-blocking `POST /api/runs/{id}/abort`, and propagated startup recovery counts.
  - Bearer-authenticated `GET /api/diagnostics`, worktree reaper telemetry, bounded webhook deduplication & failure ring buffer, opt-in `run_unknown` / `trigger_failed` webhooks, and additive `event: trigger_event` frames on `GET /api/events`.
- **Out of scope / deliberately deferred:**
  - **SQLite schema changes:** Stay on migration version 9 so existing desktop and daemon builds stay database-compatible ([`CHANGELOG.md`](../../CHANGELOG.md)).
  - **Durable swarm coordinator recovery & multi-client chat coordination:** Moving `team.rs`'s in-memory swarm loop into a persisted SQLite state machine ([`docs/tasks/cockpit-handoff.md`](../tasks/cockpit-handoff.md), [`docs/deploy/dev-box.md`](../deploy/dev-box.md)) requires a schema migration (`010_*`) and owner UX sign-off.
  - **Live Windows ChatGPT validation, Linux dev-box SSH/sleep validation, installer lifecycle, and code signing:** Requires real machines, interactive OAuth consent, OpenAI contract review, and signing certs (human-gated, network-dependent).
  - **Google AI Plan (`google_ai_plan`) direct Gemini adapter:** Explicitly unratified and superseded by `agy_acp` ([`docs/design/002-google-ai-plan.md`](../design/002-google-ai-plan.md) §9).
  - **Embedded Rust MCP `SubagentBroker`:** Superseded in practice by `scripts/consult.mjs` and `consult_role`; needs owner confirmation before duplicating.
  - **Frontend / desktop shell (`ui/`, `src-tauri/`):** NASA GSM 004 visual pass and `[ ] Worktree` toggle remain separate UI work.
- **Hard invariants:**
  - Keep `cockpit-core` and `cockpitd` 100% generic (zero external-app concepts or personal presets).
  - Never rename existing `cockpitd` CLI flags (`--bind`, `--data-dir`, `--config`, `--print-token`, `-h`/`--help`) or break existing `/api/*` payloads; keep `GET /api/health` unauthenticated and minimal.
  - Never log or expose Bearer tokens, API keys, or webhook secrets (`X-Cockpit-Webhook-Secret`).
  - Never auto-prune swarm worker checkouts under `<worktrees_root>/swarms/` or live session/active/interrupted/unknown workflow worktrees.
  - No new crates in `Cargo.toml` and no `openssl-sys`; all tests run offline.

### R1.1 — Preserve trigger watermarks on dispatch failure and clean orphan state files

- **Done when:** `cargo test --locked -p cockpit-core trigger_` passes with new unit tests proving failed trigger dispatches preserve prior `watermark_json`, orphan `state-*.json` files are cleaned, and batch active-dedupe lookup matches `build_trigger_summaries`.
- **What to build:**
  - Fix the three failure-path `db.upsert_trigger_state(...)` calls in `evaluate_trigger_tick` (`resolve_event_workflow_id` error, `resolve_event_workspace_id` error, and `runner.start_run_idempotent` error) to pass `None` instead of `watermark_json.as_deref()`, so `COALESCE(excluded.watermark_json, trigger_states.watermark_json)` in `store.rs` records `last_error` and `last_checked_at` without advancing the persisted watermark for an unlaunched run.
  - Add `cleanup_orphan_trigger_state_files(data_dir: &Path) -> usize` in `workflow/triggers.rs` to remove stale `state-*.json` files under `<data_dir>/triggers/` (matching the naming pattern written during ticks) while leaving unrelated files untouched.
  - Add `CockpitDb::list_active_trigger_dedupe_pairs(&self) -> SqlResult<HashSet<(String, String)>>` in `store.rs` (single query over `workflow_runs` where `trigger_dedupe_key IS NOT NULL AND status IN ('running', 'awaiting_decision', 'unknown')`) and replace the N+1 `db.has_active_trigger_run(...)` loop in `build_trigger_summaries`.
  - Add offline unit tests in `workflow/tests.rs` (`trigger_failed_dispatch_preserves_watermark_and_cleans_orphan_state_files`).
- **Key files:** `crates/cockpit-core/src/workflow/triggers.rs`, `crates/cockpit-core/src/store.rs`, `crates/cockpit-core/src/workflow/tests.rs`.
- **Constraints & gates:** Zero SQLite schema changes; keep `CockpitDb::has_active_trigger_run` intact for single-key checks; keep `[trigger.on_start_failure]` fallback behavior unchanged.

### R1.2 — Single-flight trigger execution and cancellable trigger ticks

- **Done when:** `cargo test --locked -p cockpit-core trigger_` passes including new tests proving concurrent `tick_trigger` calls short-circuit with `tick_in_progress` and signalling cancellation kills an in-flight trigger script and deletes its temp state file.
- **What to build:**
  - Add a per-`trigger_id` in-flight guard (`in_flight_triggers: Arc<Mutex<HashSet<String>>>` with an RAII drop guard) and `pub fn in_flight_trigger_count(&self) -> usize` on `PipelineRunner` in `workflow/runner.rs`. When `trigger_id` is already executing, return immediately without spawning the script (`TriggerTickOutcome { skipped_reasons: vec!["tick_in_progress".into()], .. }`, matching the existing `"disabled"` convention).
  - Add `evaluate_trigger_tick_cancellable(db, runner, data_dir, def, cancel_rx: &mut watch::Receiver<bool>)` in `workflow/triggers.rs` (keeping `evaluate_trigger_tick` as a backward-compatible wrapper) and `PipelineRunner::tick_trigger_cancellable(&self, trigger_id: &str, cancel_rx: watch::Receiver<bool>)`.
  - Wire `cancel_rx` directly into `run_shell_check` (replacing the disconnected `watch::channel(false)` dummy). When `res.cancelled` is true, remove the temp `state-*.json` file, record `skipped_reasons: ["cancelled"]`, and do not overwrite `last_error` or advance watermarks.
  - Add offline unit tests in `workflow/tests.rs` (`trigger_single_flight_prevents_overlap_and_cancel_kills_script`) using a local sleeping shell script.
- **Key files:** `crates/cockpit-core/src/workflow/triggers.rs`, `crates/cockpit-core/src/workflow/runner.rs`, `crates/cockpit-core/src/workflow/mod.rs`, `crates/cockpit-core/src/workflow/tests.rs`.
- **Constraints & gates:** Must use existing cross-platform `run_shell_check` / `kill_process_tree` (works on macOS, Linux, and Windows); no network calls; keep existing `PipelineRunner::tick_trigger` signature intact.

### R1.3 — Honest daemon-shutdown draining and unified abort cleanup in `cockpit-core`

- **Done when:** `cargo test --locked -p cockpit-core` passes (all existing offline unit and fixture tests plus new tests for `shutdown_active_runs`, `shutdown_active_turns`, unified `SkillWait::Cancelled` cleanup, and detailed recovery counts).
- **What to build:**
  - Replace `cancel_tx: watch::Sender<bool>` in `ActiveRunEntry` (`workflow/runner.rs`) with a typed `DriverStopMode` (`Running | Abort | DaemonShutdown`) bridged to a `bool` cancel receiver for `run_shell_check`:
    - On `DriverStopMode::Abort` (user `abort_run` or `stop_session_for_delete`): unify `SkillWait::Cancelled` with the loop-top, `Check`, and `Script` abort paths so `[on_failure]` runs once (protected by `claim_failure_hook_marker`) and `on_finish` worktrees clean up consistently.
    - On `DriverStopMode::DaemonShutdown`: cancel the active turn or shell check cleanly via `kill_process_tree`, transition the in-flight step and run to `interrupted` (when `side_effecting == false`) or `unknown` (when `side_effecting == true`) — matching `recover_interrupted_workflow_runs()` — **without** running `[on_failure]` hooks or removing worktrees.
  - Add `PipelineRunner::shutdown_active_runs(&self, grace: Duration) -> usize` and `pub fn active_run_count(&self) -> usize`.
  - Add per-turn `done: Arc<Notify>` and stop reason (`Cancelled` vs `DaemonShutdown`) to `TurnExecutor` (`turn.rs`), plus `TurnExecutor::shutdown_active_turns(&self, grace: Duration) -> usize` and `pub fn active_turn_count(&self) -> usize`. On `DaemonShutdown`, cancel active turns and persist `stop_reason = Some("interrupted")` (matching `recover_interrupted_sessions()`) and return sessions to `idle` before returning.
  - Add `StartupRecoverySummary { interrupted_sessions, interrupted_assignments, interrupted_runs, unknown_runs }` and `CockpitDb::recover_interrupted_workflow_runs_detailed(&self) -> SqlResult<(usize, usize)>` in `store.rs` (keeping `recover_interrupted_workflow_runs()` backward-compatible).
  - Add offline tests in `turn.rs` and `workflow/tests.rs` verifying `DaemonShutdown` on both read-only and `side_effecting = true` steps, `stop_session_for_delete` during an active `skill` step, `shutdown_active_turns`, and `(interrupted, unknown)` counts.
- **Key files:** `crates/cockpit-core/src/workflow/runner.rs`, `crates/cockpit-core/src/turn.rs`, `crates/cockpit-core/src/store.rs`, `crates/cockpit-core/src/lib.rs`, `crates/cockpit-core/src/workflow/tests.rs`.
- **Constraints & gates:** Preserve Roadmap 003 §2.4 (`side_effecting = true` steps must recover/shutdown as `unknown` requiring `confirm_unknown = true`); never touch swarm worker checkouts; zero schema migrations.

### R1.4 — Wire graceful shutdown, recovery propagation, and non-blocking `abort_run` in `cockpitd`

- **Done when:** `cargo test --locked -p cockpitd` passes including new integration tests for graceful shutdown of in-flight runs and triggers, startup recovery reporting, and non-blocking `POST /api/runs/{id}/abort`.
- **What to build:**
  - In `RunningDaemon::start_with_config_and_registry` (`cockpitd/src/lib.rs`):
    - Propagate SQLite errors from `recover_interrupted_sessions`, `recover_assignments`, and `recover_interrupted_workflow_runs_detailed` (removing `let _ = ...` error swallowing).
    - Run `cleanup_orphan_trigger_state_files(&options.data_dir)` before starting the trigger scheduler.
    - Log a single startup recovery line on stderr when any count is non-zero and store `StartupRecoverySummary` on `DaemonState`.
  - Add optional `shutdown_grace_secs` to `DaemonConfig` (`config.rs`, `#[serde(default)]`, default `10` — well under `TimeoutStopSec=45` in `docs/deploy/cockpit-devbox.service`) and document it as a commented option in `config.example.toml`. *(UNSURE: confirm with owner whether 10s default is appropriate for local desktop close when `persist_on_close = false`, or if a shorter default such as 5s is preferred.)*
  - In `RunningDaemon::shutdown()` (`cockpitd/src/lib.rs`): signal `shutdown_tx = true`, drain `trigger_handle` (using `tick_trigger_cancellable`), `reaper_handle`, `state.workflows.shutdown_active_runs(grace)`, and `state.turns.shutdown_active_turns(grace)` within the grace budget before awaiting the Axum server task and releasing `DiscoveryGuard` / `DaemonLock`.
  - In `cockpitd/src/routes.rs`: move `state.workflows.abort_run(...)` into `tokio::task::spawn_blocking` (matching `start_run`) so slow `[on_failure]` hooks or git worktree removals never block Axum worker threads.
  - Add offline integration tests in `crates/cockpitd/tests/api.rs` (`graceful_shutdown_drains_active_runs_and_triggers_honestly`, `abort_run_with_slow_failure_hook_does_not_block_health`).
- **Key files:** `crates/cockpitd/src/lib.rs`, `crates/cockpitd/src/routes.rs`, `crates/cockpit-core/src/config.rs`, `crates/cockpitd/tests/api.rs`.
- **Constraints & gates:** Additive config field only (`#[serde(default)]`); no changes to existing `cockpitd` CLI flags; keep `GET /api/health` fast and unauthenticated.

### R1.5 — Resilient trigger scheduler: persisted cadence, bounded parallel dispatch, and error backoff

- **Done when:** `cargo test --locked -p cockpitd scheduler` and `cargo test --locked -p cockpitd` pass verifying persisted-cadence hydration, bounded consecutive-failure backoff & reset, non-blocking parallel trigger ticks, and shutdown cancellation.
- **What to build:**
  - Add a pure, unit-testable `crates/cockpitd/src/scheduler.rs` module owning trigger schedule state (`SchedulerState` stored behind `Arc<Mutex<...>>` on `DaemonState`):
    - Hydrate initial `last_checked_at` from `trigger_states` (`__trigger__` row) on startup so restarts honor remaining cadence instead of resetting overdue triggers to a full `every_minutes` wait. *(UNSURE: whether brand-new triggers with no persisted `last_checked_at` row should run after a short startup grace like 15s or wait one full `every_minutes` — default to first scheduler tick after startup grace, configurable/documented and easy to flip if owner prefers waiting.)*
    - Track `consecutive_failures: u32` per `trigger_id` and compute bounded exponential backoff on script/parse errors: `every_minutes * 2^(failures.min(4))`, capped at 24 hours, resetting to `0` on any successful poll (including manual `POST /api/triggers/{trigger_id}/tick`).
    - Track `ticks_total: u64`, `last_tick_at: Option<String>`, and per-trigger `next_due_at: Option<String>`.
  - Update `spawn_trigger_scheduler` (`cockpitd/src/lib.rs`) to dispatch due triggers concurrently via a bounded `JoinSet` / `Semaphore` (cap 4 concurrent trigger scripts), passing `shutdown_rx.clone()` into `tick_trigger_cancellable` so one slow trigger cannot starve others and daemon shutdown cancels all running ticks promptly.
  - Wire `POST /api/triggers/{trigger_id}/tick` in `routes.rs` to pass `state.shutdown_tx.subscribe()` into `tick_trigger_cancellable` and update `SchedulerState` on completion.
  - Add offline unit tests in `crates/cockpitd/src/scheduler.rs` covering cadence hydration across restart, exponential backoff + 24h cap, reset on success, and bounded parallel dispatch.
- **Key files:** `crates/cockpitd/src/scheduler.rs` (new), `crates/cockpitd/src/lib.rs`, `crates/cockpitd/src/routes.rs`.
- **Constraints & gates:** Zero new Cargo dependencies; deterministic pure-Rust time/backoff calculations so unit tests do not sleep for minutes.

### R1.6 — Trigger state inspection and reset HTTP API

- **Done when:** `cargo test --locked -p cockpit-core -p cockpitd trigger` passes including HTTP integration tests for Bearer auth, `GET /api/triggers/{trigger_id}/states`, `409 Conflict` when deleting an active dedupe key, and `204 No Content` reset after completion.
- **What to build:**
  - Add `CockpitDb::delete_trigger_state(&self, trigger_id: &str, dedupe_key: &str) -> SqlResult<usize>` in `crates/cockpit-core/src/store.rs`.
  - Extend `TriggerSummary` (`crates/cockpit-core/src/workflow/triggers.rs`) additively with `#[serde(default)] pub consecutive_failures: u32` and `#[serde(default, skip_serializing_if = "Option::is_none")] pub next_due_at: Option<String>`, hydrated from `SchedulerState` in `GET /api/triggers`.
  - Add two additive Bearer-authenticated routes in `crates/cockpitd/src/routes.rs`:
    - `GET /api/triggers/{trigger_id}/states` → validates `trigger_id` (`validate_workflow_id`), returns `404` if trigger does not exist, otherwise returns `200 OK` JSON array of per-dedupe-key state entries (excluding internal `__trigger__`), including `dedupe_key`, `watermark_json`, `last_checked_at`, `last_fired_at`, `last_run_id`, `last_error`, and `is_active` (computed via batch active-dedupe lookup).
    - `DELETE /api/triggers/{trigger_id}/states/{dedupe_key}` → rejects `__trigger__` with `400`, returns `404` if trigger or dedupe state does not exist, returns `409 Conflict` (`code: "trigger_state_active"`) if any candidate workflow has an active (`running | awaiting_decision | unknown`) run for that `dedupe_key`, otherwise deletes the row and returns `204 No Content`.
  - Add offline HTTP integration tests in `crates/cockpitd/tests/api.rs` (`trigger_states_inspect_and_reset_api_guards_active_runs`).
- **Key files:** `crates/cockpit-core/src/store.rs`, `crates/cockpit-core/src/workflow/triggers.rs`, `crates/cockpitd/src/routes.rs`, `crates/cockpitd/tests/api.rs`.
- **Constraints & gates:** Additive endpoints and optional JSON fields only; all new routes sit inside the `require_bearer_auth` router layer; validate IDs strictly before DB access.

### R1.7 — Daemon observability: `GET /api/diagnostics`, bounded webhook/reaper telemetry, and `trigger_event` SSE

- **Done when:** `cargo test --locked -p cockpit-core -p cockpitd` passes with zero failures, including new integration tests for authenticated `GET /api/diagnostics`, bounded webhook dedupe & sanitized failure telemetry, opt-in `trigger_failed` webhook delivery, and `event: trigger_event` SSE frames.
- **What to build:**
  - In `crates/cockpitd/src/webhooks.rs`:
    - Replace unbounded `notified_finished_runs: Mutex<HashSet<String>>` with a fixed-capacity ring set (`VecDeque<String>` + `HashSet<String>`, cap 1,024) so 24/7 daemons cannot leak memory.
    - Add bounded `WebhookTelemetry` (`delivered_total`, `failed_total`, `last_delivery_at`, and a ring buffer of up to 20 recent failures storing `{ timestamp, event, target_host, detail }` — redacting URL credentials/query strings and **never** logging or storing `secret_env` values).
    - Add opt-in webhook event types `"run_unknown"` (emitted when a run transitions to `unknown`) and `"trigger_failed"` (emitted when a trigger tick ends with `outcome.error.is_some()`), delivered **only** when explicitly listed in `webhook.events` so existing wildcard (`events = []`) receivers see zero unexpected payloads.
    - Add `DaemonBroadcastEvent::TriggerEvent(TriggerTickOutcome)` and emit `event: trigger_event` on `GET /api/events` whenever a scheduled or manual trigger tick completes; track `sse_lagged_total: AtomicU64` on `DaemonState` whenever `RecvError::Lagged` occurs in `events_sse`.
  - In `crates/cockpitd/src/lib.rs` and `crates/cockpitd/src/routes.rs`:
    - Record `WorktreeReaperSnapshot { ran_at, cleaned_runs, retained_dirty_runs, pruned_orphans, errors }` on `DaemonState` from both `spawn_worktree_reaper` (replacing `let _ = ...` and logging non-empty errors to stderr) and `POST /api/worktrees/prune`.
    - Add Bearer-authenticated `GET /api/diagnostics` returning `{ version, pid, uptime_secs, recovery, live: { active_turns, active_workflow_runs, in_flight_triggers, open_gates, sse_subscribers, sse_lagged_total }, reaper, webhooks, triggers }` (keeping unauthenticated `GET /api/health` unchanged).
    - Advertise additive `"diagnostics": true` and `"trigger_events": true` in `GET /api/capabilities`.
  - Add offline integration tests in `crates/cockpitd/tests/api.rs` (`diagnostics_reports_runner_telemetry_and_redacts_webhook_secrets`, `sse_and_opt_in_webhook_surface_trigger_events`).
- **Key files:** `crates/cockpitd/src/webhooks.rs`, `crates/cockpitd/src/lib.rs`, `crates/cockpitd/src/routes.rs`, `crates/cockpitd/tests/api.rs`.
- **Constraints & gates:** Keep `GET /api/health` unauthenticated and minimal; verify `GET /api/diagnostics` returns `401` without Bearer auth and never echoes any token, API key, or webhook secret; all webhook tests use a local loopback `TcpListener` (no external network).

## Open questions for the owner

1. **Shutdown grace timeout default (`R1.4`):** `docs/deploy/cockpit-devbox.service` sets `TimeoutStopSec=45`, while local Windows/macOS desktop runs auto-stop `cockpitd` on window close when `persist_on_close = false`. Is a `10` second default for `daemon.shutdown_grace_secs` acceptable for desktop window close, or should the default be shorter (e.g., `5` seconds)?
2. **Cold-start schedule for brand-new triggers (`R1.5`):** When a brand-new enabled trigger has no `last_checked_at` row in `trigger_states` yet, should it fire on the first scheduler tick after startup (~15s grace) or wait one full `every_minutes` interval before its first poll?
3. **Priority of deferred tracks (outside Stage R1):** After R1 lands, which deferred track should come next — (a) durable SQLite-backed swarm coordinator recovery (requires migration `010`), (b) live Windows Direct ChatGPT + second-machine installer validation & repo privacy/licensing review, or (c) frontend work (`ui/mission-control-rework` / `[ ] Worktree` toggle)?
