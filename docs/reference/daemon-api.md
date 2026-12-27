# `cockpitd` Daemon, HTTP/SSE API & Webhooks

`cockpitd` is Cockpit's Rust (Axum) HTTP + Server-Sent Events daemon. It owns `cockpit.db`, provider adapters, Git worktrees, the trigger scheduler, the worktree reaper, and webhook delivery.

---

## 1. Running `cockpitd`

### CLI Options
```sh
cockpitd [OPTIONS]
```

| Flag | Description |
| --- | --- |
| `--bind <ADDR>` | Override TCP bind address (default `config.daemon.bind`, i.e., `127.0.0.1:7420`). |
| `--data-dir <DIR>` | Override data directory (default `COCKPIT_DATA_DIR` or platform app data dir). |
| `--config <FILE>` | Override config file path (default `~/.config/cockpit/config.toml`). |
| `--print-token` | Ensure a token exists, print its source description (`configured=true`, never printing the secret), and exit `0`. |
| `--role-mcp` | Internal stdio MCP relay spawned by `agy_acp` for opt-in `consult_role` calls over `COCKPIT_ROLE_PIPE`. |
| `-h`, `--help` | Print usage and exit `0`. |

### Lifecycle, Locking & Startup Recovery
1. Acquires an exclusive OS file lock on `<data_dir>/cockpitd.lock` before opening SQLite.
2. Runs startup crash recovery:
   - Streaming sessions reset to `idle` and unfinished assistant messages get `stop_reason = 'interrupted'`.
   - Running/stopping swarm assignments reset to `interrupted`; running Board plan tasks reset to `review` (preserving existing draft) or `failed`.
   - In-flight workflow steps mark `interrupted` (or `unknown` if `side_effecting = true`); `awaiting_decision` gates remain untouched.
3. Binds TCP, writes `<data_dir>/daemon.json` atomically (`{ pid, base_url, version, started_at }`), and starts the background trigger scheduler (15 s poll) and worktree reaper (`worktrees.reaper_interval_mins`, default 15 min).
4. Removes `daemon.json` and releases `cockpitd.lock` on graceful `Ctrl+C` / `SIGTERM`.

### Authentication & CORS
- **Bearer Token Precedence**: `daemon.auth_token_env` → `daemon.auth_token_file` → `<data_dir>/daemon.token` (auto-created 32-byte/64-hex CSPRNG secret, `0600` on Unix).
- **Mandatory Auth**: Every endpoint **except** `GET /api/health` requires `Authorization: Bearer <token>` (constant-time comparison). There is no loopback bypass. Failures return `401 Unauthorized`.
- **CORS**: Allows Tauri origins (`tauri://localhost`, `http(s)://tauri.localhost`) and loopback (`http://localhost:*`, `http://127.0.0.1:*`), with headers `Authorization`, `Content-Type`, `Idempotency-Key`.

### Desktop Attachment Modes (`cockpit-desktop`)
`cockpit-desktop` resolves its daemon connection in order:
1. **`remote`**: Activated by `COCKPIT_REMOTE_URL` (fail-closed; reads `COCKPIT_REMOTE_TOKEN`, optional `COCKPIT_REMOTE_LABEL`) or `[daemon].remote_url` (`remote_token_env` / `remote_token_file`). Origin must be `https://` or loopback `http://127.0.0.1|localhost` with no credentials, path, query, or fragment. See [Linux Remote Dev Box](../deploy/dev-box.md) for SSH tunneling with `scripts/Connect-Cockpit.ps1`.
2. **`local_attached`**: If `<data_dir>/daemon.json` points to a healthy local daemon, attaches without owning its process lifecycle. See [Windows Background Daemon](../deploy/windows-background.md).
3. **`local_spawned`**: Spawns sibling `cockpitd` (passing `--data-dir` and `--config`), waits up to 5 s for `/api/health`, and terminates it on window close unless `[daemon].persist_on_close = true`.

---

## 2. HTTP API Endpoints

All routes below require `Authorization: Bearer <token>` except `GET /api/health`.

### Health, Capabilities & Bootstrap

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/api/health` | *(Unauthenticated)* Returns `{ ok, version, pid, uptime_secs }`. |
| `GET` | `/api/capabilities` | Returns daemon `version` and feature flags (`can_observe`, `can_dispatch`, `can_cancel`, `can_answer_gate`, `streaming_sse`, `webhooks`, `typed_gates`, `triggers`, `worktrees`, `workspace_env`, `workspace_workflows`, `codex_speed_v1`, `workflow_stacks_v1`, `guarded_failure_isolation_v1`, `step_failure_isolation_v1`, `workflow_repair_budget_v1`, `run_started_webhook_v1`, `run_summaries_v1`, `compact_bootstrap_v1`, `stack_revision_v1`, `trigger_poll_v1`, `poll_observations_v1`, `launch_requirements_v1`, `provider_roles_v1`, `model_tiers`). |
| `GET` | `/api/bootstrap` | Returns current sessions and workspaces, cached quotas and provider observations. Slow checks continue in the background. Check `refreshing` and freshness flags before displaying availability. |
| `GET` | `/api/bootstrap?compact=true` | Returns persisted sessions, cached provider observations, an empty `workflow_runs` array and the first page of `active_runs`. A missing `active_runs` indicates a legacy daemon. |
| `GET` | `/api/bootstrap/providers` | Refreshes provider observations separately. Health checks time out after 3 seconds and model lists after 5 seconds. Check `health_stale`, `models_stale` and `checked_at` before treating cached values as current. |

### Providers, Skills & Global Instructions

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/api/model-tiers` | On hosts advertising `capabilities.model_tiers`, lists effective heavy, medium and light models, defaults and model suggestions without running adapters or exposing connection settings. |
| `PUT` | `/api/model-tiers` | Save one provider’s tiers. Supply `provider`, the current `expected` tiers from GET and the complete replacement `tiers` object. An omitted or null tier resets that tier to its default. Reload on HTTP 409 if another edit won. Future runs use the new settings. |
| `GET` | `/api/providers/quotas` | Query `?mode=visible\|active\|manual` (default `visible`, 60 s / 300 s / 0 s cache; shares probes across clients and honors HTTP `Retry-After`). |
| `POST` | `/api/providers/{id}/health` | Runs adapter health check (`BackendHealth`). |
| `POST` | `/api/providers/{id}/models/refresh` | Refreshes and returns `ModelSpec[]`. |
| `PATCH` | `/api/providers/{id}` | Updates built-in or creates custom provider in `config.toml` and rebuilds the registry (`204`). |
| `DELETE` | `/api/providers/{id}` | Removes a custom provider (`400` on built-in providers; `204` on success). |
| `PUT` | `/api/config/skill-dirs` | Body `{ skill_dirs, workspace_id? }`; saves `skill_dirs` and returns updated `SkillSummary[]`. |
| `GET` | `/api/skills` | Query `?workspace_id=`; lists discovered skills. |
| `PUT` | `/api/instructions/{filename}` | Body `{ content, workspace_id? }`; updates `~/.config/cockpit/AGENTS.md` or `CLAUDE.md`. |

### Workspaces & On-Disk Project Wiki

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/api/workspaces` | Lists `WorkspaceRecord[]`. |
| `POST` | `/api/workspaces` | Body `{ name, root_path, default_provider?, default_model?, env? }` (`422` if `env` contains `COCKPIT_*`). |
| `PATCH` | `/api/workspaces/{id}` | Updates `name`, `default_provider`, `default_model`, or `env`. |
| `GET` | `/api/workspaces/{id}/snapshot` | Returns Git branch/status, files for @ mentions (max 400), instructions, `.cockpit/wiki/*.md` and `code_index`. The latter includes `enabled`, `persistent`, `auto_context`, the latest available scan `stats` (nullable) and aggregate `usage` by provider, model and selection status. |
| `PUT` | `/api/workspaces/{id}/wiki/{slug}` | Body `{ content }`; writes `<repo>/.cockpit/wiki/<slug>.md` and returns updated snapshot. |
| `DELETE` | `/api/workspaces/{id}/wiki/{slug}` | Deletes a project wiki file and returns updated snapshot. |

### Sessions, Turns, Context & Bindings

| Method | Path | Description |
| --- | --- | --- |
| `POST` | `/api/sessions` | Body `{ workspace_id?, mode, title, active_provider?, active_model?, worktree? }` → `201 Created`. |
| `PATCH` | `/api/sessions/{id}` | Updates `title`, `provider_id`, `model_id`, `mode`, or `workspace_id` (`409` if worktree active on mode/workspace change). |
| `DELETE` | `/api/sessions/{id}` | Query `?cleanup_worktree=true&force=false&delete_branch=false` (`409 worktree_dirty` if dirty and `!force`). |
| `POST` | `/api/sessions/{id}/turns` | Body `{ provider_id, model_id, mode, approval_policy?, user_text, reasoning_effort?, attachments? }` (also parses `/swarm [--read-only] <task>`). |
| `POST` | `/api/sessions/{id}/cancel` | Cancels the active turn (or blocking workflow) on the session (`204`). |
| `GET` | `/api/tool-approvals` | Lists live requests across chats. Refresh on the `tool_approvals_changed` turn event and after reconnecting. |
| `POST` | `/api/sessions/{id}/tool-approvals/{request}` | JSON string `"once"`, `"always"` (when `can_remember`), or `"deny"`. Returns 204 on success and 409 for stale or mismatched requests. |
| `DELETE` | `/api/sessions/{id}/tool-approvals` | Clears saved grants for this chat. |
| `POST` | `/api/sessions/{id}/context` | Dry-run preview returning `{ history, history_truncated, synced, memory, roles, share }`. |
| `DELETE` | `/api/bindings/{id}` | Invalidates a provider session binding (`204`). |

### Consultations, Shared Wiki, Board & Collaboration

| Method | Path | Description |
| --- | --- | --- |
| `POST` | `/api/consult` | Body (`deny_unknown_fields`): `{ driver_id?, thread?, agent?, session_policy?, preview?, reply_only?, provider_id, model_id, user_text }`. Returns routing forecast when `preview: true`, else `{ message_id, session_id, failure, decision, actual, thread, answer \| session }`. |
| `GET` | `/api/sessions/{id}/wiki` | Returns `{ enabled, advisers, workspace_id, pages }` for the SQLite shared wiki. |
| `POST` | `/api/sessions/{id}/wiki` | Body (`deny_unknown_fields`) with `action`: `"settings"`, `"save"`, or `"delete"`. |
| `GET` | `/api/sessions/{id}/board` | Returns `{ roles, cards, tasks, artifacts, acp_roles, status }` for the session's Whiteboard. |
| `POST` | `/api/sessions/{id}/board` | Body (`deny_unknown_fields`) with `action`: `"role"`, `"remove_role"`, `"note"`, `"remove_note"`, `"acp_roles"`, `"save_artifact"`, or `"remove_artifact"`. |
| `GET` | `/api/sessions/{id}/board/artifacts/{card}` | Returns latest Markdown body (`String`) for a saved Board artifact. |
| `GET` | `/api/sessions/{id}/board/artifacts/{card}/{version}` | Returns historical version snapshot `{ body, agent, model, provider, saved_at }`. |
| `POST` | `/api/sessions/{id}/board/configure` | Send `{"action":"preview","planner":{"provider":"…","model":"…"},"goal":"…"}` to propose driver and role changes in an isolated model call. After review, send `{"action":"apply","preview":…}` with the returned object to save changes together. A busy session, stale roster, changed driver or unavailable model rejects the update. |
| `POST` | `/api/sessions/{id}/board/plan` | Executes `plan::Change` (`op`: `"save"`, `"delete"`, `"send"`, `"approve"`, `"revise"`); returns updated `Board` or `409 plan_conflict`. |
| `POST` | `/api/sessions/{id}/collaboration` | Tagged `action`: `"progress"`, `"branch"`, `"background"` (`{ turn, workers: 2..=16, tokens: >0 }`), `"preset"` (`{ name, save }`), `"review"` (`{ call, approval?, undo? }`), `"stop"` (`{ run, name }`), `"wake"` (`{ run, name, instruction }`). |

### Worktrees

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/api/worktrees` | Lists `{ sessions, runs, orphans }`. |
| `POST` | `/api/worktrees/prune` | Triggers immediate reap of expired terminal run worktrees and >1 h unreferenced orphans. |
| `POST` | `/api/sessions/{id}/worktree` | Attaches a new worktree to an idle empty Work session. |
| `POST` | `/api/sessions/{id}/worktree/cleanup` | Body `{ force?, delete_branch? }` (`409 worktree_dirty` if dirty and `!force`). |
| `POST` | `/api/runs/{id}/worktree/cleanup` | Body `{ force?, delete_branch? }` (terminal runs only). |

### Workflows, Runs, Gates & Triggers

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/api/workflows` | Query `?workspace_id=`; lists resolved workflows. |
| `POST` | `/api/workflows/validate` | Validates `definition` or `raw_toml`, returning `{ valid, issues, definition?, formatted_toml? }`. |
| `GET` | `/api/workflows/{id}` | Query `?scope=&workspace_id=`; returns definition, `raw_toml`, and validation `issues`. |
| `PUT` | `/api/workflows/{id}` | Saves workflow TOML (preserving comments when `source_toml` is supplied; `create_only` returns `409 already_exists`). |
| `DELETE` | `/api/workflows/{id}` | Query `?scope=&workspace_id=` (`204`). |
| `POST` | `/api/local-runs/preview` | Preview a [workflow stack](../local-runs.md) and get the pinned request and digest. For `isolate_guarded_failure`, verify both `capabilities.guarded_failure_isolation_v1` and `providers[id].supports_guarded_failure_isolation` via `GET /api/capabilities`. With `step_failure_isolation_v1`, inspect `isolation_steps` for eligible skills. Otherwise every selected provider must qualify. |
| `POST` | `/api/local-runs` | Submit `{ request, digest, key }`. Reuse the same key and payload on retry. A conflicting reuse returns `409`. |
| `GET` | `/api/local-runs` | List stacks and any warnings about unreadable completed records. |
| `GET` | `/api/local-runs?since=0` | Returns `{ revision, runs }`. Supply the last revision for subsequent checks. An unchanged revision returns `runs: null`. Use zero after reconnect. |
| `GET` | `/api/local-runs/{id}` | Get progress and results for one stack. A blocked guarded plan can return an [isolated_failure](../guarded-workflows.md) code. |
| `POST` | `/api/local-runs/{id}/{action}` | Send `pause`, `resume`, or `stop` with an empty body. |
| `GET` | `/api/run-summaries` | Returns `{ runs, next_cursor }` without definitions, goals, paths, step evidence or raw trigger payloads. |
| `GET` | `/api/runs` | Query `?status=&workspace_id=`; lists workflow runs. |
| `POST` | `/api/runs` | Starts a workflow run (`201 Created`, or `200 OK` on idempotent replay via `Idempotency-Key` header / `idempotency_key` body; supports `expected_scope` and `expected_definition_sha256`; `409` on mismatch, `422` if header and body keys disagree). Ordinary runs accept [`codex_fast_until` and `codex_standard_speed`](../guide/workflows.md#codex-workflow-speed). |
| `GET` | `/api/runs/{id}` | Returns `WorkflowRunDetail` (including `open_gate` when awaiting decision). |
| `GET` | `/api/runs/{id}/artifacts/{*rel_path}` | Streams raw artifact bytes with inferred `Content-Type` (strictly confined to `run_dir`). |
| `POST` | `/api/runs/{id}/gates/{gate_id}` | Body `{ gate_revision, action, note?, choice?, drafts?, items? }` (`409 gate_conflict`, `422 invalid_gate_answer`). |
| `POST` | `/api/runs/{id}/abort` | Optional `{ note? }`; cancels active step/run, runs `[on_failure]`, cleans `on_finish` worktree. |
| `POST` | `/api/runs/{id}/resume` | Optional `{ confirm_unknown?: bool }`; resumes standalone `interrupted` or confirmed `unknown` runs. |
| `GET` | `/api/gates` | Query `?status=open` (optional); lists all open `OpenGateEnvelope[]`. |
| `GET` | `/api/worker-offer` | Read trigger availability, independent of schedule and provider readiness. |
| `PUT` | `/api/worker-offer` | Set `{"until":<Unix seconds>}` or close with `{"until":null}`. |
| `GET` | `/api/triggers` | Lists inline and standalone triggers, redacted `poll_v1`, `last_upstream_at`, per-workflow `window_counts`, active keys and pending lease returns. Read the trigger detail for the saved command. |
| `GET` | `/api/triggers/{trigger_id}` | Returns trigger config, source, `is_inline`, and `raw_toml`. |
| `PUT` | `/api/triggers/{trigger_id}` | Creates/updates a standalone trigger (`409 inline_trigger` if defined inline in a workflow). |
| `DELETE` | `/api/triggers/{trigger_id}` | Deletes a standalone trigger (`409 inline_trigger` if inline). |
| `POST` | `/api/triggers/{trigger_id}/tick` | Immediately runs a trigger tick and returns `TriggerTickOutcome`. |

### Lending a temporary worker

Dedicated daemons can set `COCKPIT_WORKER_OFFER=manual` in the service environment.
On macOS use `ac` to require AC power too. An unsupported value or unreadable power
source blocks polling. Omit this variable to retain normal, unrestricted operation.
Use a dedicated data directory and configure only trusted triggers on this host.

Check `worker_offer_v1` for API support and `worker_offer_managed` for host opt-in.
An opted-in daemon advertises `can_dispatch=false`. Direct workflow and local stack
submissions return `403 trigger_only`. This controls new workflow admission only.
Chat sessions, previously accepted runs, resume and gate actions remain available
to authenticated clients. Keep the daemon token private.

The offer starts closed on every daemon launch. Supply an absolute expiry in the
next 24 hours. The two endpoints return `{managed, until, accepting, reason}`.
Reasons are `unmanaged`, `closed`, `expired`, `power`, `busy` and `open`. Only
managed hosts accept updates. Ordinary hosts return `409 unmanaged` on PUT.

All trigger IDs share one slot. An active poll or a running, undecided or unknown
workflow occupies it. Scheduled and manual ticks check availability before polling
and before admission. The script receives `COCKPIT_WORKER_OFFER_UNTIL` in Unix seconds.
Use `claim_v1` and a return hook for external leases. Closing an offer or changing
its deadline invalidates pending polls. A late lease is returned using the existing
handback protocol. Already accepted work keeps running. Check active runs before
putting the host to sleep.

### Assigning workflow providers

Check `capabilities.provider_roles_v1` on `GET /api/capabilities` before dispatch.
The `steps` in `GET /api/workflows` include `provider_role` where declared.
A `POST /api/runs` body or a script event can supply a top-level
`"provider_roles": {"builder":"codex","reviewer":"gemini"}` map.
Only assigned steps use the selected provider's model for their tier.
See [provider roles](../guide/workflows.md) for validation and examples.

Preserve the map on retries. Reusing a run's idempotency key with a different
assignment returns HTTP 409. The run stores the requested map in `run.json`
and the resolved step providers and models in `definition_json`.
The approval hash always covers the original workflow, including role declarations.

### Finding one workflow run

Use `GET /api/run-summaries?idempotency_key=…` for a dispatch retry or
`GET /api/run-summaries?dedupe_key=example%3Aitem&attempt_id=…` for a leased attempt.
The latter matches the exact trigger key and the string `run_id` in the trigger payload.
Both modes return zero or one row. Ambiguous matches return HTTP 409, and mixing
exact lookup with pagination or extra filters returns HTTP 400.
Fetch `GET /api/runs/{id}` before acting on a selected run.

For history, use any of `active=true`, `workflow_id`, `workspace_id`, `dedupe_key` and
`limit` (1–100, default 50). Active includes interrupted and unknown runs.
Pass a URL-encoded `next_cursor` as `cursor` with the same filters to continue.
Rows sort by update time, creation time and ID, newest first.
A run's `revision` advances on run or step updates even within a single second.
After reconnect or stream lag, reconcile a fresh snapshot by ID and revision.

---

## 3. Server-Sent Events (`GET /api/events`)

Connect with `Authorization: Bearer <token>` and `Accept: text/event-stream`. `cockpitd` maintains a 512-event broadcast buffer and emits `: keepalive` comments every 15 seconds.

| SSE Event Name | Payload |
| --- | --- |
| `turn_event` | `{ session_id, message_id, event }` where `event` is `session_bound`, `text_delta`, `reasoning_delta`, `tool_call_start`, `tool_call_result`, `usage_report`, `warning`, `turn_complete`, or `turn_error`. |
| `workflow_event` | `session_created`, `step_turn_started`, `run_updated`, `gate_awaiting_decision`, or `check_completed`. |
| `resync_required` | `{ "skipped": <count> }` — emitted after 512 buffered events are missed or when a background provider refresh finishes. A refresh uses a zero skipped count. Fetch a compact bootstrap to read cached observations without launching more checks. |

---

## 4. Webhooks (`[[daemon.webhooks]]`)

Configure one or more webhook endpoints in `config.toml`:

```toml
[[daemon.webhooks]]
url = "http://127.0.0.1:8787/hooks/cockpit"
events = ["run_started", "gate_waiting", "run_finished"]
secret_env = "COCKPIT_WEBHOOK_SECRET"       # Optional
timeout_secs = 5                            # Default: 5 (min 1)
```

### Request Headers & Delivery Guarantees
- `Content-Type: application/json`
- `X-Cockpit-Event: run_started | gate_waiting | run_finished`
- `X-Cockpit-Webhook-Secret: <value>` (sent only when `secret_env` resolves to a non-empty environment variable; plain shared-secret header, not HMAC).
- **Retries**: Delivered asynchronously with up to **3 total attempts** (`250 ms` and `750 ms` backoff) on `5xx` or network/timeout errors. `2xx` succeeds immediately; `4xx` responses are logged to stderr and not retried.

### Event Payloads

**`run_started`** is opt-in. Add it explicitly to `events` to receive launch notifications. An empty filter preserves existing subscriptions and omits this event. The daemon emits it when a running workflow has no recorded steps yet. `triggered` indicates that a trigger deduplication key is present. Fetch `GET /api/runs/{id}` on the sending host to verify identity and status. Allow for replay and delayed delivery.

```json
{
  "event": "run_started",
  "timestamp": "2026-12-15T21:00:00Z",
  "run_id": "019...",
  "workflow_id": "plan-build-verify",
  "triggered": true
}
```

**`gate_waiting`**
```json
{
  "event": "gate_waiting",
  "timestamp": "2026-12-15T21:00:00Z",
  "run_id": "019...",
  "workflow_id": "plan-build-verify",
  "workflow_title": "Plan, Build & Verify",
  "workspace_id": "019...",
  "gate": {
    "gate_id": "approve_plan",
    "gate_revision": 1,
    "run_id": "019...",
    "workflow": { "id": "plan-build-verify", "title": "Plan, Build & Verify" },
    "workspace": { "id": "019...", "name": "cockpit" },
    "form": "approve",
    "title": "Approve plan",
    "summary": "...",
    "is_escalation": false,
    "can_revise": true,
    "answer": { "method": "POST", "path": "/api/runs/019.../gates/approve_plan" }
  }
}
```
*(Form-specific arrays such as `options`, `drafts`, `choices`, `items`, `links`, and `images` are included when non-empty.)*

**`run_finished`** (emitted once per run on `completed` or `aborted`):
```json
{
  "event": "run_finished",
  "timestamp": "2026-12-15T21:05:00Z",
  "run_id": "019...",
  "workflow_id": "plan-build-verify",
  "workflow_title": "Plan, Build & Verify",
  "workspace_id": "019...",
  "status": "completed",
  "completed_at": "2026-12-15T21:05:00Z"
}
```
