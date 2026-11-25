# Antigravity CLI (`agy`) Swarm & Subagent Architecture Research

- **Observed binary**: `/home/agent/.local/bin/agy`
- **Observed version**: `1.5.17` (`agy --version`; brief noted `1.5.16`)
- **Host note**: Terminal sandbox is unavailable on this host (`--mode auto` falls back to default `request-review`).
- **Scope**: Local CLI commands, `agy changelog`, and on-disk builtin docs/skills/plugins under `~/.gemini/antigravity-cli/builtin/`. No web browsing performed.

---

## 1. `agy agent` / `agy agents` & Default Agents

- **`agy agent` and `agy agents` are aliases** that list **custom agents only** (not built-in subagents).
  - On this host with no custom agents configured, both exit `0` with empty stdout.
  - Machine-readable listing requires `--output-format` **before** the subcommand (`agy --output-format json agents`); passing it after (`agy agents --output-format json`) fails with exit code `1`.
  - `--agent <name>` also resolves custom agents only; passing a built-in subagent name (`--agent research`) exits `1` with `unknown agent "research" (no custom agents are available)`.
- **Custom agent discovery locations** (per `agy changelog` 1.1.0, 1.1.6, 1.2.11, 1.4.1 and `builtin/skills/migrate-agent-settings/SKILL.md`):
  - Workspace: `.agents/agents/<name>.md`
  - Global: `~/.gemini/config/agents/<name>.md`
  - Plugins: `<plugin>/agents/<name>.md` or `<plugin>/agents.json`
  - Format: Markdown with YAML frontmatter (`name`, `description`, `mainAgent`, `subagent`, `hidden`, `model`, `tools`, `inheritMcp`, `commandExecutionPolicy`) + Markdown body as system prompt.
- **Built-in subagents shipping by default** (not shown by `agy agent` / `/agents`):
  - `self` — inherits the parent agent's full configuration (tools, system prompt, model).
  - `research` — read-only exploration/research subagent; runs in a read-only sandbox with no network access.
  - `image-generator` — generates/edits images from a brief and returns saved file paths.
  - `browser` (invoked via `/browser` or `browser_subagent` tool) — Chrome DevTools MCP browser automation subagent.
  - Reserved built-in agent names cited in `builtin/skills/migrate-agent-settings/SKILL.md`: `self`, `browser`, `research`, `deepagent`, `review-agent` (whether `deepagent` and `review-agent` are invocable in CLI `1.5.17` is **UNVERIFIED**).
- **Built-in multi-agent skills & plugins on disk** (`~/.gemini/antigravity-cli/builtin/`):
  - Plugin: `builtin/plugins/swarm/` (`plugin.json` + `sidecars/swarm_board/`).
  - Skills: `native_swarm` (skill name `swarm`, `disable-model-invocation: true`), `swarm_pane`, `swarm_monitor`, `swarm_narrator`, `run-workflow`.

---

## 2. Multi-Agent Capabilities Overview

`agy` ships **three distinct multi-agent mechanisms** (plus a two-phase Planner/Executor `Orchestrator` model mode in `/model`):

1. **Native Subagents** (tool-driven parent–child tree):
   - Tools: `define_subagent`, `invoke_subagent`, `manage_subagents` (`list`, `kill`, `kill_all`), `send_message`.
   - `invoke_subagent` parameters: `TypeName`, `Role` (2–5 word title), `Prompt`, `Model` (`inherit` | `flash_lite` | `flash` | `pro`), `Workspace` (`inherit` | `branch` | `share`).
   - Runs asynchronously in the background; reactive wakeup delivers child completion/messages into parent context (no polling).
   - Workspaces: `inherit` (shared working copy), `share` (Git worktree / shared VCS repo), `branch` (isolated clone). Since `1.5.5`, worktrees include staged, unstaged, and untracked changes; non-VCS folders get isolated copies up to 100k entries / 4 GiB.
   - `manage_subagents` `kill` cascades to descendants and deletes their `branch`/`share` workspaces (preserving logs/artifacts). Deleting a conversation also cleans up its subagents and workspaces (`1.4.8`).
   - Interactive prompt syntax: `@<subagent> <message>` sends a message directly to a subagent conversation (`1.2.9`).
2. **Native `/swarm`** (coordinator + peer message board; see Section 5).
3. **Dynamic Workflows (`run_workflow`)** (`builtin/skills/run-workflow/SKILL.md`):
   - Runs an inline or file-based Python 3.8+ script with async orchestration primitives: `agent()`, `parallel(items, fn)`, `pipeline(items, fn)`, `phase(name)`, `log()`, `trajectory()`, `call_tool(name, **args)`.
   - `agent(prompt, schema, role, type_name="self", workspace="inherit", model=None)` spawns hidden **main agents** (not subagents) that must terminate by calling `finish` matching the required JSON `schema`.
   - Supports multi-turn stateful agents (`a = agent(...); await a(...)`), `workspace` (`inherit` | `branch` | `share`), and `model` (`inherit` | `flash_lite` | `flash` | `pro`).
   - Failure in one branch of `parallel()` cancels siblings; stopping the parent stops all workflow agents.

---

## 3. Non-Interactive / Print Mode (`-p` / `--print`) & Subagents

- **Subagent spawning in print mode works out of the box** (verified live):
  - Print mode exposes `define_subagent`, `invoke_subagent`, `manage_subagents`, `send_message`, and `run_workflow` in `init.tools`.
  - Print mode waits for running subagents and non-daemon background tasks before exiting (default `--print-timeout 0s` = unlimited; timeout exits code `3` with `AGY_ERROR` on stderr and `finished_reason: "print_timeout"`). Daemon processes terminate when `-p` exits (`1.2.9`).
- **Relevant CLI flags**:
  - `-p` / `--print` / `--prompt`: run non-interactively (note: `-p` consumes the next argument as the prompt, so use `-p='...'` or place flags before `-p` / omit `-p` when using `--input-format stream-json`).
  - `--output-format`: `text` (default), `json`, `stream-json`.
  - `--input-format`: `text` (default), `stream-json` (reads NDJSON from stdin, one turn per message; requires `--output-format stream-json`). Verified that messages must contain an `"event"` field (`stream input message is missing the "event" field`); exact valid `"event"` names (rejected `"invalid"` and `"user_message"`) are **UNVERIFIED**.
  - `--json-schema`: inline JSON schema or file path enforced on structured output (for `stream-json`, applied to final `result`).
  - `--print-timeout`: duration limit (default `0s`).
  - `--disable-slash-commands`: disables slash command & skill expansion in print mode.
  - `--agent`, `--model`, `--effort`, `--mode`, `--dangerously-skip-permissions`, `--sandbox`, `--settings`, `--add-dir`, `-c`/`--continue`, `-r`/`--conversation`/`--resume`.
- **Slash commands in print mode**:
  - **Read-only non-turn commands** (emit TSV or JSON without starting a turn or spending quota; verified via `agy -p "/help"`): `/agents`, `/changelog`, `/config` (`settings`), `/credits`, `/effort`, `/help`, `/hooks`, `/model`, `/permissions`, `/plugin` (requires subcommand such as `list`), `/skills`, `/usage` (`quota`).
  - **Skill expansion** (`1.1.9`): `/<skill> <args>` (including `/swarm ...`) expands in print mode unless `--disable-slash-commands` is set, recorded in `init.expanded_commands`.
  - Interactive-only commands (e.g. bare `/plugin`, `/clear`) fail explicitly with exit code `2` and name the CLI replacement.
- **Settings keys via `--settings`** (ephemeral per-session JSON object or file path; strictly validated — unknown keys exit `1` with `Error: --settings: unknown setting "<key>"`):
  - Full key set verified via `agy -p "/config" --output-format json`:
    - Execution / permissions: `agentMode` (`"auto"`), `toolPermission` (`"request-review"`), `permissions` (`null`), `allowNonWorkspaceAccess` (`false`), `enableTerminalSandbox` (`false`), `sandboxProxy` (`null`), `artifactReviewPolicy` (`"asks-for-review"`), `trustedWorkspaces` (`[...]`).
    - Prompts / models / skills: `model` (`""`), `modelProvider` (`""`), `customModelsConfig` (`null`), `orchestrator` (`null`), `disableSlashCommands` (`false`), `queuedMessages` (`"queue"`), `contextWindow` (`""`).
    - UI / misc: `altScreenMode`, `clearScrollbackOnResize`, `colorScheme`, `copyOnSelect`, `editor`, `editorMode`, `gcp`, `hideActiveItems`, `historySize`, `notifications`, `pickerGrouping`, `runningLightSpeed`, `seasonalThemesOff`, `seasonalThemesOptIn`, `showFeedbackSurvey`, `showThinking`, `showTips`, `statusLine`, `title`, `useG1Credits`, `useTerminalCursor`, `verbosity`, `vimInsertFirst`.
  - There are **no** dedicated `swarm` or `subagent` keys in `settings.json` / `--settings`.
- **JSON output shapes (verified live)**:
  - `--output-format json` (single JSON object on stdout):
    ```json
    {
      "conversation_id": "0f4715a7-25e4-4412-95ad-c5f4d679e42b",
      "status": "SUCCESS",
      "response": "OK\n",
      "duration_seconds": 1.794,
      "num_turns": 1,
      "usage": {
        "input_tokens": 10189,
        "output_tokens": 1,
        "thinking_tokens": 0,
        "cache_read_tokens": 0,
        "total_tokens": 10190
      }
    }
    ```
    - Optional fields observed/documented: `error` (string), `finished_reason` (`"print_timeout"` | `"interrupted"` | `"error"`; omitted on normal completion), `denied_actions` (`[{"action": "command", "display_name": "Bash"}]`), `command` (`{"name": "...", "data": {...}}` for read-only slash commands / `agy --output-format json agents`).
  - `--output-format stream-json` (NDJSON events: `init`, `step_update`, `result`):
    - `init`: `{"event":"init","conversation_id":"...","init":{"model":"...","cwd":"...","tools":[...],"permission_mode":"request-review|always-proceed","expanded_commands":[{"name":"...","type":"skill|system"}]}}`
    - `step_update` for subagent spawn (`step_type: "subagent"`, `tool_name: "invoke_subagent"`):
      - `ACTIVE`: `subagent_info.subagents[]` has `{type_name, role, initial_prompt}`
      - `DONE`: adds `conversation_id`, `log_uri` (`file:///.../brain/<convId>/.system_generated/logs/transcript.jsonl`), and `workspace_uris` (`["file:///..."]`)
    - Other `step_type` values observed: `user_input`, `agent_response` (with `text_delta`, `duration_seconds`, `usage`), `system_message`.
    - `result`: `{"event":"result","result":{...same fields as json output...}}`.

---

## 4. Permissions & Approvals with Subagents

- **Inheritance & sharing**:
  - `self` subagents inherit parent execution/permission configuration (`1.1.22` fixed drift).
  - In interactive sessions (and `agy acp` since `1.5.16`), approval prompts and `ask_question` prompts from nested subagents relay up to the root conversation (`1.1.1`). Approving an action "for the conversation" in either parent or subagent applies across the main conversation and all subagents (`1.4.6`).
- **Headless print mode (`-p`) behavior**:
  - Cannot prompt interactively; tools requiring approval are **soft-denied** (`1.1.3`) and reported in `denied_actions` in JSON output while still exiting `0` (`status: "SUCCESS"`, `1.1.20`, `1.1.27`).
  - Subagent `ask_question` calls are skipped automatically in `-p` so subagents don't stall (`1.3.6`). Plan/artifact reviews auto-proceed in `-p` (`1.1.28`).
- **Flag-by-flag interaction**:
  - **`--dangerously-skip-permissions`**:
    - Sets `init.permission_mode` to `"always-proceed"`.
    - **Verified live**: propagates to `self` subagents — a subagent's `run_command` auto-approved and succeeded (`no denied_actions`).
    - Per changelog `1.5.2`: subagents no longer stall ~60s on outside-workspace file reads/writes; **however**, explicit user deny rules, the system command denylist, and Gemini Enterprise admin-required review policies still block.
    - Per changelog `1.3.2`: does **not** auto-approve `/plan` implementation plans in interactive mode (use `artifactReviewPolicy` in `/config` / `--settings`).
  - **`--mode accept-edits`**:
    - `init.permission_mode` remains `"request-review"`. Auto-approves file edits unless `toolPermission` is `"strict"` (`1.5.7`), while shell commands still require approval.
    - **Verified live in `-p`**: a `self` subagent's `run_command` was soft-denied and surfaced in parent JSON as `"denied_actions":[{"action":"command","display_name":"Bash"}]`. Subagent file-edit auto-approval in `-p` under `--mode accept-edits` was not directly executed (**UNVERIFIED** live).
  - **`--mode auto`**:
    - Default mode since `1.5.7` where terminal sandbox is available (`"agentMode": "auto"`). Auto-approves file edits and safe commands; commands that would leave the terminal sandbox are reviewed by a separate reviewer agent — including for subagents and custom agents (`1.4.3`). Outside-workspace VCS edits or additive edits auto-approve (`1.5.16`), while sensitive files (`.git`, `.env`, `hooks.json`, `mcp_config.json`, etc.) still ask/deny (`1.5.17`).
    - **On this host**: emits `warning: --mode auto is not available because the terminal sandbox is not available on this host; continuing in the default mode.` Live subagent behavior on a sandbox-capable host is **UNVERIFIED** here.
  - **`--mode plan`**:
    - `init.permission_mode` remains `"request-review"` and adds `expanded_commands: [{"name":"plan","type":"system"}]`. Direct subagent write/command blocking under `--mode plan` in `-p` was not executed (**UNVERIFIED** live).
- **`run_workflow` `call_tool`**: strictly non-interactive; any call requiring ungranted approval is denied immediately (`ToolError.denied == True`).
- **Lifecycle hooks (`hooks.json`)**: `PreToolUse` supports `allow` / `deny` / `ask` / `force_ask`, `permissionOverrides`, and argument `overwrite`; whether parent `hooks.json` hooks execute inside subagent turns is **UNVERIFIED**.

---

## 5. Literal "Swarm" Feature (`/swarm`)

**A literal native swarm feature DOES exist** in `agy` (introduced as a preview in `1.5.5`, actively maintained through `1.5.17`).

- **Activation**:
  - Invoked explicitly by the user via `/swarm <task>` (builtin skill `swarm` at `~/.gemini/antigravity-cli/builtin/skills/native_swarm/SKILL.md`).
  - `disable-model-invocation: true` (`1.5.13`) prevents models from starting a swarm unprompted due to quota cost (`(Preview & Quota Heavy)`).
  - In `agy -p "/swarm ..."`, the `swarm` skill expands (`expanded_commands: [{"name":"swarm","type":"skill"}]`), and changelog `1.5.6` mentions `agy -p` runs starting a swarm. However, `swarm` did **not** appear in `stream-json` `init.tools` prior to invocation, and end-to-end headless `/swarm` worker execution was not run (**UNVERIFIED** live).
- **Architecture & Topology**:
  - **Coordinator** (the user's conversation; the only agent that talks to the user) + named **workers** (each its own conversation).
  - Workers start cold with only their public `brief`, or warm via `fork: "<member>|coordinator"` (cloning conversation history).
  - Workers can spawn their own helper workers (`swarm{action:"add"}`), and can `kill` or switch `model` only on helpers they added (coordinator can `kill`/`model` any worker).
  - Batch/sharded spawning: `n: <k>` (homogeneous copies) or `tasks: [...]` (per-worker slices) creates `<name>-1`..`<name>-<k>`; `@<name>` and `kill{name:"<name>"}` target the whole group.
  - Workspaces per worker: `workspace: "inherit"` (default, for readers/verifiers), `"share"` (shared-repo worktree), or `"branch"` (isolated clone). `kill` is permanent and deletes `share`/`branch` workspaces.
- **Tool surface**:
  - `swarm`: actions `add`, `status`, `models`, `model` (hot-swap model on a `waiting` member while keeping its conversation, e.g. on quota exhaustion), `kill`, `title`, and optional `channel` (`create`, `subscribe`, `unsubscribe`, `list`, `archive`).
  - Board tools (arrive on the turn *after* the first `swarm add`): `post_message`, `read_board`, `swarm_wait`.
- **Shared Board & Wakeup Protocol**:
  - Stored under `<appData>/brain/<coordinatorConv>/.system_generated/swarm/`:
    - `board.jsonl` — append-only NDJSON feed: `{"seq", "agent", "text", "time"}` (plus optional `channel`).
    - `members.json` — roster: `{"title", "members": {<name>: {conversation_id, model, role, wake_mode, wait_since, last_read_seq, last_nudged_seq, last_park_blocked_seq, killed}}}`.
    - `plan.json` — lightweight goal/tasks/threads file written by coordinator (`swarm_pane` skill) for the Overview UI.
    - `view.json` / `view.html` — optional narrator-generated Overview (`swarm_narrator`, superseded by built-in Overview unless requested).
    - Remote multi-machine boards: anchor `swarm.json` (`{"backend","swarm_id","db"}`) read via `<cli> swarm --json --watch <swarm_id>` (documented in `builtin/plugins/swarm/sidecars/swarm_board/README.md`).
  - Member states: `waiting` (parked in `swarm_wait`, zero token cost), `working`, `stopped` (unloaded, e.g. after restart; revived by `@mention`), `killed` (permanent).
  - Addressing: `@name`, `@<prefix>`, `@all`, `@#channel` act as wakeup doorbells (`mentions_only: true` default); `#<seq>` references earlier posts without copy-pasting; `[done]` marks completion.
- **Support Roles**:
  - **`monitor`** (`swarm_monitor/SKILL.md`): runs a `schedule` cron (`*/3 * * * *`, `IsDaemon: true`), checks `read_board{status:true}` for global stalls (all live members `waiting`/`stopped`), posts `@<member> [stall]` citing `#seq`, and auto-kills its cron to go dormant on `[done]` or 5 idle ticks.
  - **`narrator`** (`swarm_narrator/SKILL.md`): optional read-only observer maintaining `view.json` / `view.html` (replaced by built-in Overview + `swarm_pane` `plan.json` by default).
- **UI**:
  - CLI TUI: `/swarm board` (or `alt+s`), showing live `Overview` (goal/progress/threads), `Roster`, `Posts` feed, and `Message` pane; `● Swarm(<title>)` tray row under the prompt.
  - Desktop/App sidecar: builtin `swarm` plugin (`builtin/plugins/swarm/sidecars/swarm_board/`) serves a read-only HTTP API (`/api/swarm`, `/api/swarm/messages`, `/api/swarm/raw`) with Overview, Board, Members, Graph (mention replay + GIF export), and Raw tabs.

---

## 6. Commands Run & Raw Excerpts

### Commands Run

```bash
which agy; ls -la ~/.local/bin/agy; agy --version
agy --help
agy agent --help
agy agents --help
agy plugin --help
agy mcp --help
agy acp --help
agy plugin validate --help
agy models
agy agent
agy agents
agy --output-format json agents
agy agents --output-format json
agy plugin list
agy changelog
find ~/.gemini/antigravity-cli/builtin/ -type f | sort
cd /tmp && agy -p "/help"
cd /tmp && agy -p "/config" --output-format json
cd /tmp && agy -p "/permissions" --output-format json
cd /tmp && agy -p "/skills" --output-format json
cd /tmp && agy -p "/agents" --output-format json
cd /tmp && agy -p "/plugin" --output-format json
cd /tmp && agy -p "hi" --mode invalid
cd /tmp && agy -p "hi" --settings '{"unknownKeyForTest": true}' --print-timeout 5s
cd /tmp && agy -p "hi" --agent __nonexistent_agent__
cd /tmp && agy -p "Reply OK. No tools." --agent research --output-format json --model gemini-3.8-flash-low --print-timeout 20s
cd /tmp && agy -p "Reply with exactly OK and do not call any tools." --output-format json --model gemini-3.8-flash-low --print-timeout 30s
cd /tmp && agy -p "Invoke the 'research' subagent once with Role 'Echo Test' and Prompt 'Reply with exactly SUBAGENT_OK and call no tools.' Wait for its message, then reply with DONE." --output-format stream-json --model gemini-3.8-flash-low --print-timeout 60s
cd /tmp && agy -p "Reply OK. No tools." [--mode auto|--mode accept-edits|--mode plan|--dangerously-skip-permissions|--mode plan --dangerously-skip-permissions] --output-format stream-json --model gemini-3.8-flash-low --print-timeout 20s
cd /tmp && agy -p "/swarm Do NOT call any tools or start any workers. Reply only with SWARM_TEST_OK." --output-format stream-json --model gemini-3.8-flash-low --print-timeout 25s
cd /tmp && agy -p "Invoke subagent type 'self' with Role 'Cmd Tester' and Prompt 'Run the shell command: echo SUB_CMD_OK. Then report whether it succeeded or was denied.' Wait for its reply, then reply with RESULT: <succeeded or denied>." [default|--mode accept-edits|--dangerously-skip-permissions] --output-format json --model gemini-3.8-flash-low --print-timeout 45s
cd /tmp && echo '{}' | agy --input-format stream-json --output-format stream-json --model gemini-3.8-flash-low --print-timeout 10s
cd /tmp && echo '{"event":"invalid"}' | agy --input-format stream-json --output-format stream-json --model gemini-3.8-flash-low --print-timeout 10s
```

### Raw Excerpt: `agy --help`

```text
Usage of agy:
  --add-dir                       Add a directory to the workspace (repeatable) (default [])
  --agent                         Agent for the current CLI session
  -c                              Short alias for --continue
  --continue                      Continue the most recent conversation
  --conversation                  Resume a previous conversation by ID
  --dangerously-skip-permissions  Auto-approve all tool permission requests without prompting
  --disable-slash-commands        Disable slash command and skill expansion in print mode
  --effort                        Reasoning effort for the current CLI session (low|medium|high|xhigh|max)
  -i                              Short alias for --prompt-interactive
  --input-format                  Input format for print mode (text, stream-json). stream-json reads one NDJSON message per line from stdin and runs a turn for each; it requires --output-format stream-json (default text)
  --json-schema                   Optional JSON schema string or path to a schema file to enforce structured output (for stream-json, only applicable to the final result)
  --log-file                      Override CLI log file path
  --mode                          Set the agent execution mode for this session (accept-edits, auto, plan)
  --model                         Model for the current CLI session
  --new-project                   Create a new project for this session
  --output-format                 Output format for print mode (text, json, stream-json) (default text)
  -p                              Short alias for --print
  --print                         Run a single prompt non-interactively and print the response
  --print-timeout                 Optional time limit for print mode; 0 waits until the turn completes (default 0s)
  --project                       Project ID or project name for the current CLI session
  --prompt                        Alias for --print
  --prompt-interactive            Run an initial prompt interactively and continue the session
  -r                              Short alias for --conversation
  --remote-agent                  Run this session's conversations using remote agents; --project then names a remote project by ID or name, otherwise they open in this machine's default remote project
  --remote-control                Create a remote connection for the CLI session on start up
  --resume                        Alias for --conversation
  --sandbox                       Run in a sandbox with terminal restrictions enabled
  --settings                      Settings for this session only, never saved: a JSON object of settings.json keys, inline or as a file path

Available subcommands:
  acp             Start the Agent Client Protocol (ACP) stdio server
  agent           List available agents
  agents          List available agents
  changelog       Show changelog and release notes
  help            Show help for subcommands
  install         Configure environment paths and shell settings
  mcp             Manage MCP servers (add, remove, list, enable, disable)
  mic-serve       Serve this machine's microphone to a CLI on another host
  models          List available models
  plugin          Manage plugins (install, uninstall, list, enable, disable)
  plugins         Alias for plugin
  remote-control  Manage the remote-control background daemon (start, status, stop)
  update          Update CLI
```

### Raw Excerpts: `agy agent --help`, `agy plugin --help`, `agy mcp --help`

```text
Usage: agy agent [flags]

List available agents

Flags:
  -h      Show help
  --help  Show help
```

```text
Usage: agy plugin <command> [arguments]

Commands:
  list [--json]          List installed plugins
  import [source]        Import plugins from gemini or claude
  install <target>       Install a plugin (supports plugin[@marketplace])
  uninstall <name>       Uninstall a plugin
  enable <name>          Enable a plugin
  disable <name>         Disable a plugin
  validate [target] [--strict] [--json]
                         Check a plugin's manifest and files: a directory,
                         a .zip, a URL, or the plugins of a marketplace.json
                         (see validate --help)
  link <mp> <target>     Generate link to a marketplace
  help                   Show this help
```

```text
Usage: agy mcp <subcommand> [flags] [args]

Available subcommands:
  add      Add or update an MCP server configuration
  remove   Remove an MCP server configuration
  list     List all configured MCP servers
  enable   Enable an MCP server
  disable  Disable an MCP server

Run "agy mcp <subcommand> --help" for flags, argument rules, and examples.
```

### Raw Excerpt: `agy -p "/help"`

```text
Commands available in print mode:
/agents             List available custom agents
/changelog          Show release notes and changes
/config (settings)  Open settings panel
/credits            Show remaining G1 credits and purchase link
/effort             Set the reasoning effort
/help               Show available commands and keybindings
/hooks              Manage hook configurations for tool events
/model              Set a model, or run a single prompt on another model
/permissions        Manage tool permissions
/plugin             Manage, discover, install, uninstall, enable, and disable plugins
/skills             List available skills
/usage (quota)      View model quota usage
```

### Raw Excerpt: `stream-json` Subagent Events (Live Run)

```json
{"event":"step_update","step_update":{"conversation_id":"f2d485b5-9f5b-4b41-a421-04d8879f9107","step_index":2,"state":"ACTIVE","step_type":"subagent","tool_name":"invoke_subagent","subagent_info":{"subagents":[{"type_name":"research","role":"Echo Test","initial_prompt":"Reply with exactly SUBAGENT_OK and call no tools."}]}}}
{"event":"step_update","step_update":{"conversation_id":"f2d485b5-9f5b-4b41-a421-04d8879f9107","step_index":2,"state":"DONE","step_type":"subagent","tool_name":"invoke_subagent","duration_seconds":0.081334566,"subagent_info":{"subagents":[{"type_name":"research","role":"Echo Test","initial_prompt":"Reply with exactly SUBAGENT_OK and call no tools.","conversation_id":"9229b121-3f64-4219-8327-91b34201e1ea","log_uri":"file:///home/agent/.gemini/antigravity-cli/brain/9229b121-3f64-4219-8327-91b34201e1ea/.system_generated/logs/transcript.jsonl","workspace_uris":["file:///tmp"]}]}}}
```

### Raw Excerpt: Subagent Permission Test in `-p` (`--mode accept-edits` vs `--dangerously-skip-permissions`)

```json
// --mode accept-edits (subagent run_command soft-denied)
{"conversation_id":"e76b1455-d782-4785-aeef-0671f9d509a5","status":"SUCCESS","response":"I have invoked the subagent `Cmd Tester`. Waiting for its response.\n","duration_seconds":4.305765868,"num_turns":1,"usage":{"input_tokens":12565,"output_tokens":65,"thinking_tokens":0,"cache_read_tokens":8186,"total_tokens":12630},"denied_actions":[{"action":"command","display_name":"Bash"}]}

// --dangerously-skip-permissions (subagent run_command auto-approved)
{"conversation_id":"b0054f9e-af0d-4978-97cc-a7dfc9438ba9","status":"SUCCESS","response":"I have invoked the subagent with the Role `Cmd Tester`. I will wait for its response before reporting the result.\nRESULT: succeeded\n","duration_seconds":8.591200526,"num_turns":1,"usage":{"input_tokens":14768,"output_tokens":77,"thinking_tokens":0,"cache_read_tokens":16665,"total_tokens":14845}}
```

### Raw Excerpts: Key `agy changelog` Entries (Swarm & Subagents)

```text
1.5.16:
· Fixed `agy acp` stalling for 60 seconds when a subagent or workflow agent requested tool approval or asked a question in `default` or `accept-edits` mode; subagent permission requests, form prompts, and questions now forward to the editor and route your answers back to the subagent.
· Fixed `/swarm` board wakeup notifications being attributed to whichever swarm member last opened the swarm instead of `"system"`, which could cancel member-scoped timers early and crowd out coordinator instructions when a worker's conversation compacted.

1.5.14:
· Added a live `Overview` section to `/swarm board` on terminals at least 28 rows tall, showing the swarm's goal, overall task progress (`Overview · N of M tasks done` and any blocked count), and up to six workstream threads with status indicators for which workers are working, in review, waiting on a peer, failed, or done.

1.5.13:
· Fixed agents starting a swarm on their own when you hadn't typed `/swarm`, which can use far more of your quota than a single agent; the swarm skill is no longer offered to the agent, and `/swarm` works as before.

1.5.7:
· Changed the default `Agent Mode` from Default to Auto: sessions with no saved mode, including headless `-p` runs, now start in Auto wherever Auto mode is available and in Default elsewhere; to keep the previous behavior, choose Default for `Agent Mode` in `/config`, which saves `"agentMode": ""` to `settings.json`. A `Tool Permission` setting of `strict` now also takes precedence over Auto and accept-edits modes, so file edits still ask for approval under `strict`.

1.5.5:
· Added swarms as a preview: start one with `/swarm <task>` and the agent becomes a coordinator that adds worker agents, each in its own conversation, which work on the task in parallel and collaborate through a shared message board; workers can be forked from an existing member's conversation, run on any model in the `/model` picker, and pause instead of retrying when their model runs out of quota, and a monitor worker alerts the coordinator when the whole swarm stalls. `/swarm` is labeled `(Preview & Quota Heavy)` in the `/` menu because every worker is a separate agent that uses your quota.
· Added `/swarm board`, a full-screen live view of the current swarm that also opens with `alt+s` (rebindable as `swarm.board`)...
· Fixed subagents and swarm workers that get their own copy of a Git repository starting from the last commit and losing your uncommitted work; their worktree now includes your staged, unstaged, and untracked changes, and agents outside version control can give a subagent or worker an isolated copy of the workspace folder, for folders up to 100,000 entries and 4 GiB.

1.5.2:
· Fixed subagents stalling for about 60 seconds on file permissions under `--dangerously-skip-permissions`, so reads and writes outside the workspace now go through without a prompt, and headless `-p` runs with the flag no longer wait on any remaining interaction, while your explicit deny rules still apply.

1.4.6:
· Improved permission prompts so that allowing an action for the conversation, in the main agent or in a subagent, applies across the main conversation and all of its subagents instead of asking again for the same action.

1.4.3:
· Fixed subagents and custom agents in Auto mode asking you to approve every command that would leave the terminal sandbox; like the main agent's, their commands are now first reviewed by a separate agent, so safe commands run without asking and risky ones still prompt you.
```

---

## 7. Explicitly UNVERIFIED Items

- **`--input-format stream-json` valid `"event"` names**: verified that `"event"` is required and `"invalid"` / `"user_message"` are ignored with a warning; exact accepted event names were not confirmed.
- **Headless `/swarm` execution end-to-end**: `/swarm` expands as a skill in `agy -p`, and changelog `1.5.6` references `agy -p` runs starting a swarm, but `swarm` did not appear in `init.tools` before invocation and a live `-p` swarm spawn was not executed.
- **`--mode auto` subagent behavior on a sandbox-capable host**: this host lacks terminal sandbox support, causing `--mode auto` to fall back to `request-review`.
- **Subagent file edits under `--mode accept-edits` and `--mode plan` in `-p`**: only `run_command` was tested live; file-write behavior under those two modes in `-p` was not directly executed.
- **`hooks.json` execution inside subagents**: `hooks.json` supports `PreToolUse` permission decisions, but whether parent hooks fire on subagent tool calls was not tested.
- **Built-in reserved names `deepagent` and `review-agent`**: listed as reserved in `migrate-agent-settings/SKILL.md`, but CLI `1.5.17` invocability was not tested.
