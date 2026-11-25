# Phase 0 CLI probes

Captured 2026-11-25. Architecture authority: `docs/design/001-architecture.md` (unchanged).

## Method and limits

`python3 scripts/probe/probe.py` runs the installed binaries from an empty `/tmp/cockpit-probe-*` directory. Each child has Linux Landlock filesystem write restrictions: only that scratch directory is writable. XDG config/cache/data/state and TMPDIR point inside it; HOME and CODEX_HOME remain unchanged. The harness does not read or copy credentials; native CLI authentication remains native. Raw stdout/stderr and command/exit/timeout metadata are retained separately under `fixtures/<cli>/`. Network prompts contain only the literal probe requests, never repository contents. Native helper processes are terminated with their process group; no service is deliberately started.

The first run accidentally accepted the inherited TMPDIR, creating its scratch under `/srv/agent-services/hermes/home-dot-hermes/cache/scratch` rather than standard `/tmp`. Its TemporaryDirectory cleanup completed normally; there was no manual inspection of that location. The harness was corrected to explicitly use `/tmp`, and all retained baseline fixtures were overwritten by that corrected run. This was a guardrail deviation; it is not hidden by the rerun.

Filesystem isolation intentionally causes write failures in tools that require home session/log state. Those failures are evidence of this probe environment, not proof the CLIs normally fail. `bwrap --ro-bind / / --dev /dev --proc /proc -- /bin/true` was also tried as a containment check and failed: `bwrap: setting up uid map: Permission denied`. No packages were installed.

Observed versions: agy language server `1.5.17` (native stderr), `codex-cli 0.163.0`, `opencode v2.2.6`.

## Exact invocations and outcomes

Every command below was executed by the harness, or by importing its `capture` helper for the supplemental probes. Cwd is the scratch path recorded in the linked metadata. A timeout is a failed observation even when termination yields exit 0.

| Probe | Exact command | Result | Metadata |
| --- | --- | --- | --- |
| agy/config | `/home/agent/.local/bin/agy -p /config --output-format json` | exit 0 | [metadata](../../fixtures/agy/config.meta.json) |
| agy/help | `/home/agent/.local/bin/agy --help` | exit 0 | [metadata](../../fixtures/agy/help.meta.json) |
| agy/json | `/home/agent/.local/bin/agy -p 'Reply with exactly OK' --output-format json` | exit 0 | [metadata](../../fixtures/agy/json.meta.json) |
| agy/models | `/home/agent/.local/bin/agy models` | exit 0 | [metadata](../../fixtures/agy/models.meta.json) |
| agy/stream-json | `/home/agent/.local/bin/agy -p 'Reply with exactly OK' --output-format stream-json` | exit 0 | [metadata](../../fixtures/agy/stream-json.meta.json) |
| agy/subagent | `/home/agent/.local/bin/agy -p 'Invoke the '"'"'research'"'"' subagent once with Role '"'"'Echo'"'"' and Prompt '"'"'Reply with exactly SUBAGENT_OK'"'"'. Then reply DONE.' --output-format stream-json` | exit 0 | [metadata](../../fixtures/agy/subagent.meta.json) |
| codex/ephemeral-turn | `/opt/node-v22/bin/codex exec --json --ephemeral --ignore-user-config --ignore-rules --skip-git-repo-check -c 'log_dir="/tmp/cockpit-probe-codex-6x2gr_si/logs"' -c 'sqlite_home="/tmp/cockpit-probe-codex-6x2gr_si/state"' -C /tmp/cockpit-probe-codex-6x2gr_si 'Reply with exactly OK'` | exit 0; timeout | [metadata](../../fixtures/codex/ephemeral-turn.meta.json) |
| codex/help | `/opt/node-v22/bin/codex exec --help` | exit 0 | [metadata](../../fixtures/codex/help.meta.json) |
| codex/resume-help | `/opt/node-v22/bin/codex exec resume --help` | exit 0 | [metadata](../../fixtures/codex/resume-help.meta.json) |
| codex/turn | `/opt/node-v22/bin/codex exec --json --skip-git-repo-check -C /tmp/cockpit-probe-tgun4h_z 'Reply with exactly OK'` | exit 1 | [metadata](../../fixtures/codex/turn.meta.json) |
| codex/version | `/opt/node-v22/bin/codex --version` | exit 0 | [metadata](../../fixtures/codex/version.meta.json) |
| opencode/help | `/home/agent/.opencode/bin/opencode run --format json --help` | exit 0 | [metadata](../../fixtures/opencode/help.meta.json) |
| opencode/models | `/home/agent/.opencode/bin/opencode models` | exit 1 | [metadata](../../fixtures/opencode/models.meta.json) |
| opencode/standalone-turn | `/home/agent/.opencode/bin/opencode run --standalone --format json 'Reply with exactly OK'` | exit 1 | [metadata](../../fixtures/opencode/standalone-turn.meta.json) |
| opencode/stats-help | `/home/agent/.opencode/bin/opencode stats --help` | exit 0 | [metadata](../../fixtures/opencode/stats-help.meta.json) |
| opencode/turn | `/home/agent/.opencode/bin/opencode run --format json 'Reply with exactly OK'` | exit 1 | [metadata](../../fixtures/opencode/turn.meta.json) |
| opencode/version | `/home/agent/.opencode/bin/opencode --version` | exit 0 | [metadata](../../fixtures/opencode/version.meta.json) |
| ollama/tags | `curl -sS --max-time 5 http://localhost:11434/api/tags` | exit 7 | [metadata](../../fixtures/ollama/tags.meta.json) |

## Observed wire shapes

### agy JSON and stream-json

The final JSON response is verbatim:

```json
{"conversation_id":"83035eb6-4a6e-4b46-b035-8ae6f80fcbc3","status":"SUCCESS","response":"OK\n","duration_seconds":3.515928279,"num_turns":1,"usage":{"input_tokens":10199,"output_tokens":23,"thinking_tokens":21,"cache_read_tokens":0,"total_tokens":10222}}
```

The stream has an `init` with top-level `conversation_id` and `init.cwd`, then `step_update` objects and a terminal `result`. The following observed records are verbatim (the full init, including its tool inventory, is in the raw fixture):

```jsonl
{"event":"step_update","step_update":{"conversation_id":"79a57b13-c563-4e2c-bb04-ae7a1091f51d","step_index":0,"state":"DONE","step_type":"user_input"}}
{"event":"step_update","step_update":{"conversation_id":"79a57b13-c563-4e2c-bb04-ae7a1091f51d","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"OK"}}
{"event":"step_update","step_update":{"conversation_id":"79a57b13-c563-4e2c-bb04-ae7a1091f51d","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"\n","duration_seconds":2.695997354,"usage":{"input_tokens":10203,"output_tokens":24,"thinking_tokens":22,"cache_read_tokens":0,"total_tokens":10227}}}
{"event":"result","result":{"conversation_id":"79a57b13-c563-4e2c-bb04-ae7a1091f51d","status":"SUCCESS","response":"OK\n","duration_seconds":2.727939945,"num_turns":1,"usage":{"input_tokens":10203,"output_tokens":24,"thinking_tokens":22,"cache_read_tokens":0,"total_tokens":10227}}}
```

`text_delta` arrives incrementally on `step_type: "agent_response"`, including a final newline on the DONE step. Do not append `result.response` again after deltas. Reasoning-token counts are present as `thinking_tokens`; this run did not expose a reasoning-text delta. `input_tokens`, `output_tokens`, `thinking_tokens`, `cache_read_tokens`, and `total_tokens` appear in step usage and terminal aggregate usage. There is no observed cache-write count. Preserve the raw usage instead of assuming cache accounting matches another provider.

The subagent probe really invoked the tool once. These records are verbatim:

```jsonl
{"event":"step_update","step_update":{"conversation_id":"bcd1b60d-23c7-4bfc-9570-da07642b83ba","step_index":2,"state":"ACTIVE","step_type":"subagent","tool_name":"invoke_subagent","subagent_info":{"subagents":[{"type_name":"research","role":"Echo","initial_prompt":"Reply with exactly SUBAGENT_OK"}]}}}
{"event":"step_update","step_update":{"conversation_id":"bcd1b60d-23c7-4bfc-9570-da07642b83ba","step_index":2,"state":"ERROR","step_type":"subagent","tool_name":"invoke_subagent","duration_seconds":0.818079564,"subagent_info":{"subagents":[{"type_name":"research","role":"Echo","initial_prompt":"Reply with exactly SUBAGENT_OK"}]}}}
```

The native subagent failed while creating its home `brain` namespace (permission denied under the write restriction). No `SUBAGENT_OK` or successful `DONE` was produced. The outer turn still reports `status: "SUCCESS"`: tool ERROR and turn status are distinct. `subagent_info.subagents[]` has `type_name`, `role`, `initial_prompt`; successful subagent `conversation_id`, `log_uri`, and `workspace_uris` were not observed. Native step records have no explicit call ID: a normalizer can derive one from conversation ID plus step index.

`agy models` returned tab-separated model ID/display-name lines; [raw model catalog](../../fixtures/agy/models.stdout.txt). `/config` returned JSON with `command.data.config`; [raw settings keys](../../fixtures/agy/config.stdout.txt). It includes `permissions`, `toolPermission`, `allowNonWorkspaceAccess`, `enableTerminalSandbox`, and `disableSlashCommands`, but no proof of their strict tool-suppression behavior or ephemeral MCP schema. Help explicitly describes `--settings` as session-only and `--disable-slash-commands` as disabling command/skill expansion. The successful literal `/config` probe demonstrates slash expansion is enabled by default.

### Codex

The required baseline emitted no JSONL. Its stderr is verbatim:

```text
WARNING: failed to clean up stale arg0 temp dirs: Permission denied (os error 13)
WARNING: proceeding, even though we could not create PATH aliases: Permission denied (os error 13) at path "/home/agent/.codex/tmp/arg0-linux/codex-arg01bSlpO"
Reading additional input from stdin...
Error: failed to initialize in-process app-server client: Permission denied (os error 13)
```

A supplemental `--ephemeral --ignore-user-config --ignore-rules` turn with `log_dir` and `sqlite_home` pointed into `/tmp` also emitted no JSONL and timed out at 45 seconds. Therefore no thread ID field, delta/completed-item distinction, usage/cache field, or tool-event shape is claimed verified. Empty stdout is retained honestly; the parser can normalize a process failure from captured stderr, but cannot prove a success JSON schema.

### OpenCode

Both baseline and private `--standalone` turns returned the same observed error shape (baseline verbatim):

```jsonl
{"type":"error","timestamp":1795633115903,"sessionID":"","error":{"type":"unknown","message":"PermissionDenied: ChildProcess.spawn (/home/agent/.opencode/bin/opencode serve --stdio --port 0)"}}
```

`sessionID` exists but is empty on this launch failure. `models` also failed spawning its helper; no actual catalog, token usage, successful text event, or tool event was observed. The private helper spawn was denied before it could start. `--standalone` is the documented private-server mode; the baseline default attempts a background service, so production probes should use private mode and terminate helpers. The required baseline was confined and did not successfully launch a background service.

### Ollama

`GET http://localhost:11434/api/tags` exited 7:

```text
curl: (7) Failed to connect to localhost port 11434 after 0 ms: Couldn't connect to server
```

No local server was reachable. Per the task, no local service was started, and `/v1/chat/completions` SSE/usage is still unverified. No keyed endpoint credentials or private endpoint config were read.

## Every architecture VERIFY item

| Architecture location and VERIFY question | Answer / evidence / remaining uncertainty |
| --- | --- |
| §1 target desktop OS/display stack, Linux WebKitGTK, Wayland/NVIDIA, macOS | Target is already answered in §11: Windows first, WebView2. Actual desktop launch/WebView2 is unverified on this Linux host. Linux desktop check failed in glib-sys 0.18.1 because `pkg-config` could not be found, before GTK/WebKit detection; WebKitGTK 4.1 availability remains unknown. Exact invocation: `PKG_CONFIG_ALLOW_SYSTEM_CFLAGS=1 pkg-config --libs --cflags glib-2.0 'glib-2.0 >= 2.70'`. Wayland/NVIDIA and macOS were not exercised. |
| §2 Codex exact JSONL, UUID/session field, streaming vs completed items, usage/cache, tool shapes | Still unverified: required turn blocked initializing app-server; ephemeral supplemental timed out with empty stdout. Captured failures and full help are evidence, not invented success events. |
| §2 Codex resume sandbox/cwd inheritance or overrides | Still unverified: no usable captured session to resume. Resume help has `--all` (disables cwd filtering), `--config`, `--json`, `--ephemeral`; unlike exec help it exposes neither `-C` nor `-s`. This contradicts any assumption those direct flags are accepted after `resume`; actual inheritance and config overrides require a successful future probe. |
| §2 Codex exact `-c mcp_servers.*` TOML syntax | Only general dotted-path/TOML override grammar is verified by verbatim help. Exact MCP object/transport/auth syntax and functioning injection remain unverified; no broker/server is started in Phase 0. |
| §2 Codex full built-in tool disable | Still unverified. Exec documents read-only sandbox, ephemeral, ignore-config and ignore-rules; none documents strict disabling of every filesystem/shell tool. Read-only is not equivalent to tool suppression. |
| §2 Codex enumerate models | Still unverified: exec help has model selection but no catalog command; no undocumented API guessed. |
| §2 OpenCode JSON stream incremental/final, session ID, usage | Observed error JSON only: `type`, `timestamp`, `sessionID`, `error.type`, `error.message`. Empty failure `sessionID` cannot establish successful resume IDs; normal deltas/final/usage remain unverified because helper spawn was denied. |
| §2 OpenCode large/multiline prompt stdin vs argument | Help verifies variadic `message...` argument and `--file`; large/multiline stdin behavior unverified because successful turn is unavailable. |
| §2 OpenCode cwd vs flag | Run help has no cwd flag; process cwd was empty `/tmp`. Effective successful workspace selection remains unverified. |
| §2 OpenCode ephemeral MCP registration | Still unverified: run help does not expose a per-session MCP flag, and config schema was not guessed or changed. |
| §2 OpenCode Chat-mode tool suppression | Still unverified: help offers `--agent`, `--auto` and private mode, but no strict all-tools-off flag. |
| §2 agy stream-json and input-format stream-json schemas, conversation, deltas, tools, usage | Output schema verified above and in raw fixtures: top-level init conversation ID; nested step_update text_delta, subagent tool/state/info; final result usage. Reasoning text and successful subagent IDs/results unverified. Input-format stream-json was not exercised; help documents NDJSON-per-line plus required output-format stream-json, but accepted input envelope is unverified. |
| §2 agy workspace cwd vs add-dir | Verified init.cwd equals the empty process scratch directory. Help says add-dir adds a workspace directory. Additional-root inclusion semantics unverified; no repo was attached. |
| §2 agy accepted settings keys for ephemeral MCP / Chat tools | `/config` keys and session-only settings flag captured. Exact MCP setting and strict suppression are still unverified; no home config edits or server injection attempted. |
| §2 agy whether always disable slash commands | Help and `/config` prove expansion exists and can be disabled. Recommended for literal user-text forwarding unless slash handling is deliberately intended. Whether it must always be passed is a policy decision, not a wire-schema fact; no architecture change made. |
| §2 Ollama keyed base URL, auth header, model IDs, usage | Still unverified: no keyed endpoint details were supplied and credential/config inspection is forbidden. §11 states bearer API key/OpenAI-compatible family; actual endpoint/model/usage remain unobserved. |
| §2 local Ollama SSE usage on installed version | Still unverified: connection refused at localhost:11434; no server started. |
| §5 exact ephemeral MCP per CLI | Still unverified for all three: only Codex generic TOML override and agy session settings help observed, no server/broker configured. Duplicate references in §2 covered above. |
| §6 strict filesystem/shell tool suppression agy/Codex/OpenCode | Still unverified for all three. Empty cwd, read-only enforcement and documented sandbox flags do not demonstrate tool absence. See each provider row; avoid claiming a verified Chat boundary. |
| §7 token/cache fields Codex/OpenCode (+stats)/agy/Ollama | agy exact observed keys listed above. Codex/OpenCode successful usage unavailable, Ollama absent. `opencode stats --help` captured flags but actual stats not run (would inspect unrelated stored history); its usage output remains unverified. |
| §8 Google announced date, terms, OAuth/token, native/OpenAI/harness protocol, caches, Work tools | Deferred/still unverified by design: no announcement/auth/API investigation is part of this local Phase 0 probe. Architecture explicitly forbids dependence on the tentative early-Dec date. No claim that access has launched. |

## Verbatim CLI flags

### `codex exec --help`

```text
Run Codex non-interactively

Usage: codex exec [OPTIONS] [PROMPT]
       codex exec [OPTIONS] <COMMAND> [ARGS]

Commands:
  resume  Resume a previous session by id or pick the most recent with --last
  fork    Fork a previous session by id into a new session
  review  Run a code review against the current repository
  help    Print this message or the help of the given subcommand(s)

Arguments:
  [PROMPT]
          Initial instructions for the agent. If not provided as an argument (or if `-` is used),
          instructions are read from stdin. If stdin is piped and a prompt is also provided, stdin
          is appended as a `<stdin>` block

Options:
  -c, --config <key=value>
          Override a configuration value that would otherwise be loaded from `~/.codex/config.toml`.
          Use a dotted path (`foo.bar.baz`) to override nested values. The `value` portion is parsed
          as TOML. If it fails to parse as TOML, the raw string is used as a literal.
          
          Examples: - `-c model="o3"` - `-c 'sandbox_permissions=["disk-full-read-access"]'` - `-c
          shell_environment_policy.inherit=all`

      --enable <FEATURE>
          Enable a feature (repeatable). Equivalent to `-c features.<name>=true`

      --disable <FEATURE>
          Disable a feature (repeatable). Equivalent to `-c features.<name>=false`

      --strict-config
          Error out when config.toml contains fields that are not recognized by this version of
          Codex

  -i, --image <FILE>...
          Optional image(s) to attach to the initial prompt

  -m, --model <MODEL>
          Model the agent should use

      --oss
          Use open-source provider

      --local-provider <OSS_PROVIDER>
          Specify which local provider to use (lmstudio or ollama). If not specified with --oss,
          will use config default or show selection

  -p, --profile <CONFIG_PROFILE_V2>
          Layer $CODEX_HOME/<name>.config.toml on top of the base user config

  -s, --sandbox <SANDBOX_MODE>
          Select the sandbox policy to use when executing model-generated shell commands
          
          [possible values: read-only, workspace-write, danger-full-access]

      --approve-for-me
          Route approval requests through automatic review using the workspace-write sandbox

      --dangerously-bypass-approvals-and-sandbox
          Skip all confirmation prompts and execute commands without sandboxing. EXTREMELY
          DANGEROUS. Intended solely for running in environments that are externally sandboxed

      --dangerously-bypass-hook-trust
          Run enabled hooks without requiring persisted hook trust for this invocation. DANGEROUS.
          Intended only for automation that already vets hook sources

  -C, --cd <DIR>
          Tell the agent to use the specified directory as its working root

      --worktree
          Run the session in a new managed Git worktree

      --add-dir <DIR>
          Additional directories that should be writable alongside the primary workspace

      --thread-source <SOURCE>
          Source classification for newly created or forked threads

      --cyber-access-program <PROGRAM>
          Request an experimental Cyber access program for this turn (OpenAI provider only). Omit to
          use server defaults. Not supported with review; fork requires a prompt
          
          [possible values: standard, daybreak_blue, daybreak_red]

      --skip-git-repo-check
          Allow running Codex outside a Git repository

      --ephemeral
          Run without persisting session files to disk

      --ignore-user-config
          Do not load `$CODEX_HOME/config.toml`; auth still uses `CODEX_HOME`

      --ignore-rules
          Do not load user or project execpolicy `.rules` files

      --output-schema <FILE>
          Path to a JSON Schema file describing the model's final response shape

      --color <COLOR>
          Specifies color settings for use in the output
          
          [default: auto]
          [possible values: always, never, auto]

      --json
          Print events to stdout as JSONL

  -o, --output-last-message <FILE>
          Specifies file where the last message from the agent should be written

  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version
```

### `codex exec resume --help`

```text
Resume a previous session by id or pick the most recent with --last

Usage: codex exec resume [OPTIONS] [SESSION_ID] [PROMPT]

Arguments:
  [SESSION_ID]
          Conversation/session id (UUID) or thread name. UUIDs take precedence if it parses. If
          omitted, use --last to pick the most recent recorded session

  [PROMPT]
          Prompt to send after resuming the session. If `-` is used, read from stdin

Options:
  -c, --config <key=value>
          Override a configuration value that would otherwise be loaded from `~/.codex/config.toml`.
          Use a dotted path (`foo.bar.baz`) to override nested values. The `value` portion is parsed
          as TOML. If it fails to parse as TOML, the raw string is used as a literal.
          
          Examples: - `-c model="o3"` - `-c 'sandbox_permissions=["disk-full-read-access"]'` - `-c
          shell_environment_policy.inherit=all`

      --last
          Resume the most recent recorded session (newest) without specifying an id

      --all
          Show all sessions (disables cwd filtering)

      --enable <FEATURE>
          Enable a feature (repeatable). Equivalent to `-c features.<name>=true`

      --disable <FEATURE>
          Disable a feature (repeatable). Equivalent to `-c features.<name>=false`

  -i, --image <FILE>
          Optional image(s) to attach to the prompt sent after resuming

      --strict-config
          Error out when config.toml contains fields that are not recognized by this version of
          Codex

  -m, --model <MODEL>
          Model the agent should use

      --dangerously-bypass-approvals-and-sandbox
          Skip all confirmation prompts and execute commands without sandboxing. EXTREMELY
          DANGEROUS. Intended solely for running in environments that are externally sandboxed

      --dangerously-bypass-hook-trust
          Run enabled hooks without requiring persisted hook trust for this invocation. DANGEROUS.
          Intended only for automation that already vets hook sources

      --worktree
          Run the session in a new managed Git worktree

      --thread-source <SOURCE>
          Source classification for newly created or forked threads

      --cyber-access-program <PROGRAM>
          Request an experimental Cyber access program for this turn (OpenAI provider only). Omit to
          use server defaults. Not supported with review; fork requires a prompt
          
          [possible values: standard, daybreak_blue, daybreak_red]

      --skip-git-repo-check
          Allow running Codex outside a Git repository

      --ephemeral
          Run without persisting session files to disk

      --ignore-user-config
          Do not load `$CODEX_HOME/config.toml`; auth still uses `CODEX_HOME`

      --ignore-rules
          Do not load user or project execpolicy `.rules` files

      --output-schema <FILE>
          Path to a JSON Schema file describing the model's final response shape

      --json
          Print events to stdout as JSONL

  -o, --output-last-message <FILE>
          Specifies file where the last message from the agent should be written

  -h, --help
          Print help (see a summary with '-h')
```

### `opencode run --format json --help`

```text
DESCRIPTION
  Run OpenCode with a message

USAGE
  opencode run [flags] [<message...>]

ARGUMENTS
  message... string    Message to send (optional)

FLAGS
  --continue, -c            Continue the last session
  --session, -s string      Session ID to continue, or to create if it does not exist
  --fork                    Fork the session before continuing
  --worktree, -w [=name]    Start a new session in a new git worktree, optionally with this name
  --model, -m string        Model to use in the format provider/model#variant
  --agent string            Agent to use
  --format choice           Output format (choices: default, json)
  --file, -f string         File to attach to the message
  --title string            Session title
  --archived                Create the session archived so it stays out of session lists (useful for scripted or CI runs)
  --thinking                Show thinking blocks
  --auto                    Auto-approve permissions that are not explicitly denied

GLOBAL FLAGS
  --help, -h                                                          Show help information
  --version, -v                                                       Show version information
  --wizard                                                            Start wizard mode for a command
  --completions <bash|zsh|fish|powershell|sh|pwsh>                    Print shell completion script (choices: bash, zsh, fish, powershell, sh, pwsh)
  --log-level <all|trace|debug|info|warn|warning|error|fatal|none>    Sets the minimum log level (choices: all, trace, debug, info, warn, warning, error, fatal, none)
  --print-logs                                                        Print logs to stderr (server logs require --standalone)
  --standalone                                                        Run with a private server instead of the background service
  --server string                                                     Connect to a server URL instead of the background service
```

### `opencode stats --help`

```text
DESCRIPTION
  Show shareable usage statistics

USAGE
  opencode stats [flags]

FLAGS
  --days integer      Show the last N days; 0 means today
  --year integer      Show a calendar year
  --all               Show lifetime statistics
  --project string    Filter by project ID, or use "." for the current project
  --models            Show model usage
  --tools             Show tool reliability
  --cost              Show cost and token details
  --full              Show every detailed section
  --limit integer     Number of rows in detailed sections
  --json              Output statistics as JSON

GLOBAL FLAGS
  --help, -h                                                          Show help information
  --version, -v                                                       Show version information
  --wizard                                                            Start wizard mode for a command
  --completions <bash|zsh|fish|powershell|sh|pwsh>                    Print shell completion script (choices: bash, zsh, fish, powershell, sh, pwsh)
  --log-level <all|trace|debug|info|warn|warning|error|fatal|none>    Sets the minimum log level (choices: all, trace, debug, info, warn, warning, error, fatal, none)
  --print-logs                                                        Print logs to stderr (server logs require --standalone)
  --standalone                                                        Run with a private server instead of the background service
  --server string                                                     Connect to a server URL instead of the background service
```

All other help, full diagnostics, exact settings/catalog data and raw events remain in the adjacent fixture tree. No output was redacted or synthesized.

## Supplemental probes (Mira, 2026-11-25, post-Codex-run)

The Phase 0 harness's filesystem isolation (read-only outside scratch dirs) blocked Codex's
session init and OpenCode's helper-process spawn, producing the error-only fixtures above.
Re-run without that isolation, both CLIs work fine on this host:

- `codex exec --json --skip-git-repo-check -m gpt-6.1-sol -c model_reasoning_effort=low "..."` ->
  `fixtures/codex/supplemental-turn.jsonl`. Observed shapes: `thread.started` (`thread_id` UUID),
  `turn.started`, `item.completed` with `item.type == "agent_message"` and `item.text`, and
  `turn.completed` with `usage{input_tokens, cached_input_tokens, cache_write_input_tokens,
  output_tokens, reasoning_output_tokens}`. No incremental text deltas observed in a plain turn;
  resume-model session continuity still unverified.
- `opencode run --format json "..."` -> `fixtures/opencode/supplemental-turn.jsonl`. Observed
  shapes: `step_start`; `text` (part with `text`, `time.start/end`); `step_finish` with
  `part.reason == "stop"` and `part.tokens{input, output, reasoning, cache{read, write}}` plus
  `cost`. `sessionID` is populated on all events. No error path observed.

Usage field mapping for the adapters: codex `usage.cached_input_tokens` -> `cache_read_tokens`,
`cache_write_input_tokens` -> `cache_write_input_tokens`; opencode `tokens.cache.read` / `.write`
map the same way. `reasoning`/`reasoning_output_tokens` map to `reasoning_tokens`.

## Supplemental probes 2 (Mira, 2026-11-25, fixed harness)

Root-caused the Phase 0 probe failures: the harness's Landlock confinement blocked Codex's
session init (`~/.codex` unwritable) and OpenCode's helper-process spawn entirely. Fixes in
`scripts/probe/probe.py`: Codex probes now get `~/.codex` writable; OpenCode probes run
unconfined (spawn incompatible with Landlock); cloud Ollama probes authenticate with
`$OLLAMA_API_KEY` (placeholder recorded in meta, key never written to fixtures).

Results after fix (all committed under `fixtures/`):

- **codex turn**: exit 0, 345 B JSONL — `thread.started` (`thread_id`),
  `turn.started`, `item.completed`/`agent_message`, `turn.completed` with
  `usage{input_tokens, cached_input_tokens, cache_write_input_tokens, output_tokens,
  reasoning_output_tokens}`. Identical shape for `--ephemeral` turn.
- **opencode turn / standalone-turn**: exit 0, 1023 B JSONL — `step_start`,
  `text` (`text`, `time.start/end`), `step_finish` with `reason="stop"`,
  `cost` (float USD), `tokens{input, output, reasoning, cache{read, write}}`.
  `sessionID` populated on every event. `opencode models` exit 0, catalog includes
  GLM/DeepSeek/others via Fireworks.
- **ollama cloud (keyed)**: `GET https://ollama.com/api/tags` and
  `POST /api/chat` both work with `Authorization: Bearer $OLLAMA_API_KEY`.
  `/api/chat` returns `prompt_eval_count`, `prompt_eval_cached_count` (cache hits),
  `eval_count`. OpenAI-compatible surface also confirmed:
  `POST https://ollama.com/v1/chat/completions` → `usage.prompt_tokens_details.cached_tokens`,
  and `GET /v1/models` lists the hosted catalog (glm-5.3, deepseek-v4.1-flash,
  kimi-k3.1-pro, mistral-large-4, ...). Adapter can target either native `/api/chat`
  (richest usage fields) or `/v1/chat/completions` (OpenAI-compatible, one code path).
- Local (unkeyed) Ollama at 127.0.0.1:11434 still connection-refused; nothing was started.

Unchanged unknowns: codex `resume` behavior, strict tool suppression, ephemeral MCP
injection syntax per CLI, Gemini direct-API surface, mid-stream delta shapes for
codex/opencode (both probes produced single-shot items only).
