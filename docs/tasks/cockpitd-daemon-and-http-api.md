# Task: `cockpitd` headless daemon, loopback HTTP/SSE API & thin desktop client (Slice 2)

- **Date:** 2026-12-02
- **Author:** Mitchell / Antigravity
- **Status:** Implemented (Slice 2 of [003-daemon-and-workflows-roadmap.md](../design/003-daemon-and-workflows-roadmap.md))
- **Repo:** root of `cockpit`

---

## Goal

Extract Cockpit's runtime engine (`CockpitDb`, `TurnExecutor`, `PipelineRunner`, `BackendRegistry`, config) into a standalone headless daemon **`cockpitd`** serving an authenticated loopback **HTTP + SSE API**, and turn `cockpit-desktop` into a thin client that auto-attaches to an existing/remote `cockpitd` or auto-spawns a local one.

This solves four needs at once without maintaining two parallel APIs:
1. **24/7 headless Mac mini (`launchd`):** Keeps runs and (in Slice 3) triggers alive without a GUI window, behind `tailscale serve --https=8443`.
2. **Work laptop background continuity:** Closing the Cockpit window does not kill active runs or break external gate polling.
3. **External automation (e.g., Luopan Slice 7):** Exposes workspaces, workflows, runs, open gates (`409`/`422`), step Markdown outputs, and generic webhooks over `127.0.0.1` with Bearer auth.
4. **Remote desktop attach:** Any `cockpit-desktop` instance (e.g., MacBook Pro) can point at a remote `cockpitd` URL over Tailscale using the exact same HTTP/SSE transport.

---

## Why Single-Writer `cockpitd` Now (Before Slice 3)

Today [src-tauri/src/main.rs](../../src-tauri/src/main.rs) opens `cockpit.db` directly, calls `recover_interrupted_sessions()` and `recover_interrupted_workflow_runs()` on startup, and holds `active_runs` in process memory. Two processes cannot share `cockpit.db` as independent runners—opening the GUI while a headless daemon is running would mark live runs `interrupted` and split in-memory driver state.

Unifying onto `cockpitd` **before** building Slice 3's 4 gate forms and triggers ensures:
- Zero dual-writer corruption.
- One canonical JSON contract shared by `cockpit-desktop`, CLI tools, and external clients.
- `ui/src/lib/transport/client.ts` already centralizes every UI call behind `CockpitTransport`, making the switch from Tauri `invoke`/`listen` to HTTP/SSE clean and self-contained.

---

## Deliverables

### 1. Core Storage, Data Dir & Gate Concurrency (`crates/cockpit-core/`)

#### 1.1 Migration `003_daemon_gates.sql` (`migrations/003_daemon_gates.sql`, `migrations.rs`)
- Add optimistic-concurrency revision to gates, idempotent run dispatch, and persisted reasoning effort across gates/restarts:
  ```sql
  ALTER TABLE workflow_step_runs ADD COLUMN gate_revision INTEGER NOT NULL DEFAULT 1;
  ALTER TABLE workflow_runs ADD COLUMN idempotency_key TEXT;
  ALTER TABLE workflow_runs ADD COLUMN reasoning_effort TEXT;

  CREATE UNIQUE INDEX IF NOT EXISTS workflow_runs_idempotency_key
      ON workflow_runs(idempotency_key)
      WHERE idempotency_key IS NOT NULL;
  ```
- Bump `MIGRATIONS` in `migrations.rs` to version `3`.

#### 1.2 Shared Data Directory & Single-Writer Helpers (`store.rs` / `config.rs`)
- Add `default_data_dir()` in `cockpit-core` matching Tauri's existing `app_data_dir()` for bundle ID `com.cockpit.desktop` (from `src-tauri/tauri.conf.json`) so existing SQLite databases are picked up seamlessly with zero data migration:
  - Windows: `%APPDATA%\com.cockpit.desktop`
  - macOS: `~/Library/Application Support/com.cockpit.desktop`
  - Linux: `${XDG_DATA_HOME:-$HOME/.local/share}/com.cockpit.desktop`
  - Overrideable via `COCKPIT_DATA_DIR` env var or `--data-dir` CLI flag.
- Add `WorkflowStepRunRecord.gate_revision: i64`.
- Update `CockpitDb::resolve_workflow_gate(...)` to enforce atomic optimistic concurrency:
  - Require `WHERE id = ? AND run_id = ? AND status = 'awaiting_decision' AND gate_revision = ?` (incrementing `gate_revision = gate_revision + 1` on update).
  - Return a typed conflict result when the gate is already resolved or `gate_revision` does not match, so callers can return `409 Conflict` with the current authoritative state.
- Add `CockpitDb::list_open_gates()` returning all `workflow_step_runs` in `status = 'awaiting_decision'` joined with `workflow_runs` and `workspaces` metadata.
- Add `CockpitDb::get_workflow_run_with_outputs(run_id)` (or hydrate step `assistant_output_md` from `messages.content_md` when `assistant_message_id IS NOT NULL`) so `GET /api/runs/{id}` includes each completed step's Markdown output without forcing callers to query raw chat transcripts.

#### 1.3 Autonomous Run Start, Idempotency & Initial Plan (`workflow.rs`)
- Extend `StartWorkflowRequest`:
  - `session_id: Option<String>` and `workspace_id: Option<String>` (require at least one). When `session_id` is `None`, `PipelineRunner::start_run` automatically creates a Work-mode session under `workspace_id` (titled from workflow title + truncated goal) so headless `POST /api/runs` works with no pre-existing interactive chat session.
  - `approved_plan_md: Option<String>` — persisted immediately on `workflow_runs.approved_plan_md` at run creation (rather than only mid-run via `captures_plan`).
  - `idempotency_key: Option<String>` — if a run already exists with the same `idempotency_key`:
    - Matching `(workspace_id, workflow_id, user_goal, approved_plan_md)` returns the existing `WorkflowRunRecord` cleanly (no duplicate run spawned; HTTP `200 OK` instead of `201 Created`).
    - Mismatched parameters return `WorkflowError::IdempotencyConflict` (HTTP `409 Conflict`).
- Persist `reasoning_effort` on `workflow_runs` at start time and pass it through on `decide_gate` and `resume_interrupted_run` so effort settings survive gates and daemon restarts.
- Extend `PipelineRunner::decide_gate(...)` (or add `decide_gate_checked(run_id, gate_id, expected_revision, decision)`):
  - Validate `gate_id` matches the open gate and `expected_revision` matches `gate_revision`.
  - Distinguish `WorkflowError::GateConflict` (`409`) vs `WorkflowError::InvalidGateAnswer` (`422`, e.g., empty revision note) vs `WorkflowError::NotFound` (`404`).

#### 1.4 Daemon Config (`config.rs`, `config.example.toml`)
Add optional `[daemon]` section (`#[serde(default)]` for full backward compatibility):

```toml
[daemon]
# Loopback bind address for local cockpitd. Never bind 0.0.0.0 unless intentional;
# for remote access, put `tailscale serve --https=8443 http://127.0.0.1:7420` in front.
bind = "127.0.0.1:7420"

# Optional explicit Bearer token source (takes precedence over auto-generated <data_dir>/daemon.token).
# auth_token_env = "COCKPIT_DAEMON_TOKEN"
# auth_token_file = "/abs/path/to/daemon.token"

# Optional remote daemon override for cockpit-desktop (e.g. MacBook Pro -> Mac mini over Tailscale).
# remote_url = "https://mac-mini.tailnet.ts.net:8443"
# remote_token_file = "/abs/path/to/mac-mini-daemon.token"

# When cockpit-desktop auto-spawns a local cockpitd, keep it running after closing the window?
# (Externally started / launchd daemons are never stopped by closing the desktop window.)
persist_on_close = false

# Optional generic webhooks for external automation (best-effort async delivery).
# [[daemon.webhooks]]
# url = "http://127.0.0.1:8787/hooks/cockpit"
# events = ["gate_waiting", "run_finished"]
# secret_env = "COCKPIT_WEBHOOK_SECRET"
# timeout_secs = 5
```

---

### 2. New Crate: `crates/cockpitd` (Library + Headless Binary)

Add `crates/cockpitd` to root `Cargo.toml` in both `members` and `default-members` so `cargo test` builds and verifies `cockpitd` cleanly without desktop WebView dependencies.

#### 2.1 Dependencies (`crates/cockpitd/Cargo.toml`)
- `cockpit-core = { path = "../cockpit-core" }`
- `axum = "0.8"` (or `0.7`, matching workspace Tokio)
- `tower-http = { version = "0.6", features = ["cors"] }`
- `tokio`, `serde`, `serde_json`, `futures-util`, `reqwest` (reuse `rustls-tls` from workspace — **no** `openssl-sys`).

#### 2.2 Single-Writer Lock, Token & Discovery Files
- **Lock file (`<data_dir>/cockpitd.lock`):** Acquired exclusively (OS file lock) before opening `cockpit.db` or running crash recovery. If already locked by another live `cockpitd`, exit non-zero with a clear diagnostic pointing to `<data_dir>/daemon.json`.
- **Token file (`<data_dir>/daemon.token`):** If neither `auth_token_file` nor `auth_token_env` is configured, generate a 32-byte CSPRNG hex token on first startup and write it with owner-only permissions (`0600` on Unix; restricted user file on Windows). Auth is **always enabled**—no unauthenticated mutation endpoints.
- **Discovery file (`<data_dir>/daemon.json`):** Written atomically after binding the TCP socket:
  ```json
  { "pid": 12345, "base_url": "http://127.0.0.1:7420", "version": "0.1.0", "started_at": "2026-12-02T15:00:00Z" }
  ```
  Removed cleanly on graceful shutdown (`SIGINT` / `SIGTERM`).
- **CLI flags (`cockpitd` binary):**
  - `--bind <addr>` (overrides `config.daemon.bind`)
  - `--data-dir <path>` (overrides `default_data_dir()`)
  - `--config <path>` (overrides `~/.config/cockpit/config.toml`)
  - `--print-token` (prints path/status; never dumps token to default logs)

#### 2.3 Auth Middleware & CORS
- Constant-time Bearer token check (`Authorization: Bearer <token>`) on every `/api/*` route except `GET /api/health`.
- Reject missing/invalid token with `401 Unauthorized` (`{"error": {"code": "unauthorized", "message": "..."}}`); never echo or log the token.
- CORS restricted to Tauri WebView and local dev origins (`tauri://localhost`, `http://tauri.localhost`, `http://localhost:1420`, `http://127.0.0.1:*`), allowing `Authorization` and `Content-Type` headers.

#### 2.4 HTTP & SSE API Surface

**A. Health & Capabilities**
- `GET /api/health` *(unauthenticated)* → `200 { ok: true, version, pid, uptime_secs }`
- `GET /api/capabilities` *(authenticated)* → `200 { version, capabilities: { can_observe: true, can_dispatch: true, can_cancel: true, can_answer_gate: true, streaming_sse: true, webhooks: true } }`

**B. Automation Core (Generic External Contract — unblocks Luopan Slice 7)**
- `GET /api/workspaces` → list of `WorkspaceRecord`
- `POST /api/workspaces` → upsert workspace (`name`, `root_path`, `default_provider?`, `default_model?`)
- `GET /api/workflows` → list of `WorkflowSummary`
- `GET /api/skills?workspace_id=...` → list of `SkillSummary`
- `GET /api/runs?status=...&workspace_id=...` → list of `WorkflowRunRecord`
- `POST /api/runs` → starts a workflow run (accepts `workspace_id` or `session_id`, `workflow_id`, `provider_id`, `model_id`, `user_goal`, `approved_plan_md?`, `idempotency_key?` [also accepted via `Idempotency-Key` header], `reasoning_effort?`, `check_commands?`, `skip_checks?`) → `201 Created` with `WorkflowRunRecord` (`200 OK` on idempotent replay; `409 Conflict` if key reused with different payload)
- `GET /api/runs/{id}` → run detail including `steps[]` (each with `assistant_output_md` when available) + `open_gate` object if `status == "awaiting_decision"`
- `GET /api/gates?status=open` → list of open gates in a forward-compatible gate envelope (`form` is always `"approve"` in Slice 2; Slice 3 adds `"pick_one" | "edit_text" | "triage_list"` and optional `links`, `choices`, `items`, `drafts`, `images` fields without breaking Slice 2 clients):
  ```json
  {
    "gate_id": "stp_...",
    "gate_revision": 1,
    "run_id": "run_...",
    "workflow": { "id": "feature-delivery", "title": "Feature Delivery" },
    "workspace": { "id": "ws_...", "name": "orders-api" },
    "form": "approve",
    "title": "Approve Plan",
    "summary": "...",
    "is_escalation": false,
    "answer": { "method": "POST", "path": "/api/runs/run_.../gates/stp_..." }
  }
  ```
- `POST /api/runs/{id}/gates/{gate_id}` → submit decision:
  - Body (Slice 2): `{ "gate_revision": 1, "action": "approve" | "revise" | "abort", "note"?: "..." }` *(Slice 3 extends this additively with optional `choice`, `drafts`, and `items` fields for the other three gate forms)*
  - `200 OK`: updated `WorkflowRunRecord`
  - `409 Conflict`: `{ "error": { "code": "gate_conflict", "message": "..." }, "run": <current WorkflowRunRecord> }` (stale `gate_revision`, already resolved, or wrong gate ID)
  - `422 Unprocessable Entity`: `{ "error": { "code": "invalid_gate_answer", "message": "..." } }` (invalid action or missing required note on `revise`)
- `POST /api/runs/{id}/abort` → `{ "note"?: "..." }` → `200 OK` updated `WorkflowRunRecord`
- `POST /api/runs/{id}/resume` → resumes an `interrupted` run → `200 OK` updated `WorkflowRunRecord`

**C. Workbench Parity (Used by `cockpit-desktop`)**
- `GET /api/bootstrap` → full `BootstrapPayload` (same shape as today's `bootstrap_state`)
- `POST /api/sessions`, `PATCH /api/sessions/{id}` (rename / model / mode), `DELETE /api/sessions/{id}`
- `DELETE /api/bindings/{id}` (invalidate binding)
- `POST /api/sessions/{id}/turns` → returns `SendTurnAck` (`session_title`, `user_message`, `assistant_message`)
- `POST /api/sessions/{id}/cancel` → cancels active turn
- `GET /api/providers/quotas`
- `POST /api/providers/{id}/health`
- `POST /api/providers/{id}/models/refresh`
- `PATCH /api/providers/{id}` (updates `config.toml` and rebuilds `BackendRegistry`)
- `PUT /api/config/skill-dirs`

**D. Live Event Stream & Webhooks**
- `GET /api/events` (SSE, authenticated via `Authorization: Bearer`):
  - Streams `event: turn_event` (`TurnEventEnvelope`) and `event: workflow_event` (`WorkflowEvent`) from an in-process `tokio::sync::broadcast` channel.
  - Emits `: keepalive\n\n` every 15 seconds so Tailscale/reverse proxies keep the stream open.
  - On broadcast lag, sends `event: resync_required` so connected UIs trigger a clean `GET /api/bootstrap`.
- **Generic Webhooks (`DaemonEventSink`):**
  - Fires async HTTP `POST` to configured `daemon.webhooks` on `gate_waiting` (`GateAwaitingDecision`) and `run_finished` (`RunUpdated` transitioning to `completed | aborted`).
  - Bounded timeout (default 5s) + 2 quick retries with exponential backoff in a detached task; failures log a warning and **never** block `PipelineRunner`.

---

### 3. Thin Desktop Shell & Frontend Transport (`src-tauri/`, `ui/`)

#### 3.1 `src-tauri/src/main.rs`
- Remove direct `CockpitDb`, `TurnExecutor`, `PipelineRunner`, and the 20 engine IPC commands from `src-tauri`.
- On startup (`setup`):
  1. Load `config.toml`.
  2. Resolve daemon connection in order:
     - **Remote:** if `config.daemon.remote_url` is set, read its token (`remote_token_file` / `remote_token_env`) and return `mode = "remote"`.
     - **Attach local:** if `<data_dir>/daemon.json` exists and `GET <base_url>/api/health` returns `200`, read `<data_dir>/daemon.token` (or configured token source) and return `mode = "local_attached"`.
     - **Spawn local:** locate `cockpitd` next to `std::env::current_exe()` (falling back to `PATH`), spawn it with `--data-dir <data_dir>` (with `CREATE_NO_WINDOW` on Windows), poll `GET /api/health` up to 5s, and return `mode = "local_spawned"`.
- On window/app exit:
  - If `mode == "local_spawned"` and `!config.daemon.persist_on_close`: send graceful shutdown to the spawned child.
  - If `mode == "local_attached"` or `"remote"` or `persist_on_close == true`: leave `cockpitd` untouched.
- Expose a single Tauri command: `get_daemon_connection() -> { base_url, token, mode }`.

#### 3.2 `src-tauri/tauri.conf.json`
- Update `app.security.csp` `connect-src` from `ipc: http://ipc.localhost` to allow loopback and HTTPS daemon endpoints:
  `connect-src 'self' ipc: http://ipc.localhost http://127.0.0.1:* http://localhost:* https:`

#### 3.3 `ui/src/lib/transport/client.ts`
- Initialize `CockpitTransport` with `{ base_url, token }` from `invoke('get_daemon_connection')` (in Tauri) or optional dev env vars (`VITE_COCKPITD_URL` / `VITE_COCKPITD_TOKEN`) for browser dev.
- Route all existing `CockpitTransport` methods to the `cockpitd` HTTP endpoints with `Authorization: Bearer <token>`.
- Replace Tauri `listen('cockpit://...')` with a small **`fetch()` streaming SSE reader** (using `ReadableStream` + `TextDecoder`, NOT `EventSource`, so the `Authorization` header is sent cleanly without putting tokens in URLs), with exponential-backoff reconnect, a non-blocking reconnecting banner when the daemon is temporarily unreachable, and an automatic `bootstrap()` resync on reconnect or `resync_required` so no turn or gate transition is missed.
- Surface `409 Conflict` on `decideGate` cleanly by updating the run state from the response's authoritative `run` payload.

---

### 4. Deployment Examples (`docs/deploy/`)

- `docs/deploy/dev.cockpit.cockpitd.plist.example`: Ready-to-copy macOS `launchd` LaunchAgent (`KeepAlive = true`, `RunAtLoad = true`, log paths, plus exact `tailscale serve --https=8443 http://127.0.0.1:7420` command).
- `docs/deploy/windows-background.md`: Short note on running `cockpitd` on login via Task Scheduler on Windows (work laptop) so `cockpit-desktop` attaches automatically and closing the window keeps runs alive.

---

## Tests & Verification

1. **`cockpit-core` tests (`cargo test -p cockpit-core`):**
   - Migration v1 → v3 and v2 → v3 preserves existing runs, sets `gate_revision = 1`, and creates the partial unique index on `workflow_runs(idempotency_key)`.
   - `start_run` with `workspace_id` only auto-creates a Work session, persists `approved_plan_md` and `reasoning_effort`, replays identical `idempotency_key` calls without spawning a second run, and rejects mismatched `idempotency_key` reuse with `IdempotencyConflict`.
   - `decide_gate_checked` increments `gate_revision`, preserves `reasoning_effort` across gates and restarts, returns `GateConflict` on stale revision or already-resolved gate, and returns `InvalidGateAnswer` on empty revise note.
2. **`cockpitd` integration tests (`cargo test -p cockpitd` — real `axum` on `127.0.0.1:0`, stub `Backend`, zero external network):**
   - `GET /api/health` succeeds without auth; every other `/api/*` endpoint returns `401` without a valid Bearer token.
   - Single-writer lock rejects a second `cockpitd` instance on the same `--data-dir`.
   - End-to-end automation flow: `POST /api/workspaces` → `POST /api/runs` (with `approved_plan_md` + `idempotency_key`, no `session_id`) → replay returns `200` with same run ID & mismatched reuse returns `409` → `GET /api/gates?status=open` → two concurrent `POST /api/runs/{id}/gates/{gate_id}` calls return one `200` and one `409` with authoritative state → `422` on invalid revise → `GET /api/runs/{id}` includes step Markdown output.
   - `GET /api/events` SSE stream delivers live `workflow_event` and `turn_event` frames and rejects unauthenticated connections.
   - Webhook test against a local stub `TcpListener` confirms `gate_waiting` and `run_finished` payloads arrive, and a `500`/timeout webhook does not stall run completion.
3. **Formatting & UI checks:**
   - `cargo test` (runs both `cockpit-core` and `cockpitd` offline)
   - `cargo fmt --check`
   - `cd ui && npm run check && npm run build`
4. **Desktop smoke test (on Windows/macOS with WebView):**
   - Launch `cockpit-desktop` with no `cockpitd` running → verify auto-spawn, chat turn, and clean exit.
   - Start `cockpitd` separately, launch `cockpit-desktop` → verify `local_attached`, close desktop window → verify `cockpitd` keeps running and serves `GET /api/gates?status=open`.

---

## Explicit Non-Goals (Out of Scope for Slice 2)

- No new workflow step kinds (`script`, `count`), output schemas, 4 rich gate form renderers, or `[trigger]` scheduler (Slice 3).
- No per-run `git worktree` / workspace `env` or `hermes` adapter (Slice 4).
- No Luopan-specific fields, Decision Card types, or ELI5/PDF concepts anywhere in `cockpitd` (those live exclusively in Luopan Slice 7).
- No built-in TLS termination in `cockpitd` (loopback HTTP locally; Tailscale Serve handles HTTPS termination for remote access).
