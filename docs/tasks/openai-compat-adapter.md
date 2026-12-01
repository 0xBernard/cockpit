# Task: `openai_compat` transport — API-key providers for Cockpit

- **Date:** 2026-12-01
- **Author:** Mira (spec) for Codex CLI implementation
- **Status:** Dispatched
- **Repo:** root of `cockpit` (worktree is the repo root; branch = current branch, do not create branches)

## Goal

Implement the `openai_compat` transport in `cockpit-core`: a streaming, OpenAI-compatible
Chat Completions HTTP adapter with API-key auth. This covers Ollama keyed endpoints,
OpenAI, OpenRouter, Groq, Gemini's OpenAI-compat endpoint, and any other
`POST {base_url}/chat/completions` server. Until now `openai_compat` existed in config
and the UI seed but had **no adapter** (`build_backend_for_config` returns `None`).

## Why this shape

001-architecture.md §2 specced this adapter; nothing was built. Cockpit currently has no
API-key path at all — CLI-backed providers (agy/codex/opencode) own their OAuth. The
turn executor passes `tools: Vec::new()` to backends (`turn.rs`), so this adapter ships
**without** a tool-calling loop. Stateless HTTP means multi-turn requires history replay,
because `TurnRequest` today carries no message history — this task adds it.

## Deliverables

### 1. `crates/cockpit-core/src/adapters/openai_compat.rs` (new)

`OpenAiCompatAdapter` implementing `Backend`:

- **Capabilities:** `supports_resume: false`, `supports_streaming: true`,
  `supports_native_tools: false`, `supports_mcp_injection: false`,
  `supports_attachments: true` (images only), `supports_tool_disable: true`,
  `usage_granularity: ExactTokens` (report usage only when the server emits it).
- **Config consumed** (`ProviderConfig`): `base_url` (required, trailing slash trimmed),
  `api_key_env` (optional — name of env var holding the key), **new** `api_key_file`
  (optional — absolute path; contents trimmed). `model_catalog` as fallback for
  `list_models`. `transport == "openai_compat"` and `binary` are ignored.
- **Key resolution order:** `api_key_file` if set (read at request time; file must exist and
  be non-empty, else config error naming the path), else `api_key_env` if set (missing/empty
  var → clear error naming the variable, never the value), else no auth header (local
  Ollama). Never log, format, or include the key in any error, event, or debug output.
  Auth header: `Authorization: Bearer <key>`.
- **`health_check`:** `GET {base_url}/models`, 5s timeout. 2xx → reachable; if a key was
  configured, `authenticated: Some(true)`. 401/403 → reachable, `authenticated: Some(false)`,
  `message: "auth rejected (check <source>)"` where `<source>` is the env var/file path,
  never the key. Other status/timeout/DNS → `reachable: false` with a sanitized message.
- **`list_models`:** `GET {base_url}/models`; parse `data[].id` into `ModelSpec`
  (`display_name = id`, `context_window: None`, `supports_reasoning: None`). On error,
  fall back to config `model_catalog` (ids → same shape); if that's empty, return `Err`.
- **`send_turn`:**
  - Build messages: if `seed_prefix` is set → `{"role":"system","content": seed_prefix}`;
    if `context_delta` is set → second system message; then `history` (see §2) as
    user/assistant messages; then the new user message. For the new user message with
    image attachments (`media_type` starts with `image/`), send `content` as an array:
    `[{type:"text",…}, {type:"image_url", image_url:{url:"data:<mime>;base64,…"}}]`.
    Non-image attachments are skipped with a `Warning` event (`code: "attachment_skipped"`).
  - Body: `{model, messages, stream: true, stream_options: {include_usage: true}}`.
    Do NOT send `reasoning_effort`, `temperature`, or tools (non-standard fields get
    rejected by strict servers; effort mapping is a later pass).
  - SSE parse: lines `data: {json}`; `data: [DONE]` terminates. Map:
    `choices[0].delta.content` → `TextDelta`; `choices[0].delta.reasoning_content`
    or `delta.reasoning` (string) → `ReasoningDelta`; terminal chunk with `usage`
    (possibly empty `choices`) → `UsageReport { input: prompt_tokens, output:
    completion_tokens, cache_read: prompt_tokens_details.cached_tokens if present,
    reasoning: completion_tokens_details.reasoning_tokens if present, raw_json: Some(usage) }`;
    finish_reason → remember, emit `TurnComplete { stop_reason }` after stream ends.
  - Errors: non-2xx before streaming → parse body best-effort, sanitized: map 401/403 →
    `TurnError{code:"auth", retryable:false, message names credential source}`;
    404 → `model_not_found`; 429 → `rate_limited`, retryable; ≥500 → `upstream`,
    retryable; else `http_<status>`. Truncate body snippets to 300 chars and replace any
    occurrence of the actual key value with `[redacted]` (defense in depth).
  - Cancellation: `TurnHandle::channel` + watch receiver; on cancel, abort the in-flight
    request future, emit `TurnComplete { stop_reason: Some("cancelled") }`.
    Mid-stream errors after headers received → `TurnError` then terminate; do not hang.
  - No `SessionBound` event (stateless; nothing to resume). If you find the executor
    hard-requires one, emit `SessionBound { provider_session_id: "api-<uuid>" }` with a
    comment, and note it in the report — but prefer omitting.

### 2. History plumbing (`turn.rs`, `backend.rs`, `store.rs`)

- `TurnRequest` gains `pub history: Vec<HistoryMessage>` (serde default), where
  `HistoryMessage { role: HistoryRole /* User | Assistant */, content: String }` is a new
  public type in `backend.rs`.
- `turn.rs` (`start_turn`): after the user + placeholder assistant rows are appended and
  before constructing `req`, load the session's messages via a new
  `CockpitDb::list_session_messages(&self, session_id: &str) -> SqlResult<Vec<(String /*role*/, String /*content*/, i64 /*seq*/)>>`
  (add it; do not reuse `list_sessions`' ad-hoc query — factor or duplicate cleanly).
  Map user→HistoryMessage::User, assistant→Assistant; **exclude the just-inserted empty
  assistant placeholder**; drop empty contents; keep order by seq; cap to the most recent
  40 messages or ~100_000 chars (drop oldest; if truncation occurred, prepend a system-ish
  note? No — just drop; the model doesn't need to know).
- Fix every literal construction of `TurnRequest` (grep — there are several in tests).
- The `history` field feeds **only** `openai_compat`; CLI adapters ignore it. Do not change
  CLI adapter behavior.

### 3. Wiring & config

- `adapters/mod.rs`: `"openai_compat" => Some(Arc::new(openai_compat::OpenAiCompatAdapter::new(...)))`.
- `ProviderConfig` in `config.rs`: add `pub api_key_file: Option<String>`.
- `config.example.toml`: under `[providers.ollama]` keep `api_key_env` commented with a
  note that local Ollama needs no key; add a commented `[providers.openrouter]` block
  (base_url `https://openrouter.ai/api/v1`, `api_key_env = "OPENROUTER_API_KEY"`,
  `transport = "openai_compat"`) documenting `api_key_file` as the alternative for
  GUI-launched apps that don't inherit shell env.
- `Cargo.toml` (cockpit-core): add `reqwest` (default-features = false, features =
  ["rustls-tls", "json", "stream"]) and `futures-util` (default-features = false,
  features = ["alloc"]). **Do not** pull openssl-sys (no system TLS on this box).

### 4. Tests (unit, no network — SSE/HTTP stubbed via `tokio::net::TcpListener`)

- SSE parser: content delta, reasoning delta, usage-only chunk, `[DONE]`, CRLF, line split
  across TCP reads.
- Request body: seed_prefix → first system message; history order preserved; image
  attachment becomes data-URL content array; no `tools`/`reasoning_effort` keys present.
- Auth: header set from env var; header set from key file; missing env var → error names
  the var, not a value; 401 from stub server → `auth` error, key value absent from message.
- Usage: prompt/completion tokens mapped; absent usage → no UsageReport event.
- Cancellation mid-stream → `TurnComplete { stop_reason: "cancelled" }`.
- `cargo test -p cockpit-core` must pass (existing 40 tests included). Do **not** run
  `cargo test --workspace` (Tauri shell lacks system libs on this box — pre-existing).

### 5. Explicit non-goals (do NOT do these)

- No tool-calling loop, no subagent integration (executor passes `tools: vec![]` anyway).
- No keychain/Secret Service integration (env var + file only; document keychain as future).
- No changes to gemini/agy/codex/opencode adapters, workflow engine, UI, migrations, or deps beyond §3.
- No push, no new branches, no amending existing commits.

## Verification (you must run all)

1. `cargo test -p cockpit-core` — green.
2. `cargo fmt --check` clean for files you touched (run `cargo fmt -p cockpit-core`).
3. `grep -rn "api_key" crates/cockpit-core/src/adapters/openai_compat.rs | grep -i "bearer\|key"` — eyeball that no path logs the key.
4. Write your final report to `/home/agent/.hermes/cache/scratch/codex-openai-compat.md`:
   files changed, what was verified, any deviations, whether you emitted SessionBound,
   open questions. The run ends when the report is written.

## Commit

Single commit on the current branch:
`Add openai_compat adapter: streaming OpenAI-compatible provider with API-key auth`
Body: 2–4 lines (what it does, key resolution order, no tool loop yet). Do not push.
