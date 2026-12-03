# Task: Core Hardening, Sandbox Enforcement & UI Cleanup (Pre-Slice 1/2)

- **Date:** 2026-12-03
- **Author:** Mitchell / Antigravity
- **Status:** Implemented (Prerequisite hardening before Slice 1 [`claude-cli-adapter.md`](claude-cli-adapter.md) and Slice 2 [`cockpitd-daemon-and-http-api.md`](cockpitd-daemon-and-http-api.md))
- **Repo:** root of `cockpit`

---

## Goal

Fix concrete security, process-lifecycle, database-performance, and UI-honesty defects discovered in `cockpit-core` and `ui/` before building `claude_cli` (Slice 1) and extracting `cockpitd` (Slice 2):

1. Enforce `SandboxPolicy::ReadOnly` in `agy_acp` and expose read-only sandbox support honestly via `BackendCapabilities`.
2. Prevent orphaned CLI subprocesses on Windows cancel/drop by sharing `kill_process_tree` across `spawn_streaming_cli` and `run_shell_check`, and fix Windows binary resolution in `quota.rs`.
3. Eliminate full-database `list_sessions()` scans in `workflow.rs` hot paths (`decide_gate`, `resume_interrupted_run`) and clean up workflow prompt/effort rough edges.
4. Remove or make honest the unwired UI stubs (in-memory Memory editor, unwired `Manual`/`YOLO` toggle, false handoff-seeding copy, `stream_mock_turn` button, broken bare-filename attachments) and fix custom `openai_compat` provider visibility in the UI.

This pass requires **zero SQLite schema migrations** and keeps `cockpit-core` 100% generic.

---

## Deliverables

### 1. Enforce `SandboxPolicy::ReadOnly` in `agy_acp` & Surface Capability Honestly

#### 1.1 `crates/cockpit-core/src/adapters/agy_acp.rs`
Currently `ActiveSessionSink` only tracks `mode: Mode` (`agy_acp.rs:23-27`), so `handle_agent_request` (`agy_acp.rs:253-304`) auto-approves **every** `session/request_permission` request whenever `mode == Mode::Work` — silently bypassing `SandboxPolicy::ReadOnly` on workflow review/planning steps.

- Extend `ActiveSessionSink`:
  ```rust
  struct ActiveSessionSink {
      tx: mpsc::Sender<TurnEvent>,
      mode: Mode,
      sandbox_policy: Option<SandboxPolicy>,
      network_access: bool,
      saw_usage: bool,
  }
  ```
- Populate `sandbox_policy: req.sandbox_policy` and `network_access: req.network_access` when inserting into `client.active_turns` (`agy_acp.rs:817-824`).
- Extract a pure, unit-testable helper `evaluate_acp_permission(mode: Mode, sandbox_policy: Option<SandboxPolicy>, network_access: bool, params: &Value) -> AcpPermissionDecision`:
  - **`Mode::Chat`**: always reject (`reject_once` / `reject_always`, fallback `cancelled`), matching current behavior.
  - **`Mode::Work` + `Some(SandboxPolicy::ReadOnly)`**: inspect `params.toolCall.kind` (normalized lowercase).
    - Allow **only** explicitly read-only kinds: `"read"`, `"search"`, `"think"`.
    - **Fail closed** (reject) for `"edit"`, `"delete"`, `"move"`, `"execute"`, `"fetch"`, `"other"`, or missing `kind`.
    - When rejecting under `ReadOnly`, emit `TurnEvent::Warning { code: "sandbox_permission_denied", message: ... }` to `sink.tx` so the user/workflow log shows why the tool call was blocked.
  - **`Mode::Work` + `Some(SandboxPolicy::WorkspaceWrite)` or `None`**:
    - Reject `"fetch"` when `sandbox_policy == Some(SandboxPolicy::WorkspaceWrite) && !network_access` (emitting `sandbox_permission_denied`).
    - Otherwise pick `allow_once` / `allow_always` as today.
  - Extract a pure helper for selecting `optionId` from `params.options` so allow/reject selection is deterministic and covered by unit tests.

#### 1.2 `crates/cockpit-core/src/backend.rs`, `adapters/*.rs`, and `workflow.rs`
- Add `pub supports_readonly_sandbox: bool` to `BackendCapabilities` (`backend.rs`):
  - `true`: `codex_cli`, `agy_acp` (and `claude_cli` in Slice 1).
  - `false`: `opencode_cli`, `agy_cli`, `openai_compat`.
- In `PipelineRunner` (`workflow.rs`), before starting a `skill` step with `sandbox == SandboxPolicy::ReadOnly`, check `backend.capabilities().supports_readonly_sandbox`. If `false`, emit a `TurnEvent::Warning` (and log/record a clear notice) with `code: "sandbox_not_enforced"` stating that the selected transport does not enforce read-only sandboxing, rather than silently claiming read-only isolation.

---

### 2. Process-Tree Cleanup & Windows Subprocess Hardening

#### 2.1 Shared `kill_process_tree` Helper (`crates/cockpit-core/src/adapters/mod.rs`, `workflow.rs`)
Currently `run_shell_check` (`workflow.rs:2277-2300`) uses `taskkill /T /F /PID` on Windows and `kill -KILL -<pid>` on Unix, while `spawn_streaming_cli` (`adapters/mod.rs:367, 379, 400`) calls `child.kill().await` directly. When `build_command` wraps `.cmd`/`.bat` shims in `cmd.exe /D /S /C` (`adapters/mod.rs:196-200`), `child.kill()` only kills `cmd.exe` and can orphan the underlying Node/CLI child process.

- Move `kill_process_tree(child: &mut tokio::process::Child, pid: Option<u32>)` from `workflow.rs` to `pub(crate) async fn kill_process_tree(...)` in `adapters/mod.rs` and call it from `workflow.rs`.
- In `spawn_streaming_cli` (`adapters/mod.rs:309-403`):
  - On Unix (`#[cfg(unix)]`), call `cmd.process_group(0)` before `spawn()` so `kill -KILL -<pid>` terminates the entire CLI process group.
  - Capture `let child_pid = child.id();` immediately after `cmd.spawn()`.
  - Replace all three `let _ = child.kill().await;` call sites (`adapters/mod.rs:367, 379, 400`) with `kill_process_tree(&mut child, child_pid).await`.

#### 2.2 Fix `quota.rs` Binary Resolution on Windows (`crates/cockpit-core/src/quota.rs`)
Currently `check_all_provider_quotas` (`quota.rs:247-264`) invokes literal `"opencode"` directly via `tokio::process::Command::new`, bypassing `resolve_binary` (which checks `~/.opencode/bin` and `.cmd`/`.exe` shims) and `build_command` (which sets `CREATE_NO_WINDOW` and wraps `.cmd` in `cmd.exe`).

- Update `check_all_provider_quotas(config: &Config)` (or accept an optional `opencode_binary: Option<&Path>`) so it resolves the configured `opencode` binary via `adapters::resolve_binary` and executes it via `adapters::build_command`.
- Update the caller in `src-tauri/src/main.rs` to pass the resolved config/binary.

#### 2.3 Guard Windows Argv Length on `opencode_cli` and `agy_cli`
`opencode.rs:133` and `agy.rs:139` pass the full assembled prompt (`seed_prefix` + `context_delta` + `user_text`) as a positional CLI argument rather than stdin, which fails on Windows when `.cmd` shims exceed the 8,191-character `cmd.exe` command-line limit.

- Before spawning in `opencode.rs` and `agy.rs` on Windows, if the assembled prompt length exceeds `7_500` bytes (conservative margin below `cmd.exe`'s 8,191-char limit when wrapped as `.cmd`), emit a clear `TurnEvent::TurnError { code: "prompt_too_long_for_argv", ... }` explaining the Windows argv limit instead of failing with an opaque `cmd.exe` syntax/exit error. *(If a quick live probe confirms `opencode run` or `agy -p` accepts stdin cleanly on Windows, switch to stdin piping instead and remove the error guard.)*

---

### 3. Eliminate Full-DB N+1 Scans & Workflow Rough Edges

#### 3.1 Targeted Session Lookup (`crates/cockpit-core/src/store.rs`, `workflow.rs`)
Currently `decide_gate` (`workflow.rs:906-912`) and `resume_interrupted_run` (`workflow.rs:1105-1111`) call `self.db.list_sessions()` — loading **every session, message, tool invocation, and usage event in SQLite** (`store.rs:926-1069`) — only to read one session's `active_provider` and `active_model`.

- Extend `SessionMeta` (`store.rs:361-381`) with two fields already present on the `sessions` table:
  ```rust
  pub active_provider: Option<String>,
  pub active_model: Option<String>,
  ```
- Update `CockpitDb::get_session_meta` SQL to `SELECT s.id, s.workspace_id, s.mode, s.title, s.status, s.active_provider, s.active_model, (SELECT COUNT(*) ...) FROM sessions s WHERE s.id = ?1`.
- Replace both `self.db.list_sessions()?.into_iter().find(|s| s.id == run.session_id)` calls in `workflow.rs` (`decide_gate` and `resume_interrupted_run`) with `self.db.get_session_meta(&run.session_id)?`.

#### 3.2 Remove Unwanted Slash-Command Suffix Injection (`crates/cockpit-core/src/workflow.rs`)
- In `build_skill_turn_input` (`workflow.rs:1995-1997`), remove:
  ```rust
  if let Some(name) = skill_name.map(str::trim).filter(|s| !s.is_empty()) {
      user_text.push_str(&format!("\n/{name}"));
  }
  ```
  The resolved `SKILL.md` contents are already injected verbatim inside `<cockpit_skill>` in `seed_prefix`; appending `/<skill_name>` to `user_text` is redundant and can collide with built-in CLI slash-command parsers (`codex`, `opencode`, `agy`, and upcoming `claude`).
- Update any unit test in `workflow.rs` that asserted `\n/<skill_name>` in `user_text`.

#### 3.3 Honest `reasoning_effort` Fallback Across Gates (Zero Migration)
- Currently `decide_gate` (`workflow.rs:1007, 1066`) and `resume_interrupted_run` (`workflow.rs:1143`) hardcode `None` for `reasoning_effort`, dropping effort settings after the first gate.
- Until Slice 2 (`003_daemon_gates.sql`) adds a persisted `reasoning_effort` column to `workflow_runs`, pass the active provider's configured `default_effort` (if any) when resuming from a gate or interrupted state, and track persisting per-run `reasoning_effort` in Slice 2's `003_daemon_gates.sql`.

---

### 4. UI Cleanup: Remove Misleading Stubs & Fix Custom Provider Hydration (`ui/` + `src-tauri/`)

#### 4.1 Hydrate Custom Configured Providers & Real Capabilities (`ui/src/lib/stores/cockpit.svelte.ts`, `src-tauri/src/main.rs`)
Currently `cockpit.svelte.ts:360-383` only updates providers whose ID already exists in `INITIAL_PROVIDERS` (`gemini`, `codex`, `opencode`, `ollama`). Adding `[providers.openrouter]` (as documented in `config.example.toml:27-33`) registers it in Rust `BackendRegistry` but hides it completely in the UI. Capability badges also come from hardcoded `seed.ts` rather than `Backend::capabilities()`.

- Include `capabilities: BackendCapabilities` in `BootstrapProvider` (`src-tauri/src/main.rs` and `ui/src/lib/transport/client.ts`).
- In `cockpit.svelte.ts:360-383`:
  - Hydrate `existing.capabilities` from `bp.capabilities` when present.
  - When `bp.id` is not found in `this.providers`, append a new `ProviderProfile` synthesized from `bp` (using a clean display name derived from `bp.id`, a default neutral accent, and `bp.models`/`bp.capabilities`/`bp.health`) so custom `openai_compat` providers appear immediately in the Model Selector and Providers view.

#### 4.2 Hide/Fix Unwired UI Stubs
Keep every visible control backed by real Rust behavior:

1. **Remove Phase 0 `stream_mock_turn` debug button from production UI (`ui/src/lib/components/MessageStream.svelte:186-196`):**
   - Gate behind `import.meta.env.DEV` (or remove outright).
2. **Remove unwired `Manual` / `YOLO` approval toggle (`ChatHeader.svelte:106-121`, `SettingsModal.svelte:103-121`):**
   - Today this toggle only mutates client JS state and is never sent to Rust or any CLI adapter. Remove the header button and Settings section (or replace with a single non-interactive note indicating approvals follow each CLI's/workflow's sandbox policy) until per-session approval policy is actually wired into `TurnRequest` and adapters.
3. **Replace fake in-memory Memory editor (`RightDrawer.svelte:234-295`, `cockpit.svelte.ts:1054-1069`):**
   - Today clicking **Save** toasts `"Memory saved."` while mutating JS memory only (discarded on reload, never injected into turns), and `branch` is hardcoded to `'main'` (`cockpit.svelte.ts:390`).
   - Keep the **Bindings** section (`RightDrawer.svelte:321-358`, which is real and wired to `invalidate_binding`) and the workspace root path card, remove the fake `'main'` branch badge, and replace the unwired `memory.md` / `project.md` textareas + Save/Compact buttons with a compact informational block (`"Shared workspace memory is not enabled yet. Workflows automatically read AGENTS.md / CLAUDE.md / README.md from the workspace root."`).
4. **Honest mid-thread model switch divider (`MessageItem.svelte:85-96`, `cockpit.svelte.ts:703-739`):**
   - Today `MessageItem.svelte:94` prints `Fresh binding seeded from #1..#N`, even though no seeding happens for CLI adapters.
   - Change the copy to accurately reflect reality:
     - Warm binding reused (`reused_binding == true`): `Resumed existing binding (last synced #N)`
     - `openai_compat` transport: `Replaying thread history`
     - Fresh CLI binding (`reused_binding == false`): `Started fresh provider thread (prior messages not re-seeded)`
5. **Fix or disable broken bare-filename attachments (`Composer.svelte:75-90`):**
   - Today `<input type="file">` sets `attachment.path = file.name`, which fails when `OpenAiCompatAdapter` calls `std::fs::read(path)` and is silently ignored by CLI adapters.
   - For this hardening pass, hide/disable the file attachment button when the active provider reports `capabilities.supports_attachments === false`, and if `supports_attachments === true` (e.g., `openai_compat` images) either wire Tauri's native file dialog for real filesystem paths or disable with a clear tooltip (`"Attachments coming soon"`) so users don't attach files that silently fail.

---

## Tests & Verification

1. **Offline Rust unit tests (`cargo test -p cockpit-core`):**
   - **`agy_acp` sandbox tests (`adapters/agy_acp.rs`):**
     - `Mode::Chat` rejects all tool kinds (`read`, `edit`, `execute`).
     - `Mode::Work` + `SandboxPolicy::ReadOnly` allows `read`, `search`, `think`, and **rejects** `edit`, `delete`, `move`, `execute`, `fetch`, `other`, and missing `kind`.
     - `Mode::Work` + `SandboxPolicy::WorkspaceWrite` allows `edit`/`execute`, and rejects `fetch` when `network_access == false`.
   - **Capability & warning tests (`workflow.rs`):**
     - `BackendCapabilities::supports_readonly_sandbox` matches expected values across all adapters.
     - Running a `ReadOnly` workflow step against a stub backend with `supports_readonly_sandbox = false` emits a `sandbox_not_enforced` warning.
   - **`store.rs` & `workflow.rs` lookup tests:**
     - `get_session_meta` returns `active_provider` and `active_model`.
     - `decide_gate` and `resume_interrupted_run` succeed using `get_session_meta` (existing workflow state-machine tests continue passing).
     - `build_skill_turn_input` does not append `\n/<skill_name>` to `user_text`.
   - **Process-tree cancel test (`adapters/mod.rs`):**
     - Cancelling a spawned streaming subprocess terminates cleanly and emits `TurnComplete { stop_reason: Some("cancelled") }`.
   - **`quota.rs` test:**
     - Missing configured binary returns `QuotaStatus::Unavailable` cleanly without panicking or spawning raw PATH lookups outside `resolve_binary`.
2. **Formatting & UI checks:**
   - `cargo fmt --check`
   - `cargo test`
   - `cd ui && npm run check && npm run build`
3. **Manual desktop sanity check (Windows):**
   - Add a custom `[providers.openrouter]` (or similar `openai_compat`) entry in `config.toml` → verify it appears in the Model Selector and Providers view.
   - Run a `ReadOnly` workflow step on `agy_acp` → verify write/shell permission requests are rejected and surfaced as warnings.
   - Cancel an active `codex` turn on Windows → verify Task Manager shows no orphaned `codex` / `node` child process.
   - Confirm RightDrawer shows real Bindings without the fake Memory editor, ChatHeader has no unwired `YOLO` toggle, and empty state has no `stream_mock_turn` button in release builds.

---

## Explicit Non-Goals (Out of Scope for This Pass)

- No SQLite schema migration (`003_daemon_gates.sql` belongs to Slice 2).
- No `claude_cli` adapter (Slice 1) or `cockpitd` daemon / HTTP API (Slice 2).
- No splitting `workflow.rs` into submodules yet (do as a dedicated mechanical refactor right before Slice 3 adds `script`/`count`/gate forms/triggers).
- No Tier 1/2 shared workspace memory persistence or mid-thread handoff-delta seeding (Phase 2 chat feature; keep hidden until built for real).
- No MCP `SubagentBroker` implementation (Phase 3 chat feature).
- No external-orchestrator-specific code or concepts anywhere in `cockpit`.
