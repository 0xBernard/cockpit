# Configuration, Data Layout & Environment Variables

This reference covers Cockpit configuration, workspace environments, `COCKPIT_*` variables, storage paths and database migrations through schema version `16`.

---

## 1. Config File & Data Directory Paths

### Config File (`config.toml`)
- **Default path**: `<home>/.config/cockpit/config.toml` (where `<home>` is `%USERPROFILE%` on Windows, `$HOME` on macOS/Linux).
- **Override**: `cockpitd --config <FILE>`.
- Copy [`config.example.toml`](../../config.example.toml) as a starting point.
- Built-in provider defaults and model tiers are merged automatically when keys are omitted. Note that `cockpit-desktop` fails fast on malformed TOML rather than silently falling back to defaults.

### Data Directory (`<data_dir>`)
Resolved in this order:
1. `cockpitd --data-dir <DIR>` (daemon CLI flag)
2. `COCKPIT_DATA_DIR` environment variable (if set and non-empty)
3. Platform default:
   - **Windows**: `%APPDATA%\com.cockpit.desktop`
   - **macOS**: `~/Library/Application Support/com.cockpit.desktop`
   - **Linux**: `$XDG_DATA_HOME/com.cockpit.desktop` (fallback `~/.local/share/com.cockpit.desktop`)

### Files Inside `<data_dir>`
| Path | Purpose |
| --- | --- |
| `cockpit.db` (+ `-wal`, `-shm`) | SQLite WAL database (`PRAGMA user_version = 16`). |
| `code-index.sqlite3` (+ `-wal`, `-shm`) | Disposable cache of file paths, hashes, symbol names, imports and source locations for up to 16 workspace or worktree roots. |
| `cockpitd.lock` | Exclusive OS file lock held by the active `cockpitd` instance (`pid=<pid>`). |
| `daemon.json` | Atomic discovery file (`pid`, `base_url`, `version`, `started_at`); removed on graceful exit. |
| `daemon.token` | Auto-generated 64-hex CSPRNG Bearer token (mode `0600` on Unix) used unless overridden. |
| `runs/<run_id>/` | Per-run metadata (`run.json`, `trigger.json`), step attempt outputs, and `on_failure.log`. |
| `worktrees/` | Default root directory for session, workflow-run, and swarm Git worktrees. |
| `triggers/` | Ephemeral state files (`state-<id>-<uuid>.json`) created during trigger ticks and deleted afterward. |

### Additional OS-Specific Locations
- **Windows Cloud API credentials**: Windows Credential Manager (`CRED_TYPE_GENERIC`) under `com.cockpit.desktop/api/ollama-cloud` and `com.cockpit.desktop/api/opencode-go` (legacy migration path: `~/.config/cockpit/keys/<provider_id>.key`).
- **Global workflows & triggers**: `~/.config/cockpit/workflows/*.toml` and `~/.config/cockpit/workflows/triggers/*.toml`.
- **Global instructions**: `~/.config/cockpit/AGENTS.md` and `~/.config/cockpit/CLAUDE.md`.
- **User skills**: `~/.agents/skills/<skill-name>/SKILL.md`.

---

## 2. Complete `config.toml` Reference

### Top-Level Keys
```toml
skill_dirs = ["/path/to/extra/skills"] # Extra read-only SKILL.md roots (default: [])
```

### `[code_index]`

Restart the daemon after changing these settings. See [Exploring a codebase](../guide/providers.md#exploring-a-codebase) for tool examples and coverage limits.

| Key | Default | Behavior |
| --- | --- | --- |
| `enabled` | `true` | Enable local indexing, the `CodeIndex` tool and automatic hints for eligible Work turns. Set to `false` to disable all three. |
| `persist` | `true` | Save file-level metadata in the daemon data directory. Set to `false` for in-memory indexing only. |
| `background` | `true` | Warm opened workspaces and refresh up to four recently used roots approximately every ten seconds for five minutes after activation. Turn this off to scan on demand. |
| `auto_context` | `true` | Send matching names and relative locations with eligible API and OAuth requests. Set to `false` to require an explicit tool call. |
| `context_tokens` | `1000` | Estimated maximum hint size per request. Cockpit adapts the budget to the number of matches, up to 1,500 tokens. Zero turns hints off. |

Indexing runs locally without a model call. The daemon verifies content hashes on restart and periodically during use. It rebuilds cross-file links from the files visible to the current query. Workspace read permission must allow access. Session restrictions and ignore rules also apply to automatic hints.

The cache contains project identifiers and paths, so treat it as private. Disabling persistence stops future use of the cache. To clear existing data, stop Cockpit and remove `code-index.sqlite3` and its `-wal` and `-shm` companions from the data directory. The next scan can rebuild them. The conversation database stores per-turn index measurements separately. Explicit tool calls follow the usual conversation logging rules.

### `[consultation.<provider>]` and `[consultation."<provider>:<model>"]`
Optional adviser routing budget and cache-price ratio. An exact `"provider:model"` entry overrides the provider-level entry.

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `max_context_tokens` | `u64` | `24000` | Advisory context threshold before suggesting `compact`. |
| `cached_input_ratio` | `f64` | *(none)* | Cached input token price / regular input token price (`0.0..=1.0`). Enables cost-equivalent compact comparison. |

### `[providers.<id>]` & `[providers.<id>.tiers]`
Built-in provider IDs are `gemini`, `codex`, `opencode`, `ollama`, `claude`, and (on Windows) `chatgpt`, `ollama-cloud`, and `opencode-go`. Custom IDs can be added freely.

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `enabled` | `bool` | `true` (`false` for built-in `claude`) | Enable or disable the provider. |
| `transport` | `string` | *required* | One of `agy_acp`, `agy_cli`, `codex_cli`, `claude_cli`, `opencode_cli`, `openai_compat`. |
| `display_name` | `string` | derived from ID | UI label override. |
| `binary` | `path` | built-in default | Executable name or path for CLI transports. |
| `base_url` | `string` | — | OpenAI-compatible HTTP base URL (e.g., `http://localhost:11434/v1`). |
| `api_key_env` | `string` | — | Environment variable name holding the Bearer API key. |
| `api_key_file` | `string` | — | Absolute path to a file containing the API key (takes precedence over `api_key_env`). |
| `auth_source` | `string` | — | Optional metadata included in consultation profile hashing. |
| `default_effort` | `string` | per built-in | Default reasoning effort (`low`, `medium`, `high`, `xhigh`). |
| `permission_mode` | `string` | — | `claude_cli` only: e.g., `"acceptEdits"`, `"dontAsk"`, `"bypassPermissions"`. |
| `allowed_tools` | `string[]` | `[]` | `claude_cli` only: explicit allowed tool list. |
| `model_catalog` | `string[]` | `[]` | Static/fallback model IDs. |
| `billing_mode` | `string` | inferred | `"subscription"`, `"payg"`, or `"local"`. |
| `credits_balance_usd` | `f64` | — | Optional manual starting credit balance for PAYG display. |
| `input_price_per_mtok` | `f64` | — | USD per 1M input tokens for spend/run cost estimation. |
| `output_price_per_mtok` | `f64` | — | USD per 1M output tokens for spend/run cost estimation. |
| `tiers.heavy` | `string` | per built-in | Model ID used by workflow steps with `tier = "heavy"`. |
| `tiers.medium` | `string` | per built-in | Model ID used by workflow steps with `tier = "medium"`. |
| `tiers.light` | `string` | per built-in | Model ID used by workflow steps with `tier = "light"`. |

### `[daemon]` & `[[daemon.webhooks]]`

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `local_run_capacity` | `integer` | `2` | Maximum number of repositories running local stacks concurrently. Set to `0` to pause new starts. |
| `bind` | `string` | `"127.0.0.1:7420"` | TCP bind address for `cockpitd` (overridden by `--bind`). |
| `persist_on_close` | `bool` | `false` | Keep an auto-spawned local `cockpitd` running after closing `cockpit-desktop`. |
| `auth_token_env` | `string` | — | Env var name for `cockpitd` Bearer token (highest precedence). |
| `auth_token_file` | `string` | — | File path for `cockpitd` Bearer token (2nd precedence; fallback `<data_dir>/daemon.token`). |
| `remote_url` | `string` | — | Attach `cockpit-desktop` to a remote daemon (`https://...` or loopback `http://127.0.0.1` / `localhost`; no creds/path/query/fragment). |
| `remote_token_env` | `string` | — | Env var name for remote daemon token (checked before `remote_token_file`). |
| `remote_token_file` | `string` | — | File path containing the remote daemon token. |
| `webhooks[].url` | `string` | *required* | Destination URL for POST notifications. |
| `webhooks[].events` | `string[]` | `[]` | An empty list includes gate and finish events. Add `"run_started"` explicitly to opt in to launch notifications, alongside `"gate_waiting"` and `"run_finished"` as needed. |
| `webhooks[].secret_env` | `string` | — | Env var name sent verbatim in `X-Cockpit-Webhook-Secret`. |
| `webhooks[].timeout_secs` | `u64` | `5` | Per-attempt HTTP timeout (minimum `1` s). |

### `[worktrees]`

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `root_dir` | `path` | `<data_dir>/worktrees` | Root folder for worktrees (supports `~/` expansion; must lie outside target Git repos). |
| `branch_prefix` | `string` | `"cockpit"` | Prefix for session (`<prefix>/session/...`) and run (`<prefix>/run/...`) branches. |
| `default_cleanup` | `string` | `"on_finish"` | `"on_finish"`, `"ttl"`, or `"keep"`. |
| `default_ttl_hours` | `u64` | `24` | Retention period when `cleanup = "ttl"`. |
| `reaper_interval_mins` | `u64` | `15` | Background reaper cadence in `cockpitd` (minimum `1` min). |

### `[workspace_defaults.env]` & `[workspaces.<key>]`
Useful for sharing build caches (like `CARGO_TARGET_DIR` or `SCCACHE_DIR`) across concurrent worktrees:

```toml
[workspace_defaults.env]
CARGO_TARGET_DIR = "${COCKPIT_DATA_DIR}/shared-target"
SCCACHE_DIR = "~/.cache/sccache"

[workspaces.cockpit]
# Optional explicit root_path match:
# root_path = "/home/user/repos/cockpit"
[workspaces.cockpit.env]
RUST_LOG = "info"
```

- **Precedence (lowest → highest)**: `[workspace_defaults.env]` → `[workspaces.<key>.env]` (exact match on workspace `id`, canonical `root_path`, or path-like key overrides match on workspace `name`) → per-workspace `env` stored in SQLite.
- **Validation**: Rejects empty keys, keys with `=`, `\0`, or whitespace, values with `\0`, and any key starting with `COCKPIT_` (case-insensitive).
- **Safe Literal Expansion** (no shell evaluation, no arbitrary host env expansion):
  - Leading `~`, `~/`, `~\` → user home directory
  - `${COCKPIT_DATA_DIR}` → active `<data_dir>`
  - `${WORKSPACE_ROOT}` → effective execution root (active worktree path, else repository root)
  - `${BASE_REPO_ROOT}` → workspace repository root

---

## 3. Environment Variables Reference

### User / Launcher Input Variables
| Variable | Consumed By | Purpose |
| --- | --- | --- |
| `COCKPIT_DATA_DIR` | `cockpit-core`, `cockpitd`, `cockpit-desktop`, `consult.mjs` | Overrides the default data directory. |
| `COCKPIT_REMOTE_URL` | `cockpit-desktop` | Forces fail-closed remote daemon mode (never falls back to spawning a local daemon); reads token from `COCKPIT_REMOTE_TOKEN`. |
| `COCKPIT_REMOTE_TOKEN` | `cockpit-desktop` | Bearer token used with `COCKPIT_REMOTE_URL` (set automatically by `Connect-Cockpit.ps1`). |
| `COCKPIT_REMOTE_LABEL` | `cockpit-desktop` | Display label shown in the **Remote · `<label>`** bar. |
| `COCKPIT_DAEMON_TOKEN` | `consult.mjs` *(and optional `daemon.auth_token_env`)* | Overrides `daemon.token` when calling local `cockpitd`. |
| `COCKPIT_DRIVER_SESSION_ID` | `consult.mjs` | Links MCP/CLI consultations to the active driver session and Board. |
| `COCKPIT_CONSULT` | `consult.mjs` | When truthy, hides `consult_models` and blocks nested consultations. |
| `COCKPIT_THREAD`, `COCKPIT_AGENT`, `COCKPIT_SESSION_POLICY`, `COCKPIT_PREVIEW` | `consult.mjs --ask` | Controls thread token, adviser role, policy, and preview mode (`1`) in standalone CLI mode. |
| `VITE_COCKPITD_URL`, `VITE_COCKPITD_TOKEN` | UI dev server (`ui/`) | Attaches the Vite browser dev build directly to a running `cockpitd`. |

### Runtime-Injected Reserved Variables (Read-Only Inside Child Processes)
- **Interactive CLI turns**: `COCKPIT_DRIVER_SESSION_ID` (`codex_cli`, `opencode_cli`, `claude_cli`), `COCKPIT_WORKSPACE_ROOT`, `COCKPIT_BASE_REPO_ROOT`, plus when a worktree is active: `COCKPIT_WORKTREE_PATH`, `COCKPIT_WORKTREE_BRANCH`, `COCKPIT_WORKTREE_BASE_REF`.
- **Consultations & Swarm Planning/Synthesis**: `COCKPIT_CONSULT=1`.
- **AGY Role MCP Relay (`cockpitd --role-mcp`)**: `COCKPIT_ROLE_PIPE`, `COCKPIT_ROLE_KEY`.
- **Workflow Steps (`skill`, `check`, `script`)**: `COCKPIT_RUN_ID`, `COCKPIT_STEP_ID`, `COCKPIT_ATTEMPT`, `COCKPIT_RUN_DIR`, `COCKPIT_OUT`, `COCKPIT_WORKSPACE_ROOT`, `COCKPIT_BASE_REPO_ROOT`, `COCKPIT_USER_GOAL`, and when present: `COCKPIT_TRIGGER_JSON`, `COCKPIT_RUN_META`.
- **Failure Hooks (`[on_failure]`, `[trigger.on_start_failure]`)**: adds `COCKPIT_WORKFLOW_ID`, `COCKPIT_FAILURE_STATUS` (`aborted` | `interrupted` | `start_failed`), `COCKPIT_FAILURE_REASON`, and optional `COCKPIT_FAILURE_STEP_ID`.
- **Trigger Scripts**: `COCKPIT_TRIGGER_ID`, `COCKPIT_WORKFLOW_ID`, `COCKPIT_WORKSPACE_ROOT`, `COCKPIT_BASE_REPO_ROOT`, `COCKPIT_TRIGGER_STATE_FILE`, `COCKPIT_AVAILABLE_WORKFLOWS`, `COCKPIT_EXHAUSTED_WORKFLOWS`, optional `COCKPIT_MISSING_WORKFLOWS`.

---

## 4. SQLite Database Schema & Migrations

`cockpit.db` runs in `WAL` journal mode with `foreign_keys = ON` and `busy_timeout = 5000`, using UUIDv7 primary keys and UTC RFC3339 timestamps. Current schema version is **`PRAGMA user_version = 16`**.

| Migration | Tables / Changes |
| --- | --- |
| `001_initial.sql` | `workspaces`, `sessions`, `session_bindings`, `messages`, `tool_invocations`, `usage_events` |
| `002_workflows.sql` | `workflow_runs`, `workflow_step_runs` |
| `003_daemon_gates.sql` | Adds `gate_revision`, `idempotency_key`, `reasoning_effort` |
| `004_workflow_primitives.sql` | Adds `unknown` status, `script`/`count` step kinds, typed gate payloads/answers, `run_dir`, `trigger_dedupe_key`, `side_effecting`, and `trigger_states` |
| `005_worktrees_and_workspace_env.sql` | Adds `workspaces.env_json` and worktree tracking columns on `sessions` and `workflow_runs` |
| `006_message_usage.sql` | Adds `usage_events_message` hydration index |
| `007_consultations.sql` | `consultation_turns` (adviser thread links + 256-sample cache forecast history) |
| `008_knowledge.sql` | `wiki_pages`, `recall_settings`, `board_roles`, `board_cards` |
| `009_collaboration.sql` | `branches`, `assignments`, `team_presets` |
| `010_board_artifacts.sql` | `board_artifacts`, `board_acp` (session-scoped Markdown snapshots & per-chat AGY role opt-in) |
| `011_board_plans.sql` | Adds `board_artifacts.version`, `board_versions` (with version triggers), and `board_tasks` |
| `012_local_runs.sql` | Adds `local_runs` for workflow stack requests, schedules, progress and recovery |
| `013_tool_approvals.sql` | Adds `tool_approvals` and role workspace access and permission settings |
| `014_orchestration_enhancements.sql` | Adds session overrides, continuation policies, milestones, delegations and budget tracking |
| `015_effort_and_tool_limits.sql` | Adds session reasoning effort |
| `016_code_index.sql` | Adds `code_index_turns` for selection status, size estimates and timing per assistant message |

### Upgrade & Backup Guidance
- Always run matching `cockpit-desktop` and `cockpitd` versions.
- Older binaries strictly refuse to open databases with a higher `user_version`. Back up `<data_dir>` while `cockpitd` is stopped before upgrading if you need to roll back later.

### Trusted workflow settings

These settings default to empty lists. Configure each independently on the host using the workspace ID, provider IDs and workflow IDs.

```toml
[workspaces."example-workspace-id"]
native_workflow_providers = ["codex", "claude"]
guarded_ci_files = [".github/workflows/test.yml"]
guarded_cli_workflows = ["document-change"]
```

On macOS, `guarded_cli_workflows` selects [Cockpit file tools for Claude and Codex CLI steps](../guarded-cli.md). Configure the absolute path to each trusted executable. The CLI receives no workspace environment variables.

Use native permissions only for trusted manual work and local stacks. The Codex CLI and Claude CLI adapters can run with their own sandbox or tool controls. They cannot promise Cockpit’s complete protected-path, Git, shell or network enforcement. Claude CLI also lacks an OS-level filesystem boundary. The adapter opt-in excludes Claude's bypass mode. The launcher shows the trusted providers and the stack preview explains the relevant limitations.

Native execution applies to the built-in supervised default. Selecting an explicit workflow, workspace or session profile, changing the default profile or applying session overrides takes precedence. Automatic triggers keep their existing permissions. Read-only steps still request the provider’s read-only mode. A plan gate requires a planner with read-only support, a pinned definition and an editable decision before implementation. The provider name has no special role.

Guarded CI permissions apply only to the listed files. Changes to CI can execute code on a future push. Grant only the files the workflow needs. The host grant, task scope, step permissions and additional protected-path rules must all permit the edit. Native provider permissions and guarded CI grants are independent.

### Optional review guard for triggered workflows

To let an external queue authorize model reviews across hosts and restarts, set `WORKFLOW_REVIEW_GUARD` in the host's `[workspace_defaults.env]` to the absolute path of a trusted executable outside the checkout. Restart the host. Workflow scripts see `COCKPIT_REVIEW_GUARD_VERSION=1` when configured. Workspace overrides cannot choose this executable or override its environment.

A triggered skill is a review when its output schema is `findings`, its ID is `review` or it uses the `review` skill. List additional review step IDs in `WORKFLOW_REVIEW_STEP_IDS`, separated by commas. The host timeout defaults to 40 seconds per call. Override it with a positive integer in `WORKFLOW_REVIEW_GUARD_TIMEOUT_SECS`. Each invocation, including a retry, calls the executable with one argument, `review-guard`, and a JSON object on stdin. The object contains the persisted `trigger`, `cockpit_run_id`, fresh `attempt_id` and `phase`.

- For `reserve`, return JSON with the matching `attempt_id` and action `allow` or `stop`. An optional string `context` is appended to the review prompt. Return action `skip` only for unrelated triggers.
- For `report`, the request also includes `findings`, or null if unavailable. Reply with the same attempt ID and action `continue` or `stop`.

The external policy owns the durable count and decision. A stop, timeout, nonzero exit or malformed authorization terminates the run without creating another gate or calling the generic failure hook. Validated findings from a stopped turn stay in the attempt directory as `review-report.json`. A successful response still goes through normal workflow checks. Untriggered workflows and hosts without this setting keep their existing behavior.

### Optional external task ID

Local stacks accept an `external_task_id`. Every child receives the same JSON trigger, for example `{"external_task_id":"ENG-42"}`. The ID is metadata. It grants no permissions, selects no provider and sets no review limit. Hosts with a review hook can use this reference and may return `skip` for unrelated tasks.

To require a task ID and a positive authorization for selected reviews, list the workflow IDs in `WORKFLOW_EXTERNAL_TASK_ID_REQUIRED` in the host defaults, separated by commas. For these reviews a missing ID, missing policy or `skip` response stops the review. Use the same ID on fresh attempts. The external service determines whether the task exists and tracks any cross-run limits. See [local stack requests](../local-runs.md#api).

Keep secrets out of workspace defaults. Only the host policy process should resolve credentials. With guarded failure isolation enabled, a confirmed policy stop returns `review_limit` and retains the worktree. Never retry a policy stop as a transport failure.
