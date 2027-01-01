# Cockpit: typed file tools + parallel tool dispatch for the in-process tool loop

- **Status:** Approved by 0xBernard 2026-12-03 ("this repo got Gemini working ~5x faster than the agy cli using this harness... Cockpit: add native typed file tools + parallel tool dispatch to the in-process tool loop").
- **Audience:** Codex CLI (implementation). Read `docs/design/001-architecture.md` §2 (Backend trait / TurnRequest / TurnEvent) and `docs/tasks/openai-compat-adapter.md` first.
- **Motivation:** rekursiv-ai/sagent's 5.3x Gemini speedup over Antigravity CLI (https://rekursiv.ai/blog/neon-5x-faster/) comes mostly from typed file tools (Read/Edit/Grep/Glob instead of bash) and batching independent tool calls per turn. Cockpit's `OpenAiCompatAdapter` currently has **no tool support at all** and `turn.rs` passes `tools: Vec::new()`. This adds the sagent-style loop for stateless HTTP backends (Ollama local/keyed, generic OpenAI-compatible endpoints) in Work mode. CLI adapters (agy/codex/opencode) keep their own native tools and ignore `req.tools`; do not touch them.

## Scope

IN:
1. New module `crates/cockpit-core/src/tools.rs` (single file) implementing five workspace-confined, typed tools: `Read`, `Write`, `Edit`, `Grep`, `Glob`. Plus `pub fn builtin_specs() -> Vec<ToolSpec>` and `pub async fn execute(name, args_json, workspace_root) -> ToolOutput`.
2. `crates/cockpit-core/src/adapters/openai_compat.rs`: full tool loop (see below).
3. `crates/cockpit-core/src/turn.rs`: when `input.mode == Mode::Work` AND `workspace_root` is `Some`, set `tools: crate::tools::builtin_specs()` instead of `Vec::new()`. All other modes/paths unchanged.
4. `crates/cockpit-core/src/lib.rs`: `pub mod tools;`
5. Tests (see Gates).
6. `Cargo.toml`: add `regex = "1"`, `globset = "0.4"`, `ignore = "0.4"` if needed for Grep/Glob. No other new deps. Do NOT add walkdir/glob/etc. if `ignore`+`globset` cover it.

OUT (do not touch):
- CLI adapters (codex/agy/agy_acp/opencode), their capability flags, and their `tools: Vec::new()`.
- `supports_native_tools` stays `false` for OpenAiCompatAdapter (cockpit-core executes the tools, not the provider).
- `store.rs`, `workflow.rs`, UI, config, quota, migrations: unchanged.
- No `Bash` tool. Shell access is deliberately out of scope; CLIs own the shell.
- No changes to TurnEvent variants (reuse ToolCallStart/ToolCallResult).

## 1. The tools (schemas + behavior)

All tools: JSON-schema parameters via `ToolSpec { name, description, parameters }`. All paths resolve against `workspace_root` (the `TurnRequest.workspace_root`), which MUST be `Some` or the tools are not offered (turn.rs gates this).

**Confinement (hard rule, apply to every tool):** resolve the argument path against `workspace_root`; the result must stay inside the canonicalized root. Absolute paths are allowed iff inside the root. Reject `..` escapes, symlink escapes (canonicalize the deepest existing ancestor; for Write with a non-existent target, canonicalize the parent). Rejection message: `path escapes the workspace root`. Errors are returned as tool output with `is_error = true`, never panics.

- **Read** — args: `file_path` (string, required), `offset` (int, 1-based, default 1), `limit` (int, default 2000, max 2000). Output: line-numbered lines `"{n}\t{line}"`. Truncate at 2000 lines or ~48 KB, whichever first; when truncated, append a final line `… (truncated; resume with offset=<next line>)`. Binary detection: NUL byte in first 8192 bytes → error `binary file, not reading`. Missing file / not a file → descriptive error.
- **Write** — args: `file_path`, `content` (string). Creates missing parent dirs inside root. Overwrites existing files. Output: `wrote N bytes to <path>`. Cap content at 5 MB.
- **Edit** — args: `file_path`, `old_string`, `new_string`, `replace_all` (bool, default false). Errors: file missing; `old_string` empty; `old_string` not found; multiple matches and `replace_all` false (error states the count); `old_string == new_string`. Output: `replaced N occurrence(s) in <path>` (N = 1 or all).
- **Grep** — args: `pattern` (regex, required), `path` (default `.`), `glob` (optional glob filter on file name, e.g. `*.rs`), `-i` (bool, ignore case, default false), `-C` (int context lines, default 0, max 10), `output_mode` (`content` | `files_with_matches` | `count`, default `content`), `head_limit` (int, default 100, max 1000). Implementation: `ignore::WalkBuilder` (respects .gitignore, skip hidden) + `regex`. Respect confinement. Content mode lines: `path:line:text` (with `-{C}` context lines prefixed `path-line-`). Truncate long lines to 500 chars. Append truncation note when `head_limit` hit.
- **Glob** — args: `pattern` (glob, required), `path` (default `.`). Returns matching paths relative to workspace_root, one per line, sorted by mtime desc, cap 200, note when capped. `.gitignore` respected.

Tool outputs must be self-describing plain text. No ANSI codes.

## 2. OpenAI-compatible tool loop (`openai_compat.rs`)

Restructure `send_turn`'s spawned task:

1. Build the initial `Vec<Value>` messages from `req` exactly as `request_body` does today (keep `seed_prefix`/`context_delta` as system messages, history, user message with optional image parts) — refactor `request_body` into a message-builder plus a thin wrapper, do not change semantics.
2. If `req.tools` non-empty: add to the JSON body `tools: [{type:"function", function:{name,description,parameters}}]`, `tool_choice: "auto"`, `parallel_tool_calls: true`.
3. Loop (max **16 rounds**):
   a. POST `chat/completions` with current messages. On non-2xx: existing `http_error` path (unchanged).
   b. Stream SSE as today, accumulating `delta.content` (emit TextDelta), `delta.reasoning_content`/`reasoning` (ReasoningDelta), and **`delta.tool_calls`** indexed by `index`: accumulate `id`, `function.name`, `function.arguments` (string concat). Track `finish_reason`. UsageReport emission unchanged (per round, as today).
   c. If `finish_reason == "tool_calls"` and ≥1 accumulated call:
      - Emit `ToolCallStart { call_id, name, args_json (parsed Value; on parse failure use {"_raw_arguments": "<string>"}), is_subagent: false }` for each call, in index order.
      - **Execute all calls concurrently** (`futures::future::join_all`), each with a 60s timeout, each via `tools::execute(name, args_json, workspace_root)`. Workspace root comes from the original `TurnRequest.workspace_root` (if `None`, every call errors with `workspace root required`, which cannot happen in practice because turn.rs only sends tools in Work mode with a root).
      - Emit `ToolCallResult { call_id, output, is_error, duration_ms }` per call, in the original order (not completion order).
      - Append to messages: one assistant message `{role:"assistant", content: <text or null>, tool_calls:[{id, type:"function", function:{name, arguments: <raw string>}}]}` followed by one `{role:"tool", tool_call_id: id, content: output}` per call. **Append-only; never mutate earlier messages** (prompt-cache stability).
      - Clear per-round accumulators and loop to (a). If the cap is hit, emit `Warning { code: "tool_round_limit", ... }` and finish with stop_reason `tool_round_limit`.
   d. Otherwise (`stop`, `length`, `content_filter`, null, or stream end): finish as today with `stop_reason` from the last round.
4. Cancellation: the existing `cancel` select must still abort the loop between rounds (check cancel at the top of each round and inside the stream wait, as today).
5. Redact credentials in tool output text too (reuse `redact`) — cheap paranoia, tool output could echo a key from an error message.
6. Keep `request_body`'s public behavior for the no-tools path byte-identical where feasible; existing tests in `openai_compat_tests.rs` must pass unmodified except where a test asserted the old signature/body shape legitimately changes (prefer not to touch them).

## 3. turn.rs hook

In the `TurnRequest` construction, replace `tools: Vec::new()` with:

```rust
tools: if input.mode == Mode::Work && workspace_root.is_some() {
    crate::tools::builtin_specs()
} else {
    Vec::new()
},
```

(`Mode` is already imported/used for `input.mode`; `workspace_root` is in scope there.) No other turn.rs changes. Note `workspace_root` is a local moved into the request later — inspect the surrounding code and bind a copy of the `is_some()` check before the move.

## 4. Gates (run all; report honestly)

1. `cargo test -p cockpit-core` — must stay green; add new tests.
2. New tests in `tools.rs` (tempdir fixture): confinement rejects `../` and absolute-outside paths (incl. symlink escape); Read line numbering + offset/limit + truncation note + binary detection; Edit uniqueness error and replace_all; Grep content/files/count modes + head_limit; Glob cap + mtime order; Write creates parents.
3. New test(s) in `openai_compat_tests.rs`: mock the two-round SSE exchange with the existing `stub`/`sse_chunk` helpers — first response streams a `tool_calls` delta (two parallel calls, e.g. two Reads) with `finish_reason:"tool_calls"`; second response streams final text with `finish_reason:"stop"`. Assert: both files were read (via ToolCallResult outputs), tool results are appended as `role:"tool"` messages in the second request body (inspect captured request #2), ToolCallStart/ToolCallResult event order, and exactly one final TextDelta stream. Also assert the assistant message in request #2 carries the raw `tool_calls` array.
4. `cargo fmt` on touched files only (repo is not globally fmt-clean).
5. Do NOT run `cargo test --workspace` (Tauri shell cannot link here; pre-existing environment gap).

## 5. Deliverable

Commit on `main` with message `feat(core): typed file tools + parallel tool dispatch for the OpenAI-compatible adapter`. Do not push. Write the report (files changed, gate results verbatim, any deviations) to `/home/agent/.hermes/cache/scratch/typed-tools-report.md`. Do NOT touch docs, UI, config, or other adapters.

## Context from the sagent postmortem (why this shape)
- sagent's 5.3x = parallel independent calls per turn (1.4x) + typed tools replacing bash for read/search (3.9x). Typed Read returns line-numbered text (citable `path:line`); Grep returns structured hits; batching is the model's choice — `parallel_tool_calls: true` plus per-turn multi-call support is what enables it.
- Append-only messages preserve prefix caching; the loop above never rewrites history.
