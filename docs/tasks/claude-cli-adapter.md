# Task: `claude_cli` transport — Claude Code CLI adapter for Cockpit (Slice 1)

- **Date:** 2026-12-02
- **Author:** Mitchell / Antigravity
- **Status:** Implemented (Slice 1 of [003-daemon-and-workflows-roadmap.md](../design/003-daemon-and-workflows-roadmap.md))
- **Repo:** root of `cockpit`

---

## Goal

Implement the `claude_cli` transport in `cockpit-core`: a streaming, resumable `Backend` adapter wrapping the unmodified official **Claude Code CLI** (`claude -p ... --output-format stream-json --verbose`), disabled by default in `Config::default_providers()`.

This brings Claude Code into Cockpit alongside `agy_acp`, `codex_cli`, `opencode_cli`, and `openai_compat`, unblocking Chat and Work-mode workflows on machines using a Claude Code account (e.g., employer Work laptop) without touching Nathan's default provider setup.

---

## Why `claude -p` (not the Agent SDK) & Auth / ToS Boundary

- **Why CLI `-p` instead of the Claude Agent SDK:**
  1. Anthropic's official Agent SDK (`claude-agent-sdk` / `@anthropic-ai/claude-agent-sdk`) is Python/TypeScript only—there is no Rust SDK—and under the hood it literally spawns the `claude` CLI binary as a subprocess over `stdin`/`stdout` JSON streams.
  2. `cockpit-core` is pure Rust and already manages CLI subprocesses with `spawn_streaming_cli`, process-group/drop cleanup, and `StreamParser`. Calling `claude -p --output-format stream-json --verbose` directly avoids shipping a Node/Python sidecar.
- **Auth & ToS boundary (matches [001-architecture.md](../design/001-architecture.md) §11.7 & [002-google-ai-plan.md](../design/002-google-ai-plan.md) §9):**
  - Cockpit wraps the **unmodified local `claude` binary** and **never reads, copies, proxies, or stores Anthropic OAuth tokens**.
  - Auth is inherited natively from the user's local `claude` installation (local `claude` login, `ANTHROPIC_API_KEY`, Bedrock, Vertex, or Foundry env vars).
  - Do **not** pass `--bare` by default (Anthropic documents `--bare` as skipping local config/OAuth, which breaks local CLI logins; keep it strictly opt-in if ever needed later for API-key CI).
  - Note: Anthropic's Terms of Service restrict consumer (Free/Pro/Max) OAuth tokens to personal local use in official Anthropic interfaces and prohibit third-party multi-user products or OAuth brokering. Cockpit is a local single-user workbench driving the user's own local `claude` binary; if running under API-key/Bedrock/Vertex/Foundry billing, `claude` uses that automatically.

---

## Step 0: Live CLI Probe (Required Before Writing Parser/Arg Code)

Following [phase0-cli-probes.md](../research/phase0-cli-probes.md) and [step0-skill-chains-probe.md](../research/step0-skill-chains-probe.md), capture real wire output from the installed `claude` binary on Mitchell's machine before finalizing flag names and JSONL parsing. Commit redacted fixtures under `fixtures/claude/` and document findings in `docs/research/slice1-claude-cli-probe.md`:

1. **Version & help:** `claude --version`, `claude --help` (verify exact spelling of `--output-format`, `--verbose`, `--include-partial-messages`, `--resume`, `--model`, `--permission-mode`, `--allowedTools`, `--disallowedTools`, `--tools`, `--effort`, `--append-system-prompt`).
2. **Fresh `ReadOnly` / Chat turn:** run from an empty scratch dir (`--permission-mode plan` + tool restrictions) and capture exact `stream-json` JSONL lines:
   - Session ID field (`session_id` on `system`/`init` and/or `result` events).
   - Incremental deltas (`stream_event` / `content_block_delta` when `--include-partial-messages` is passed) vs full `assistant` message blocks vs terminal `result` event (ensure no double-counting of text!).
   - Thinking / reasoning block shape (`thinking_delta` / `thinking` content blocks).
   - Usage block shape (`input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`, and whether terminal `result` aggregates usage across multi-tool turns).
3. **Resume turn:** pass `--resume <session_id>` on a second turn in a scratch git repo and verify:
   - Session continuity and prompt-cache hits (`cache_read_input_tokens > 0`).
   - That `--permission-mode` / `--allowedTools` / `--disallowedTools` are honored on resumed turns (not silently dropped like Codex `resume` drops `-s`).
4. **Read-only write-block probe:** attempt a file write in `Mode::Work` with `SandboxPolicy::ReadOnly` and confirm the repo stays clean (`git status --short` empty) without hanging for interactive approval.
5. **`WorkspaceWrite` non-interactive probe:** verify `--permission-mode acceptEdits` + scoped `--allowedTools` edits a file in a scratch repo without hanging on terminal prompts, and observe how a disallowed shell command behaves (soft denial vs hang).
6. **Windows specifics:** verify binary resolution on Windows (`claude.exe` / `claude.cmd` in `%USERPROFILE%\.local\bin`, `%APPDATA%\npm`, or `PATH`) and confirm large multiline prompts piped over `stdin` work cleanly without Windows command-line length limits.

---

## Deliverables

### 1. Config & Provider Options (`crates/cockpit-core/src/config.rs`, `config.example.toml`)

- Add optional provider fields to `ProviderConfig` (with `#[serde(default)]` so existing configs stay 100% backward compatible):
  - `pub allowed_tools: Vec<String>` — optional scoped tool allowlist passed to `--allowedTools` in `WorkspaceWrite` mode (e.g., `["Read", "Edit", "Write", "Glob", "Grep", "Bash(git *)", "Bash(dotnet test*)"]`).
  - `pub permission_mode: Option<String>` — optional explicit override for `WorkspaceWrite` mode (default `"acceptEdits"`; explicit opt-in `"bypassPermissions"` or `"dontAsk"` for fully unattended workflow steps).
- Add `claude` to `Config::default_providers()` with **`enabled: false`** by default:
  ```toml
  # [providers.claude]
  # enabled = false
  # transport = "claude_cli"
  # binary = "claude"
  # default_effort = "high"
  # permission_mode = "acceptEdits"   # or "dontAsk" / "bypassPermissions" (opt-in)
  # allowed_tools = ["Read", "Edit", "Write", "Glob", "Grep"]
  ```
- Update `config.example.toml` with the commented `[providers.claude]` block explaining default-off and permission modes.
- Keep `Config::default_providers()` unit tests passing and add an assertion that `claude` exists in defaults with `enabled == false` and `BackendRegistry::from_config(&defaults).get("claude").is_none()` until enabled.

### 2. Wire Parser (`crates/cockpit-core/src/parsers.rs`)

- Add `Cli::Claude` to `parsers::Cli`.
- Extend `StreamParser` with `handle_claude(&mut self, value: &Value, events: &mut Vec<TurnEvent>)` (verified against Step 0 fixtures):
  - **Session binding:** capture `session_id` on the first event carrying a non-empty string (`type == "system"` / `subtype == "init"` or fallback on `assistant`/`result`) → emit `TurnEvent::SessionBound { provider_session_id }` once.
  - **Streaming deltas vs complete messages (no duplication):**
    - Track whether incremental deltas were emitted for the current message/block (same pattern as `codex_streamed_items` / `has_text`).
    - Map `stream_event` text deltas → `TurnEvent::TextDelta`, thinking deltas → `TurnEvent::ReasoningDelta`.
    - Map `assistant` message content blocks (`text`, `thinking`, `tool_use`) cleanly: emit `ToolCallStart` for `tool_use` blocks (`id`, `name`, `input`, `is_subagent = name == "delegate_subagent" || name == "Agent"`), and only emit `text`/`thinking` from `assistant` or final `result.result` if not already streamed as deltas.
  - **Tool results:** map `user` message `tool_result` blocks (`tool_use_id`, `content`, `is_error`) → `TurnEvent::ToolCallResult`.
  - **Usage & completion (`type == "result"`):**
    - Extract `usage` (`input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`) → `TurnEvent::UsageReport` (preserve `raw_json`; leave unknown fields `None`, never coerce to `0`).
    - If `is_error == true` or `subtype` indicates an error (`error_during_execution`, `error_max_turns`, etc.) → `TurnEvent::TurnError { code, message, retryable: false }`.
    - Otherwise → `TurnEvent::TurnComplete { stop_reason }`.

### 3. Adapter Implementation (`crates/cockpit-core/src/adapters/claude.rs`, new)

`ClaudeCliAdapter` implementing `Backend`:

- **Capabilities:**
  - `supports_resume: true`
  - `supports_streaming: true`
  - `supports_native_tools: true`
  - `supports_mcp_injection: false` *(Phase 3 broker wiring is a separate task)*
  - `supports_attachments: false` *(until verified in Step 0; emit `Warning { code: "attachment_skipped" }` if attachments are passed)*
  - `supports_tool_disable: true`
  - `usage_granularity: UsageGranularity::ExactTokens`
- **`health_check`:** `probe_cli_version(&self.binary, &["--version"])` (same as `codex_cli`, 6s timeout, no auth token inspection).
- **`list_models`:**
  - If `model_catalog` is configured in `config.toml`, return those `ModelSpec` entries.
  - Otherwise return a sensible default catalog (e.g., `default` / CLI default, `sonnet`, `opus`, `haiku` — refined from Step 0 probe output).
- **Command builder (`build_claude_args` — pure function, thoroughly unit-tested):**
  - Base flags: `-p`, `--output-format`, `stream-json`, `--verbose`, `--include-partial-messages` (verified in Step 0).
  - Prompt passed via **`stdin`** (avoids Windows `cmd.exe` / argv length limits and quoting bugs, matching `codex_cli`).
  - Session resume: when `req.provider_session_id` is `Some(id)`, pass `--resume <id>`.
  - Model: when `req.model_id` is non-empty and not `"default"`, pass `--model <model_id>`.
  - Effort: when `req.reasoning_effort` (or `default_effort`) is set, pass `--effort <level>` (only if Step 0 confirms the installed CLI accepts it).
  - **Sandbox & permission mapping** (exact flags confirmed in Step 0):
    - **`Mode::Chat`** (scratch `cwd`): disable workspace tools (`--tools ""` or `--disallowedTools` for all file/shell tools) and `--permission-mode plan` (or `dontAsk`) so Chat mode never touches files or hangs on prompts.
    - **`Mode::Work` + `SandboxPolicy::ReadOnly`:** `cwd = workspace_root`, `--permission-mode plan` (or `dontAsk`) + `--allowedTools "Read,Glob,Grep"` + `--disallowedTools "Edit,Write,NotebookEdit,Bash"` so read-only review/plan steps can inspect the repo without mutating it or hanging.
    - **`Mode::Work` + `SandboxPolicy::WorkspaceWrite` (default in Work mode):** `cwd = workspace_root`:
      - Default `permission_mode = "acceptEdits"` + configured `allowed_tools` (falling back to safe edit/read tools `Read,Edit,Write,Glob,Grep` when `allowed_tools` is empty).
      - Opt-in `permission_mode = "bypassPermissions"` (or `"dontAsk"`) when explicitly configured by the user in `config.toml` for unattended workflows.
- **Wiring (`crates/cockpit-core/src/adapters/mod.rs`):**
  - Export `pub mod claude;`
  - Match `"claude_cli"` in `build_backend_for_config`.
  - Ensure `resolve_binary` covers common Windows/macOS install locations for `claude` (`~/.local/bin`, `%APPDATA%\npm`, `~/.claude/local`).

### 4. Minimal UI & Quota Wiring (`ui/` + `crates/cockpit-core/src/quota.rs`)

- **`quota.rs`:** Add a `claude` entry to `check_all_provider_quotas()` returning `QuotaStatus::Unavailable` with an honest note (e.g., `"Claude CLI does not expose quota windows"`), or omit when disabled—never fabricate numbers.
- **`ui/src/lib/types/cockpit.ts` & `ui/src/lib/data/seed.ts`:**
  - Add `'claude'` to `ProviderProfile['accent']` union (plus subtle accent token in CSS if accents are styled by key).
  - Add a disabled-by-default `claude` entry to `INITIAL_PROVIDERS` (matching `config.rs`) so `cockpit.svelte.ts`'s `bootstrap_state` hydration (`this.providers.find(p => p.id === bp.id)`) displays Claude automatically once a user enables `[providers.claude]` in `config.toml` (and stays cleanly hidden/disabled in the model selector when `enabled: false`).

---

## Tests & Verification

1. **Offline unit & fixture tests (`cargo test -p cockpit-core`):**
   - `build_claude_args` tests:
     - `Mode::Chat` disables tools and uses scratch `cwd`.
     - `Mode::Work` + `ReadOnly` keeps `workspace_root` `cwd` and blocks write/shell tools.
     - `Mode::Work` + `WorkspaceWrite` defaults to `acceptEdits` + scoped tools, and honors explicit `permission_mode = "bypassPermissions"` and custom `allowed_tools`.
     - `--resume <id>` preserves sandbox/permission flags across resumed turns.
     - Explicit `model_id` vs `"default"`.
   - `StreamParser` (`Cli::Claude`) fixture tests using real Step 0 captures from `fixtures/claude/`:
     - `SessionBound` emitted once from init/session_id.
     - Incremental `TextDelta` + `ReasoningDelta` without duplicating final `assistant`/`result` text.
     - `ToolCallStart` + `ToolCallResult` pairing (`is_error` true & false).
     - `UsageReport` maps `input`, `output`, `cache_read`, `cache_write` accurately and keeps missing fields `None`.
     - Error `result` (`is_error: true`) → `TurnError`; non-zero exit with empty stdout → `process_exit_<code>`.
   - `Config::default_providers()` test: `claude` is present with `enabled: false` and excluded from `BackendRegistry::from_config` until enabled.
2. **Optional live E2E test (`#[ignore]`):**
   - `cargo test -p cockpit-core --test live_claude_workflow -- --ignored --nocapture` verifying a 2-step `ReadOnly` → `WorkspaceWrite` workflow + resume in a temp git repo on Mitchell's machine.
3. **Formatting & UI check:**
   - `cargo fmt -p cockpit-core -- --check`
   - `cd ui && npm run check`

---

## Explicit Non-Goals (Out of Scope for Slice 1)

- No `cockpitd` daemon or HTTP API (Slice 2).
- No new workflow step kinds (`script`/`count`), gate forms, or triggers (Slice 3).
- No MCP broker injection into `claude` (`supports_mcp_injection` stays `false` for now).
- No OAuth login flows, token reading, or keychain storage.
- No changes to existing `agy_acp`, `codex_cli`, `opencode_cli`, or `openai_compat` behavior.
