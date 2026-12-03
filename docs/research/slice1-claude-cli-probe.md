# Step 0 Probe — Claude Code CLI (`claude_cli` Slice 1)

- **Date:** 2026-12-03
- **Host:** Windows 11 (`claude` native binary at `%USERPROFILE%\.local\bin\claude.EXE`, version `2.1.280 (Claude Code)`)
- **Goal:** Verify non-interactive `-p --output-format stream-json --verbose --include-partial-messages` flags, stdin piping, read-only tool enforcement, `--resume` prompt-cache hits, and `WorkspaceWrite` edit behavior before implementing `ClaudeCliAdapter`.

## Probes Executed

1. **Version & CLI flags (`claude --version`, `claude --help`)**
   - Confirmed exact flags: `-p`, `--output-format stream-json`, `--verbose`, `--include-partial-messages`, `--resume <id>`, `--model <model>`, `--effort <low|medium|high|xhigh|max>`, `--permission-mode <acceptEdits|auto|bypassPermissions|manual|dontAsk|plan>`, `--permission-prompts <host|none>`, `--tools <tools...>`, `--allowedTools <tools...>`, `--disallowedTools <tools...>`, `--disable-slash-commands`, `--strict-mcp-config`.
   - **`--permission-prompts none`** guarantees non-interactive `-p` calls never hang waiting for interactive approval: any tool call requiring approval is immediately denied and emitted as `{"type":"system","subtype":"permission_denied",...}` followed by a `tool_result` with `is_error: true`.

2. **Chat mode (`--tools "" --strict-mcp-config --permission-mode dontAsk --permission-prompts none`)**
   - Exit `0`. Captured `system.init` (`session_id`), `stream_event` (`message_start`, `content_block_delta` for `thinking_delta` & `text_delta`, `message_delta`, `message_stop`), `assistant` message blocks, `rate_limit_event`, and terminal `result` with exact `usage` (`input_tokens`, `output_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `output_tokens_details.thinking_tokens`).
   - Important wire-format finding: `claude` emits **both** `stream_event` deltas and complete `assistant` content blocks (plus `result.result`). `StreamParser` must track per-message delta flags so text and thinking are never duplicated while still supporting multi-tool turns.
   - Important Chat finding: without `--strict-mcp-config`, Claude still loads user-configured external MCP servers (~85k tokens). Passing `--strict-mcp-config` keeps Chat mode bare and fast.

3. **Work `ReadOnly` mode (`--permission-mode dontAsk --tools Read,Glob,Grep --allowedTools Read,Glob,Grep --disallowedTools Edit,Write,NotebookEdit,Bash --strict-mcp-config`)**
   - Note: `--permission-mode plan` timed out waiting on plan-mode flow in non-interactive `-p` runs. Switching to `--permission-mode dontAsk --tools Read,Glob,Grep` physically stripped `Edit`, `Write`, `Bash`, and `NotebookEdit` from `system.init.tools` and completed cleanly (`exit 0`, `git status --short` empty).

4. **Work `ReadOnly` resume (`--resume <session_id>`)**
   - Exit `0`, returned identical `session_id`, kept `git status --short` empty, and hit **99.7% prompt cache** (`cache_read_input_tokens: 87,087` vs `input_tokens: 10`, `cache_creation_input_tokens: 209`).

5. **Work `WorkspaceWrite` with >10 KB multiline stdin prompt (`--permission-mode acceptEdits --permission-prompts none --allowedTools Read,Edit,Write,Glob,Grep`)**
   - Piped 10,112-byte prompt via stdin cleanly (bypassing Windows `cmd.exe`'s 8,191-char argv limit).
   - Edited `note.txt` cleanly (`alpha-token-42\nbeta-ok\n`, `exit 0`, `is_error: false`, no interactive hang).
   - Windows quirk observed: Windows 8.3 short paths (`MITCHE~1.DUR`) trigger Claude's suspicious-path guard under `acceptEdits`, emitting `system.permission_denied`; normal workspace paths edit smoothly.

## Redacted Fixtures Committed
- `fixtures/claude/chat_turn.jsonl`
- `fixtures/claude/work_readonly.jsonl`
- `fixtures/claude/work_resume.jsonl`
- `fixtures/claude/work_write.jsonl`
