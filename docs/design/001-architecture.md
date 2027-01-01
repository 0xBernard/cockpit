# Cockpit — Architecture Design (001)

- **Status:** Ratified by the project owner 2026-11-25 ("looks good, we'll tweak as I use it"). Open items tracked in-section; revisit via PR.
- **Date:** 2026-11-25
- **Audience:** Project owner (review/decisions), Codex CLI (implementation)
- **Thesis:** A Tauri v2 desktop shell over a pure-Rust `cockpit-core` engine that fronts sanctioned AI CLIs and OpenAI-compatible HTTP endpoints behind one `Backend` trait, backed by local SQLite state, append-mostly workspace memory, and an embedded local MCP server so any driver model can invoke other models as inline tool calls.

---

## 1. Stack Recommendation

**Choice:** **Tauri v2 (Rust backend) + Svelte 5 / SvelteKit static frontend (TypeScript, Tailwind CSS).**

### Workspace Layout (Logical Modules)
- `crates/cockpit-core`: Pure Rust library (`tokio`, `rusqlite`, `reqwest`, `serde`, `axum`). Owns `Backend` trait, adapters, SQLite persistence, context assembly, embedded subagent MCP broker, and usage ledger. Zero UI dependency; fully testable via `cargo test`.
- `src-tauri/`: Thin desktop shell bridging `cockpit-core` to the frontend via typed Tauri IPC commands and push events (`cockpit://turn-event`, `cockpit://subagent-event`).
- `ui/`: Svelte 5 SPA (`@sveltejs/adapter-static`) compiled into static assets bundled inside the Tauri binary.

### Rationale vs Alternatives
| Option | Verdict | Reason |
|---|---|---|
| **Tauri v2** | **Selected** | Single Rust binary, native OS WebView, low idle RAM, no bundled Node/Chromium runtime, direct `tokio` control over CLI subprocess pipes, SQLite, and loopback MCP server. |
| Electron | Rejected | ~150MB+ Chromium+Node footprint; forces JS/TS process management or awkward Rust N-API bridge. |
| Pure Rust UI (Iced, egui, GPUI) | Rejected | Chat UX demands mature Markdown, syntax highlighting, tables, text selection/copy, drag-and-drop, and virtualized scrolling. Building browser-grade rich text in Iced/egui burns weeks; GPUI lacks stable external packaging. |
| **Svelte 5** (over React/Solid) | **Selected** | Directly mirrors `llama-ui` (SvelteKit) patterns; fine-grained rune reactivity (`$state`/`$derived`) handles high-frequency token streaming cleanly with minimal bundle size. |

- `VERIFY:` Target desktop OS and display stack (Linux WebKitGTK `libwebkit2gtk-4.1` availability, Wayland/NVIDIA DMABUF quirks, macOS WKWebView if applicable).

---

## 2. Backend Adapter Architecture

Every CLI and HTTP backend implements one internal `Backend` trait registered in `BackendRegistry` and keyed by `provider_id`.

### Capabilities Descriptor (`BackendCapabilities`)
- `supports_resume`: provider maintains resumable session ID
- `supports_streaming`: incremental text/reasoning deltas
- `supports_native_tools`: backend executes its own workspace tools (CLIs = true, bare HTTP = false)
- `supports_mcp_injection`: accepts per-session MCP server binding
- `supports_attachments`: image/file input support
- `supports_tool_disable`: can suppress workspace tools in Chat mode
- `usage_granularity`: `ExactTokens` | `EstimatedOnly` | `None`

### `Backend` Trait Shape
- `id() -> ProviderId`
- `capabilities() -> BackendCapabilities`
- `health_check() -> Result<BackendHealth>` (binary/endpoint reachable, auth status, version)
- `list_models() -> Result<Vec<ModelSpec>>` (`provider_id`, `model_id`, `display_name`, `context_window?`, `supports_reasoning?`)
- `send_turn(req: TurnRequest) -> Result<TurnHandle>`
- `close_session(provider_session_id: &str) -> Result<()>` (optional cleanup for warm processes)

**`TurnRequest` fields:** `session_id`, `provider_session_id?`, `model_id`, `mode` (`Chat` | `Work`), `workspace_root?`, `seed_prefix?` (only on new binding or stateless HTTP), `context_delta?` (per-turn appended delta), `user_text`, `attachments[]`, `mcp_binding?` (loopback URL + bearer token for CLI drivers), `tools[]` (JSON schemas for stateless HTTP drivers), `reasoning_effort?`.

**`TurnHandle`:** async stream `Receiver<TurnEvent>` + `cancel()` (SIGINT -> grace timeout -> SIGTERM/SIGKILL on process group for subprocesses; HTTP request abort for APIs). All CLI subprocesses run with `kill_on_drop` / process-group cleanup so app exit or cancellation leaves zero orphan processes.

### Normalized `TurnEvent` Stream
| Event | Payload | Purpose |
|---|---|---|
| `SessionBound` | `provider_session_id` | Captured once; saved to `session_bindings` for resume |
| `TextDelta` | `text` | Streamed assistant Markdown |
| `ReasoningDelta` | `text` | Streamed thinking/reasoning block |
| `ToolCallStart` | `call_id`, `name`, `args_json`, `is_subagent` | Inline tool/subagent card |
| `ToolCallResult` | `call_id`, `output`, `is_error`, `duration_ms` | Updates tool card |
| `UsageReport` | `input?`, `output?`, `cache_read?`, `cache_write?`, `reasoning?`, `raw_json?` | Persisted to `usage_events` |
| `Warning` | `code`, `message` | Non-fatal notices (e.g. stale resume fallback) |
| `TurnComplete` / `TurnError` | `stop_reason` / `code`, `message`, `retryable` | Terminal stream event |

### Initial Adapter Mapping
1. **`CodexCliAdapter`** (`/opt/node-v22/bin/codex`, `codex-cli 0.163.0` observed):
   - New turn: `codex exec --json -m <model> -C <dir> -` (prompt on stdin).
   - Resume: `codex exec resume <provider_session_id> - --json -m <model>`.
   - Work sandbox: `-s workspace-write` (or user config); Chat: `--ephemeral --skip-git-repo-check -s read-only` in empty scratch `cwd`.
   - MCP injection: `-c mcp_servers.cockpit=...` inline TOML override.
   - Note: `codex app-server --stdio` exists (`[experimental]`); defer until stable, use `codex exec --json` first.
   - `VERIFY:` exact JSONL event schema from `codex exec --json` (thread/session UUID field, streaming deltas vs completed items, usage/cache fields, tool events); whether `codex exec resume` inherits sandbox/cwd or needs `-c` overrides; exact `-c mcp_servers.*` TOML syntax; how to fully disable Codex built-in tools in Chat mode; how Codex enumerates available models (`codex` has no `models` subcommand in `--help`).
2. **`OpenCodeCliAdapter`** (`~/.opencode/bin/opencode`, `v2.2.6` observed):
   - Turn: `opencode run --format json -m <provider/model#variant> [-s <provider_session_id>] [-f <file>] [--thinking] [--auto]`.
   - Model catalog: `opencode models` (surfaces GLM, DeepSeek, K3.1 Pro).
   - Persistent option: `opencode serve --stdio` / `--port` or `opencode acp` if per-turn startup latency is noticeable.
   - `VERIFY:` exact JSON stream schema of `opencode run --format json` (incremental vs final JSON, session ID field, usage fields); prompt passing for large/multiline input (stdin vs arg); working-dir behavior (`cwd` vs flag); ephemeral MCP registration without editing global config; tool-disabling mechanism for Chat mode.
3. **`AgyCliAdapter`** (`agy`, Antigravity CLI):
   - Turn: `agy -p --output-format stream-json --model <model> [--effort <lvl>] [--conversation <id>]` (Phase 1); upgradeable to warm pipe via `--input-format stream-json --output-format stream-json` or `agy acp --stdio`.
   - Model catalog: `agy models`. Session-only config override: `--settings <json-or-file>`.
   - `VERIFY:` exact NDJSON schemas for `agy --output-format stream-json` and `--input-format stream-json` (conversation ID, text/reasoning deltas, tool events, token/cache usage); workspace root selection (process `cwd` vs `--add-dir`); accepted `--settings` keys for ephemeral MCP servers and Chat-mode tool suppression; whether `--disable-slash-commands` should always be passed.
4. **`OpenAiCompatHttpAdapter`** (Ollama local + Ollama keyed endpoints + generic OpenAI-compatible endpoints):
   - Streaming `POST <base_url>/v1/chat/completions` with `stream: true`, `stream_options.include_usage = true`, and `tools[]` when enabled.
   - Tool loop: `send_turn` loops in-process while `finish_reason == "tool_calls"`, executing tool calls via `SubagentBroker` (or Phase 4 local tools), emitting `ToolCallStart`/`ToolCallResult`/`UsageReport` per round, and sending tool results back in the next request.
   - Model catalog: `GET <base_url>/v1/models` (fallback `GET /api/tags` when `flavor = "ollama"`).
   - Auth: optional bearer token read from OS keychain or named env var (`api_key_env`); never persisted in SQLite.
   - `VERIFY:` base URL, auth header, model IDs, and usage payload for the project owner's "ollama keyed usage" endpoint; whether local Ollama populates `usage` in `/v1/chat/completions` SSE chunks on the installed version.

---

## 3. Session & Persistence Model

**Storage:** Local SQLite in Tauri `app_data_dir()` (`cockpit.db`), WAL mode, `foreign_keys = ON`, versioned migrations in `cockpit-core`. Non-secret provider config lives in `~/.config/cockpit/config.toml`; secrets live in OS keychain or env vars.

### Driver Persistence & Prompt Cache Strategy
Provider prompt caches only hit when the conversation prefix stays **byte-identical**. Cockpit therefore separates a user-facing **Session** from per-backend **Session Bindings**:
- **Same model, next turn:** Resume `session_bindings.provider_session_id` and send *only* the new user turn (+ append-only delta if workspace/memory changed). Native CLI history is untouched -> **prompt cache hits**.
- **Switch from model A -> model B mid-conversation:**
  - If B has no binding in this session: start a new B binding seeded with Tier 1 workspace context + a single canonical transcript/digest of messages `1..N`, then store `last_synced_msg_seq = N`.
  - If B already has a warm binding (user switched A -> B -> A): resume A's `provider_session_id` and prepend a single `<handoff_delta>` containing only messages `(last_synced_msg_seq + 1)..N` before the new user prompt. A's earlier prefix stays intact -> **A's cache stays valid** (within provider TTL).
- **Stateless HTTP backends (Ollama / direct API):** Reconstruct the exact message sequence from `messages` ordered by `seq`, never mutating prior rows, appending deltas at the tail so KV/prefix cache hits.
- **Stale/expired provider session:** If a CLI returns session-not-found on resume, mark the old binding `invalidated_at`, emit `Warning`, and transparently create a fresh binding seeded from SQLite history.

### SQLite Schema Sketch
| Table | Key Columns | Notes |
|---|---|---|
| `workspaces` | `id`, `name`, `root_path` (UNIQUE), `memory_rel_path`, `default_provider`, `default_model`, `created_at`, `last_opened_at` | Project roots for Work mode |
| `sessions` | `id` (UUIDv7), `workspace_id?`, `mode` (`chat`\|`work`), `title`, `active_provider`, `active_model`, `status`, `created_at`, `updated_at` | User-visible conversations |
| `session_bindings` | `id`, `session_id`, `provider_id`, `transport_kind`, `model_id`, `provider_session_id`, `last_synced_msg_seq`, `memory_sha256`, `created_at`, `last_used_at`, `invalidated_at?` | Unique active `(session_id, provider_id, transport_kind, model_id)` |
| `messages` | `id`, `session_id`, `seq`, `role` (`user`\|`assistant`\|`handoff`), `provider_id?`, `model_id?`, `content_md`, `reasoning_md?`, `attachments_json`, `stop_reason?`, `created_at` | Canonical ordered transcript |
| `tool_invocations` | `id`, `session_id`, `message_id`, `parent_invocation_id?`, `call_id`, `tool_name`, `is_subagent`, `target_provider?`, `target_model?`, `target_provider_session_id?`, `args_json`, `result_text`, `is_error`, `started_at`, `ended_at`, `duration_ms` | Captures both CLI tools and subagents |
| `usage_events` | `id`, `session_id`, `message_id?`, `tool_invocation_id?`, `workspace_id?`, `provider_id`, `model_id`, `role_kind` (`driver`\|`subagent`), `mode`, `input_tokens?`, `output_tokens?`, `cache_read_tokens?`, `cache_write_tokens?`, `reasoning_tokens?`, `latency_ms`, `usage_source`, `raw_usage_json?`, `created_at` | Nullable token cols; never fake `0` |

**Key indexes:** `messages(session_id, seq)`, `session_bindings(session_id, provider_id, transport_kind, model_id)` (partial unique where `invalidated_at IS NULL`), `tool_invocations(session_id, message_id)`, `usage_events(created_at, provider_id, model_id)`.

### Attachments Persistence
- Workspace file references store relative paths (re-read at send time); dropped/uploaded files and images are content-addressed in `<app_data_dir>/attachments/<sha256>` and referenced by `messages.attachments_json`.
- Adapters map attachments to CLI flags (`codex -i`, `opencode -f`, or path references) or base64 content parts for HTTP vision models; UI blocks unsupported attachment kinds with an inline warning when the active model lacks support.

---

## 4. Context Assembly & Shared Memory

### On-Disk Memory Layout
Default location per workspace: `<workspace_root>/.cockpit/` (plain Markdown, readable by humans and every CLI):
- `.cockpit/project.md` — stable project summary, architecture invariants, build/test commands (rarely edited).
- `.cockpit/memory.md` — append-oriented shared working log (decisions, current goals, gotchas, open tasks) shared across all models.
- `.cockpit/notes/*.md` — optional long-form notes loaded on demand, not auto-inlined.
- Fallback discovery: if `.cockpit/project.md` does not exist, Cockpit reads repo instruction files (`AGENTS.md`, `README.md` truncated) read-only.

### Append-Mostly Assembly Pipeline (Work Mode)
- **Invariant:** Never put volatile data (timestamps, live `git status`, changing diffs) into the initial system seed; prefix mutation breaks prompt caching.
- **Tier 1 — Immutable Session Seed (injected ONCE at binding creation):**
  1. Cockpit instructions (Work mode, `.cockpit/memory.md` convention, `delegate_subagent` usage rules).
  2. Snapshot of `.cockpit/project.md` + `.cockpit/memory.md` (SHA-256 saved to `session_bindings.memory_sha256`).
  3. Workspace root path + bounded top-level tree (depth <= 2, capped).
- **Tier 2 — Per-Turn Append Delta (prefixed to the new user message ONLY when changed):**
  - Emits `<cockpit_context_delta>` containing only diffs since `last_synced_msg_seq`:
    - Changed `git branch` / `git status --porcelain` summary (capped at e.g. 50 lines; omitted if unchanged).
    - Updated `.cockpit/project.md` or `.cockpit/memory.md` diff if either file's SHA-256 changed on disk (edited by the project owner, another model, or a subagent); manual "Reset binding" UI button allows a clean Tier 1 re-seed if desired.
    - `<handoff_delta>` of any turns run on a different model since `last_synced_msg_seq`.
  - Because Tier 2 appends at the tail, all earlier turns keep an identical prefix.
- **Shared Memory Writes:** Models update `.cockpit/memory.md` via native file tools or Cockpit's `memory_append` MCP tool (file-locked append with `[YYYY-MM-DD][provider/model]` header). When `memory.md` exceeds a soft threshold (default 16 KB), UI shows a manual "Compact memory" button; Cockpit never silently rewrites history mid-session.

---

## 5. Subagent Model

The driver model must invoke other models as **inline tool calls** and receive results while its turn is still running.

### Broker Architecture
- `cockpit-core` hosts a loopback-only MCP server (`127.0.0.1:<ephemeral_port>`, per-session random bearer token) exposing:
  - `delegate_subagent` — run another provider/model via `BackendRegistry`
  - `list_available_models` — return currently healthy `provider/model` options
  - `memory_append` — locked append to `.cockpit/memory.md` (Work mode)
- **CLI drivers (`agy`, `codex`, `opencode`):** Cockpit registers this MCP server ephemerally on the driver session (`VERIFY:` exact per-CLI injection syntax). When the driver calls `delegate_subagent`, the CLI calls Cockpit's MCP server -> Cockpit executes the subagent -> streams live events to UI -> returns structured JSON as the MCP tool result -> driver continues seamlessly with its prompt cache intact.
- **HTTP/API drivers (`ollama`, future direct Gemini API):** Cockpit passes the identical JSON Schema in `tools[]` and dispatches directly to the in-process `SubagentBroker`.
- **Fallback (if any CLI blocks ephemeral MCP injection):** A tiny bundled CLI shim `cockpit-tool` calling the same local authenticated broker endpoint via the CLI's shell tool.

### `delegate_subagent` Tool Schema
- **Inputs:**
  - `provider` (string, required): e.g. `"codex"`, `"opencode"`, `"gemini"`, `"ollama"`
  - `model` (string, required): target model ID
  - `task` (string, required): self-contained prompt/instructions
  - `mode` (`"readonly"` | `"work"`, default `"readonly"`): whether subagent may modify workspace files
  - `include_memory` (bool, default `true`): seed with `.cockpit/project.md` + `.cockpit/memory.md`
  - `files` (string[], optional): workspace-relative paths to attach/highlight
  - `subagent_session_id` (string, optional): reuse prior subagent binding for follow-up
  - `timeout_secs` (int, optional, default `300`)
- **Output (JSON returned inline as tool result):**
  - `status` (`"ok"` | `"error"` | `"timeout"`), `subagent_invocation_id`, `subagent_session_id?`, `provider`, `model`, `duration_ms`
  - `output`: final text (capped at configurable limit, e.g. 32 KB; if truncated, includes full transcript path)
  - `files_modified`: workspace-relative paths changed (pre/post `git status` diff when `mode = "work"`)
  - `usage?`: token summary if reported

### What agy does natively (research: `docs/research/agy-swarm.md`, 2026-11-25)
- agy has three multi-agent mechanisms: (1) native tool-driven subagents (`define_subagent` / `invoke_subagent` / `manage_subagent` / `send_message`) with async wakeup and per-worker workspace isolation (`inherit` | `branch` clone | `share` worktree, including uncommitted changes since 1.5.5); (2) `/swarm` — a user-only, quota-heavy coordinator + shared append-only board (`board.jsonl` + `members.json`), worker `@mention` wakeups, `waiting` members park at zero token cost; (3) `run_workflow` Python orchestration.
- Print mode (`-p`) supports subagents out of the box; `subagent_info` events (`conversation_id`, `log_uri`, `workspace_uris`) stream in `stream-json`, so Cockpit can surface subagent state from an agy driver without any custom plumbing.
- **Decision:** Cockpit's own `delegate_subagent` broker stays the canonical cross-provider path (it is the only option for codex/opencode/ollama drivers). The same UI inspector renders both agy-native subagents (parsed from `subagent_info`) and broker-dispatched ones. `/swarm` is NOT adopted: user-invoked only, quota-heavy, Gemini-only; if the project owner ever wants it, it's a future opt-in, not part of the core loop.
- Useful borrow from agy: worktree/branch isolation for writing subagents. Phase 3+ should support `workspace: branch|share|inherit` on `delegate_subagent` instead of only a global write lock.

### Guardrails & UI Inspection
- **Recursion depth cap:** Default `max_depth = 1` (subagents do not receive `delegate_subagent`), preventing runaway loops.
- **Concurrency:** Multiple `readonly` subagents run in parallel (e.g., GLM + DeepSeek critiques); `work` subagents acquire a per-workspace write lock by default.
- **UI visibility (secondary):** Driver stream renders a compact collapsible tool card (`[provider/model] status · elapsed · tokens`); clicking opens the optional right-side **Subagent Inspector** showing live streaming tokens, tool calls, full prompt, and un-truncated output.

---

## 6. Chat vs Work Mode

| Dimension | Chat Mode | Work Mode |
|---|---|---|
| Workspace | None (`workspace_id = NULL`); CLI `cwd` = empty temp scratch dir | Bound to selected workspace `root_path` |
| Shared memory & git delta | Disabled (zero `.cockpit/` or repo reads) | Full Tier 1 seed + Tier 2 append-mostly deltas |
| Tools & sandbox | Bare model Q&A. HTTP: `tools = []`. CLIs: disable tools/MCP where supported + read-only sandbox + empty `cwd` | Full CLI workspace tools (per approval/sandbox policy) + Cockpit MCP (`delegate_subagent`, `memory_append`) |
| Subagents | Disabled by default | Enabled |
| HTTP backends (Ollama / API) | Direct streaming Q&A | Phase 1–3: context + `delegate_subagent`; Phase 4 optional minimal built-in file/shell toolset with approval |
| Mode transition | Upgrading Chat -> Work attaches a workspace and seeds Tier 1 on next turn | Switching Work -> Chat opens a clean new Chat session (never leaks repo state into Chat) |

- `VERIFY:` exact flags/settings to strictly suppress built-in filesystem/shell tools in `agy`, `codex`, and `opencode` during Chat mode (defense-in-depth beyond empty scratch `cwd`).

---

## 7. Usage Stats

### Recording (`usage_events`)
Every completed driver turn and subagent invocation writes one row capturing: `provider_id`, `model_id`, `workspace_id`, `session_id`, `role_kind` (`driver` | `subagent`), `mode`, `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, `reasoning_tokens`, `latency_ms`, `usage_source` (`exact` | `estimated` | `unavailable`), and `raw_usage_json`.
- Unknown token fields stay `NULL` (never coerced to `0`).
- **No fabricated pricing:** Most backends use flat subscriptions/OAuth or local inference; do not hardcode cost tables. (Optional user-entered rates can be added in `config.toml` later.)
- `VERIFY:` exact token and prompt-cache fields emitted by `codex exec --json`, `opencode run --format json` (and `opencode stats`), `agy --output-format stream-json`, and Ollama `/v1/chat/completions`.

### UI Surfacing
- **Session status strip:** active model, turn count, session `in / out / cached` tokens (with `~est` or `n/a` tag if non-exact), and prompt cache hit rate (`cache_read / (input + cache_read)` when available).
- **Per-message micro-footer:** `provider/model` pill, duration, token counts (hover for cache breakdown).
- **Usage Dashboard view:** filterable by window (`Today` | `7d` | `30d` | `All`), workspace, and `driver` vs `subagent`. Grouped `Provider -> Model` table (turns, subagent calls, input/output/cached tokens, cache-hit %, median latency) + daily activity bars + CSV/JSON export.

---

## 8. Gemini Path (`agy` Now -> Direct API Later)

- **Hard constraint:** Treat Google's third-party harness access as unconfirmed until proven. There is now a concrete draft implementation to plan against: pi PR #12614 (Google AI plan / Interactions API per-user quota). The full incorporation plan lives in [002-google-ai-plan.md](002-google-ai-plan.md); this section only tracks the adapter seam.
- **Config-level swap:** `"gemini"` is a logical provider slot in `~/.config/cockpit/config.toml` whose backing adapter is selected by `transport`:
  - **Today:** `providers.gemini`: `transport = "agy_cli"`, `binary = "agy"`, `default_effort = "high"` -> routes to `AgyCliAdapter` (uses existing `agy` login/subscription).
  - **After opening:** `providers.gemini`: `transport = "gemini_direct"` (or `"openai_compat"` if Google exposes an OpenAI-compatible surface), `base_url`, `auth_source` (`keychain` | `env`), `model_catalog` -> routes to a new `Backend` implementation with zero UI, schema, memory, or subagent broker changes.
- **Session continuity across swap:** `session_bindings` includes `transport_kind`. Changing `gemini` from `agy_cli` to `gemini_direct` leaves existing sessions readable and automatically triggers the §3 handoff-seed path on the next turn without losing history.
- `VERIFY:` (once announced by Google) exact launch date and harness terms, subscription OAuth/token flow, API wire protocol (native Gemini `streamGenerateContent` vs OpenAI-compatible vs harness protocol), prompt-caching mechanics (implicit vs explicit cache handles), and whether leaving `agy` requires Cockpit's own Work-mode file/shell tools for Gemini.

---

## 9. UI Layout (`llama-ui`-Inspired)

Three-pane collapsible layout, keyboard-first, dark/light theme:

1. **Left Sidebar (Collapsible — Workspaces & Conversations):**
   - Workspace filter/switcher (`All`, `<repo>`, `Chat Only`) + `+ New Work` / `+ New Chat`.
   - Searchable conversation list grouped by recency (`Today`, `Yesterday`, `7d`, `Older`) with mode badge, workspace tag, last model pill, and streaming indicator.
   - Footer nav: `Usage`, `Providers & Health`, `Settings`.
2. **Center Main Pane (Active Conversation):**
   - **Header:** Editable session title, `Chat | Work` mode badge/toggle, **Provider -> Model selector** (grouped popover modeled after opencode Go + `llama-ui`: providers as sections with health dots, models nested beneath, instant search filter, optional reasoning-effort picker), and Right Drawer toggles (`Subagents`, `Memory`).
   - **Message Stream:** Virtualized Markdown stream with syntax-highlighted code blocks + copy button, collapsible `Reasoning` blocks, inline collapsible `Tool / Subagent` cards, per-message `provider/model` badge (essential across mid-thread switches), and usage micro-footer.
   - **Composer:** Auto-growing input, file/image drag-and-drop & attachment chips (plus `@file` workspace picker in Work mode), streaming `Stop` button, and compact session status strip (active binding/cache hit % + token totals).
3. **Right Drawer (Collapsible, Tabbed — collapsed by default in Chat mode):**
   - **Subagents tab:** List of subagent invocations in the session; click to inspect live token stream, prompt, tool calls, modified files, and full output.
   - **Memory & Context tab:** View/edit `.cockpit/project.md` and `.cockpit/memory.md`, inspect current git status delta and warm `session_bindings` (`last_synced_msg_seq`, invalidate/reset button).
4. **Secondary Views (Full-pane swap or modal):**
   - **Usage Dashboard** (§7) and **Providers & Health** (CLI binary paths, Ollama base URL/key env, Gemini `transport` selector, one-click `health_check` and model refresh).

---

## 10. Phased Build Plan (for Codex CLI)

| Phase | Scope | Acceptance Criteria |
|---|---|---|
| **0: Spike & Skeleton** | Run live CLI probe (`agy`, `codex`, `opencode`, `ollama`) to resolve `VERIFY:` schemas and capture redacted JSONL fixtures in tests. Scaffold Cargo workspace (`cockpit-core`, `src-tauri`), Svelte 5 static UI, SQLite migrations, `config.toml` loader, and IPC streaming smoke test. | `cargo test` passes fixture parsers; Tauri desktop window launches with empty 3-pane shell; mock streaming event renders live in UI. |
| **1: Vertical Slice (Chat + Gemini `agy` & Codex)** | Implement `Backend` trait, `BackendRegistry`, `AgyCliAdapter`, `CodexCliAdapter`, SQLite persistence, grouped Provider -> Model selector, streaming Markdown + cancel, conversation list, and raw usage recording. | Multi-turn Chat works on both Gemini (`agy`) and Codex; app restart resumes `provider_session_id` (verified in DB/logs); usage rows persist accurately. |
| **2: Work Mode, Shared Memory, & Model Switching** | Add `workspaces`, `.cockpit/` memory reader/editor, Tier 1 seed + Tier 2 append-only delta assembler, Chat vs Work isolation, file/image attachments, and mid-conversation model switching (`last_synced_msg_seq` handoff). | Work session in a git repo switches Gemini -> Codex -> Gemini without re-explaining context; returning to Gemini resumes its prior `provider_session_id` with delta-only input. |
| **3: `opencode`, `ollama`, & Subagent Broker** | Implement `OpenCodeCliAdapter` and `OpenAiCompatHttpAdapter`. Build embedded loopback MCP server + `SubagentBroker` (`delegate_subagent`, `list_available_models`, `memory_append`), recursion cap, workspace write lock, inline subagent cards, and Subagent Inspector drawer. | Gemini or Codex driver delegates to `opencode` (GLM/DeepSeek) and receives inline tool result in the same turn; subagent usage logs under `role_kind='subagent'`; live output visible in inspector. |
| **4: Usage Dashboard & Daily-Driver Hardening** | Build Usage Dashboard (aggregates, cache-hit %, exports), Providers & Health screen, keyboard shortcuts, crash/timeout/stale-binding recovery, and optional minimal Work tools for HTTP backends. | All 4 backends pass health check; Usage Dashboard matches SQLite queries; mid-turn CLI kill recovers cleanly without corrupting session state. |
| **5: Direct Gemini Swap (Deferred)** | Triggered once the project owner's Google OAuth client is approved for the per-user-quota scope. Implement `GoogleAiPlanAdapter` per [002-google-ai-plan.md](002-google-ai-plan.md); swap via `providers.gemini.transport` in `config.toml`. | Existing Gemini sessions continue via handoff with zero schema or UI changes; plan-quota errors (daily limit, not-on-plan, kill switch) surface as first-class states. |

---

## 11. Open Questions for the project owner

1. ~~**Target desktop OS(es):**~~ **Answered 2026-11-25:** Windows is the project owner's desktop; Cockpit is Windows-first (Tauri v2 + WebView2). Linux/macOS untested.
2. ~~**Work-mode tool approvals:**~~ **Answered 2026-11-25:** Both, as a per-session toggle — manual approve and YOLO/auto-approve, standard approval UX. Delegate to each CLI's sandbox/approval policy under the hood rather than building bespoke prompts in v1.
3. ~~**`.cockpit/` memory location:**~~ **Decided 2026-11-25:** canonical memory lives in Cockpit app storage keyed by workspace root; repos stay untouched; export-to-repo is a possible later feature. (Project owner: "looks good, we'll tweak as I use it.")
4. **Ollama keyed usage:** Plain API key against the Ollama-hosted endpoint (same provider family as the agent box's ollama-cloud). Treat as OpenAI-compatible HTTP with bearer auth; no CLI. Open: whether Ollama models get built-in Work-mode file/shell tools (Phase 4) or stay Chat + subagent-only.
5. ~~**Mid-conversation model switch UX:**~~ **Answered 2026-11-25:** inline switching in the same thread via handoff delta (as designed).
6. ~~**Subagent defaults:**~~ **Answered 2026-11-25** (after Neon's agy swarm research — see `docs/research/agy-swarm.md`): `max_depth = 1`, `timeout_secs = 300`, parallel `readonly` subagents, serialized `work` subagents with per-workspace write lock, `work` subagents require explicit user confirmation. Rationale: mirrors agy's own shape (depth-1, worktree/branch isolation for writing workers) without cloning its quota-heavy coordinator swarm.
7. **Auth boundary:** **Answered 2026-11-25:** Yes — inherit CLI credentials; Cockpit never runs provider OAuth itself. Note: post-2026-12-02 Google opening, running our own system prompt/tooling through the Gemini surface likely becomes *more* efficient, which favors the direct-adapter path in §8.
