# Cockpit

[Development handoff and next steps](docs/tasks/cockpit-handoff.md) · December 11, 2026

A standalone desktop chat harness that sits in front of the AI CLIs/APIs Nathan already
pays for, instead of keeping 3-4 terminal windows open. One UI, many backends, shared
memory and a shared working tree.

## Remote development

[Set up a persistent Linux dev box and Windows SSH client](docs/deploy/dev-box.md).
The desktop can reconnect to an existing run after a network change. The server
owns the project files and executes provider calls. To exercise the network
switch fixture after installing UI dependencies, run `node --test ui/remote.test.mjs`.

## Windows desktop

Run the x64 setup EXE for a per-user installation. Setup can download the
Microsoft Edge WebView2 runtime if missing. For the portable build, extract
the entire ZIP and run `cockpit-desktop.exe` alongside `cockpitd.exe` and
any bundled DLLs. Portable builds still use the normal user data directory.
Local builds are unsigned unless you configure code signing.

On first launch, take the six-step tour or select **Skip tour** to go
straight to provider setup. The tour covers model handoffs, memory,
cross-provider delegation, swarms, projects and skill chains in Workflows.
On local Windows connections, selecting a provider marked **Install CLI**
starts its installer in PowerShell and rechecks the connection. Antigravity,
Codex and Claude Code use their official Windows scripts. OpenCode uses npm.
Remote daemons and custom binary paths require separate installation.

Antigravity defaults to ACP. Run `agy` on the daemon host to sign in.
For Codex, run
`codex login` on the machine running the daemon, and select **Check again**.
Restart the daemon if PATH changed. The login check uses only the exit
status of `codex login status`. A successful check does not guarantee quota
or access to every model. Select a model for the current chat or open
**Configure providers**. Reopen onboarding from **Providers → Setup guide**
and select **Replay tour** to revisit the walkthrough.
The optional Node.js runtime for `consult.mjs` is installed separately.

To rebuild on Windows x64 with Node.js 22+, npm, and a native Rust toolchain,
run `./scripts/build-windows.ps1` from PowerShell. The script installs locked
UI dependencies, checks and builds the UI, builds both Rust executables,
then produces the portable ZIP, NSIS installer and SHA256SUMS.txt under
`target/release/bundle`. Packaging uses a separate Tauri config so development
builds do not require a prebuilt release daemon.

### Windows updates

Pushes to `main` build an installer and portable ZIP and publish a GitHub release tagged
`v0.1.<workflow run number>`. The workflow needs GitHub Actions enabled
and permission to write repository contents.

Open **Settings → Check for updates → Install and restart** on Windows.
Cockpit reads the public [latest release](https://github.com/0xBernard/cockpit/releases/latest)
without signing in. It reuses an installer from Downloads only if the size
and SHA-256 digest match the release asset. Otherwise it fetches a new copy.
The installer runs from the app cache and reopens Cockpit on success.
These builds are unsigned. Installing from a portable copy starts a per-user
installation and leaves the portable folder unchanged.

### Direct ChatGPT access

On Windows, open **Providers → ChatGPT → Continue with ChatGPT** to authorize
a single registration through the system browser. This preview uses the
[direct ChatGPT plan flow](https://developers.openai.com/siwc/token-sharing-open-source/sign-in).
It needs eligible plan access. The app stores credentials protected with
Windows DPAPI under `%LOCALAPPDATA%\Cockpit\identity`. Local Cockpit instances
under the same Windows user share this registration. Signing out attempts
revocation and retains the client, subject and host IDs for reauthorization.
Signing in is available on local desktop connections only. Never share the
daemon token or expose the daemon to untrusted clients.

The direct adapter lists account models and streams text from the public
Responses API with `store:false`. It supports Cockpit file and role tools,
has no automatic fallback to API billing, and currently excludes attachments.
The Codex CLI remains independently selectable.

## Swarms and driver changes

Type `/swarm` in the composer (or type `/s` then Tab). For example, try
`/swarm Review onboarding, persistence, cancellation and the installation flow. Give each area its own worker and verify the findings.`

- The current model creates a plan with **2–16 workers and 1–8 verifiers**.
  The current model coordinates and summarizes. To choose other models, use
  **Board → Assign role** and give each role a name, model and instructions.
  Save the roster under **Team presets** to use it in another chat.
- In the `/swarm` composer or **Board → Run a background swarm**, check roles
  under **Worker** and **Verifier**. Each populated column requires all and
  only the checked roles. A role can run multiple independent assignments.
  An empty column lets the planner choose from the Board and current model.
- For example, `/swarm --worker "Code Writer" --worker Docs --verifier QA Implement and document search`
  uses both worker roles and sends verification to QA. Use exact names, quote
  names with spaces, and use `@driver` for the current model. Add `--read-only`
  for inspection. Corrections and rechecks keep their original assignments.
  Unknown roles fail before planning. A plan that ignores your selections stops
  before workers launch, though the planning call may count toward usage.
- Each swarm starts fresh. The planner gets the task, roster and up to eight
  recent transcript entries (2,000 characters each). Workers receive their own brief and
  enabled memory. Chat workers see peer names. Project workers also see up
  to 80 characters of each peer's first line. Verifiers see full briefs for
  their assigned workers. Chat swarms have no project tools.
  For inspection in Work mode, use `/swarm --read-only Review this project`.
  Backends without read-only support receive no project tools.
- For editing, open a clean Git repository root. Each worker starts on a
  separate branch at the same commit. Untracked and ignored local files
  are not copied. Corrections reuse the original checkout. Worktrees
  separate edits but are not security boundaries. Reviewers see the
  baseline project and reports, not the pending files.
- Expand each worker on the Board for its path, branch and base commit.
  Cockpit does not merge, commit or remove worker changes automatically.
  Run `git worktree list` to recover locations after a stop or interrupted setup.
  In each retained folder, inspect `git status --short` for new files and
  `git diff HEAD` for tracked changes. Review any worker commits against
  the recorded base too. Commit only approved changes before integrating
  them manually. After review, use `git worktree remove <path>` from the
  original checkout to release a clean worktree. Avoid forcing removal.
- Verifiers check up to four assignments each. They receive worker reports
  and read-only project access where supported. Structured feedback can wake
  the original workers once for corrections. The coordinator summarizes the
  results. Original verifiers recheck successful corrections once in read-only mode.
  Missing or invalid verdicts leave corrections unverified. Expect multiple
  billable calls or quota usage. Invalid plans stop before dispatch.
- In background runs, the reported token threshold stops new assignments.
  Calls already running can exceed the threshold and leave verification
  incomplete. See the [measurements and invariant checks](docs/research/efficiency.md).
- **Board** or `/swarm board` displays the team, checks, outcomes and timing.
  Stop cancels outstanding calls. It cannot undo completed edits. The
  coordinator chat is occupied until completion. Workers do not run a
  permanent message loop. This design draws on
  [Antigravity Swarm](https://antigravity.google/docs/swarm/).
- Ordinary OpenAI-compatible and direct ChatGPT turns can call
  `consult_role` for up to three distinct assigned roles. Ordinary CLI
  turns can use the MCP bridge below. Consultation sessions resume separately.
- **Context** previews driver history, recall and assignments before sending.
  Switching to another CLI replays missed messages since its last binding.
  Stateless adapters get recent history each turn. Both are bounded to 40
  messages and 100,000 characters, stopping before an oversized message.
  Context warns when history is omitted, including when the newest message
  alone exceeds the limit. Earlier messages can cross providers. Use a new chat for sensitive topics.

## Shared wiki and whiteboard

Open **Memory → New page** to save a Markdown page in the daemon's SQLite
database. Harness pages can be recalled across chats. Project pages are visible
to Work sessions attached to that workspace. Pin a preference for frequent use
or write `[[Page title]]` in a prompt to prioritize a page. The editor shows
links and backlinks. A stale edit is rejected if someone else updated the page.

Cockpit only saves pages you explicitly approve. It doesn't mine conversations,
install Honcho or read Codex's private memory store. Keep mandatory project
instructions in version-controlled files. The approach draws on
[Codex's local memory controls](https://learn.chatgpt.com/docs/customization/memories?surface=app).

Recall and adviser sharing start enabled for saved pages. Switch either off per
driver chat. Pinned pages and keyword matches supply up to six excerpts with a
combined 3,600-byte reference budget. These can accompany driver and workflow
turns and consultations linked to this driver. Unscoped bridge calls receive no
wiki excerpts. Never save secrets. Disabling recall or deleting a page cannot
erase context already sent to a provider. Start a fresh conversation when needed.

### Assign roles

Open **Board → Assign role** in the driver chat. Choose a provider and model.
Write the routing description on the first line, for example "Review SQL changes for migration risks".
Put detailed instructions on subsequent lines. Select a role to ask it directly, dispatch
a note or change its assignment. Unassigned notes wait for you.

OpenAI-compatible and direct ChatGPT drivers can call `consult_role`. The driver picks
a name and task from the roster. It sees the first 160 characters of the first line.
The daemon resolves the assignment and sends full instructions to the adviser.
This also limits the roster shown to swarm planners. The other CLI bridge below
uses manually configured aliases and can receive the full roster. Role mismatches
fail before dispatch. Each ordinary turn can ask up to three distinct roles once each.
Sharing may incur charges and wiki sharing settings apply. See the
[Hermes delegation plugin](https://hermesagent.com/marketplace/advanced-delegation)
for the named routing pattern.

**AGY via ACP (experimental)** is off by default. Assign at least one role, then
enable **Allow AGY to consult assigned roles** on the Board. Starting with the next
ordinary turn, Cockpit offers a stdio MCP tool to the official `agy acp` process.
The daemon executable runs a one-turn relay over a local named pipe. No global
MCP configuration changes or provider keys are needed by the relay. Model discovery,
adviser calls and swarm workers receive no Board tool. Turning this off blocks
new consultations and leaves work already submitted to the provider in progress.

AGY must support the supplied MCP server for that session and its permissions
must allow the call. Cockpit warns if AGY never lists tools. To verify a provider,
ask it to call `consult_role` with the assigned name and check for a separate result
on the Board. Use **Ask** directly if the client cannot call the tool. This feature
does not configure AGY's own built-in subagents.

### Plan work on the Board

1. Assign roles in the driver chat, then choose **Board → Plan → Add task** or **Plan task** on a note. Enter a title, brief and role. You can edit a task before it runs.
2. Check prerequisites to include their approved Markdown outputs. You can add up to eight and pin one extra version from **Artifacts → Attach to task**. A task stays blocked until each prerequisite is approved.
3. Choose **Send** and confirm the destination. Each send or revision request starts a fresh adviser consultation with the listed inputs. Adviser memory settings and provider charges apply. These tasks produce Markdown. Use swarm workers for code changes in worktrees.
4. Choose **Review** to inspect the answer. Edit Markdown yourself or request a revision from the assigned role. Each saved change creates a version with its author. **Approve** locks the latest version and unblocks dependents. You still choose when to send each one.
5. For a follow-up, open an approved task or standalone artifact, pick a version and choose **Hand off**. Later edits to the original leave this input unchanged.

Plans belong to one chat. Closing the Board leaves active work with the daemon.
A daemon restart interrupts active tasks and preserves the previous draft for review.
Cockpit never retries a paid consultation automatically from the plan.

### Board artifacts

The Board shows the latest 100 notes, pending consultations and results. While visible,
it checks local state every two seconds during work and every ten seconds otherwise.
Choose **Save artifact** on a note or completed answer to name a Markdown snapshot.
The Artifacts section lists saved copies independently of the recent cards. Open
one to preview or export Markdown. Deleting the source note or adviser thread
does not remove the saved copy. Removing a copy leaves the source intact.
Deleting the driver chat removes its artifacts. They are stored in the daemon's
SQLite database and stay out of recall. Use **Review for wiki** to curate memory separately.

Workflow files retain their run, step and attempt under `runs/<run>/steps/<step>/attempt-<n>`
in the daemon data directory. Inspect them from the workflow run. They are separate
from Board snapshots. The Board draws on [Hermes Whiteboard](https://github.com/Adolanium/hermes-whiteboard).

## Consult multiple models

In the desktop composer, write a question and choose **Consult**. Select up to three
advisers, then **Ask in parallel**. Choose the replies to add to your draft, edit
the draft and send it to the current driver for synthesis. The driver stays selected.
Each adviser gets the draft text and its own saved Chat context. Cockpit doesn't
forward driver history, workspace or attachments. CLI permissions and provider charges
still apply. Each call has a three-minute deadline and counts as subagent usage.

### Follow-ups and cache estimates

Use the same adviser name, model and driver chat to continue a discussion, even
after a daemon restart. Different names let one model take on independent roles.
Changing provider settings such as the endpoint can start a new thread. Each
model has a separate conversation even if the adviser names match.

| Policy | Behavior |
|---|---|
| Continue | Reuse the selected adviser or start its first chat. Cache estimates only provide suggestions. |
| Resume | Request the existing session, even above the routing budget. Missing sessions or bindings return an error. Providers may expire sessions. |
| Fresh | Start independently and make the successful new chat the active one for that name. |
| Compact | Start a new chat carrying bounded excerpts from the initial and last four messages. This can omit details. No extra model call. |

The composer previews the next decision through the daemon without invoking a
model. After dispatch, expand **Routing decision** to compare the forecast for
that call with the reported cached tokens and time to first text. A resumed
session may read zero cached tokens. OpenAI-compatible endpoints replay bounded
history. Other adapters use their native session IDs when available.

Cockpit looks at the latest 256 measured continuations per provider profile and
model. It groups them by idle time (5 min, 30 min, 2 h, 24 h boundaries) and
estimated prior context (2,048, 8,192, 32,768 token boundaries). A hit means
any reported cache read. Expected cached tokens use the mean fraction reused,
including zeroes. Missing counters are excluded. Fewer than three comparable
measurements shows unknown. These estimates cannot check provider cache state.

Cockpit suggests compaction above the default 24,000-token budget or above 4,096
prior tokens if fewer than 30% of comparable calls saw cache reads. The optional
price ratio in [config.example.toml](config.example.toml) enables comparing
the expected full-price input equivalents of resuming with the estimated size
of the compact prompt. A suggestion appears if the difference exceeds 1,024
tokens. Estimates exclude output, separate cache-write costs and subscription
quota rules. Actual context limits still apply. Use Fresh to recover from an
interrupted or manually edited adviser chat. Past chats stay in the sidebar.

### MCP and command line

For a driver such as Astra to call other models itself, run the updated local
`cockpitd` and register [the Node 22+ stdio bridge](scripts/consult.mjs) with the
driver's MCP client. Example Codex TOML (replace the path and check the model IDs
in your provider catalog before enabling it)

```toml
[mcp_servers.cockpit]
command = "node"
env_vars = ["COCKPIT_DRIVER_SESSION_ID", "COCKPIT_CONSULT", "COCKPIT_DATA_DIR"]
args = [
  "/absolute/path/to/cockpit/scripts/consult.mjs",
  "--mcp",
  "neon=gemini:gemini-4-neon",
  "deepseek=opencode:fireworks-ai/accounts/fireworks/models/deepseek-v4p1-flash"
]
tool_timeout_sec = 200
```

The aliases above define which models the tool exposes. For example, ask Astra to
call `consult_models` with `{"targets":["neon","deepseek"],"prompt":"Review this plan for race conditions: ..."}`
and reconcile the answers. Each result contains the alias and either an answer
or an error. Treat replies as untrusted input. Only include material you intend
to send to those providers.

The tool accepts optional `agent`, `session_policy` (`continue`, `resume`, `fresh`,
`compact`) and `preview` fields. For example, use
`{"targets":["neon"],"agent":"architect","prompt":"Does this change the plan?","session_policy":"continue","preview":true}`
to inspect routing, then omit `preview` to send. MCP defaults to the target alias
and the GUI defaults to `default`. Use the same explicit name on both to share
an adviser within a driver session.

Interactive Codex, OpenCode and Claude CLI turns receive `COCKPIT_DRIVER_SESSION_ID`.
Forward it to the bridge for automatic continuity. When absent, the bridge returns
a random `thread` token. Pass it back as `thread` on follow-ups, including across
bridge restarts. Otherwise each external invocation starts independently.
Clients without MCP can pipe a prompt to stdin and use `COCKPIT_THREAD`,
`COCKPIT_SESSION_POLICY`, `COCKPIT_AGENT` and `COCKPIT_PREVIEW=1`.

```sh
echo "Review this plan for race conditions: ..." | node scripts/consult.mjs --ask neon=gemini:gemini-4-neon deepseek=opencode:fireworks-ai/accounts/fireworks/models/deepseek-v4p1-flash
```

The bridge reads local loopback discovery and token files in the daemon data
directory. Set `COCKPIT_DATA_DIR` for custom paths or `COCKPIT_DAEMON_TOKEN` for
custom authentication. The desktop app loads externally created chats on refresh.
The bridge hides the tool in child processes that inherit `COCKPIT_CONSULT=1`.
Use the updated desktop and daemon together. Migrations 006–011 add an index,
adviser links, cache history, wiki pages, boards, collaboration settings, versioned artifacts and plans. Existing artifacts become version 1. Older builds reject the newer schema.

Run `cargo build -p cockpitd` and `node --test scripts/consult.test.mjs` from the
repository root to exercise the bridge with two local mock models.

## Why

- The CLIs are the sanctioned surfaces (Codex CLI via ChatGPT OAuth, opencode Go with
  GLM/DeepSeek/K3.1 Pro, Gemini via Antigravity/agy today and direct API access once
  Google opens third-party harness access, ollama for local/keyed models). Fronting them
  keeps us on the right side of provider terms instead of re-implementing harnesses.
- Switching models mid-project currently means re-explaining the project. Cockpit gives
  every backend the same assembled context, memory, and working tree.
- Long-running driver sessions persist so provider-side prompt caching keeps paying off.

## Core requirements (from Nathan, 2026-11-25)

1. **Standalone desktop app** — not a Hermes plugin. Replaces multiple open CLI windows.
2. **Rust if practical** — performance and a single-binary desktop story are preferred;
   exact stack (Tauri vs other) is a design decision, not yet settled.
3. **Provider/model selector** like the opencode Go desktop app: providers listed, models
   under each, switchable per session (and possibly mid-conversation). Gemini first,
   Codex next, possibly open-source models later.
4. **Usage stats tracking** per provider/model (counts, tokens where available) — surfaced
   in the UI.
5. **Chat vs Work toggle** — Chat = bare model, no worktree, Q&A. Work = full working
   tree + tools + memory.
6. **Shared memory + working tree** across models — every backend reads/writes the same
   project context.
7. **Driver session persistence** — sessions are first-class, resumable objects so
   provider prompt caches hit.
8. **Subagents as tools for the driver** — the main model delegates to other models
   (e.g. ask GLM, have DeepSeek critique, Codex implement); outputs come back inline to
   the driver as tool results. Subagent visibility in the UI is desirable but secondary;
   the driver needs the outputs while it works.
9. **Google timeline** — Google opens subscription usage to third-party harnesses in
   early December (Dec 2 is the date we're working from, "first step" per the team).
   Design Gemini support so that opening is a config/adapter swap, not an architecture
   change. Do NOT hard-depend on the new terms being live.
10. **Inspiration** — llama.cpp's `llama-ui` (SvelteKit web UI for llama-server) is the
    reference for the chat UX: conversation list, model switching, streaming, file
    handling. Not a fork target, an inspiration.

## Backends (initial)

| Backend | Access path | Notes |
|---|---|---|
| Gemini | `agy` CLI (Antigravity) now; direct API/harness access expected ~2026-12-02 | Adapter seam so the switch is config-level |
| Codex | Codex CLI (`/opt/node-v22/bin/codex`, ChatGPT OAuth) | JSON/exec modes available for structured output |
| opencode Go | opencode CLI (`~/.opencode/bin/opencode`, v2.2.6) + Go subscription API key | GLM, DeepSeek, K3.1 Pro |
| ollama | HTTP API (OpenAI-compatible) | Local models; ollama keyed usage |

## Team split

- **Design pass:** Neon (Gemini, via `agy`) produces the first-pass architecture/design
  decisions — see `docs/design/`.
- **Implementation:** Codex CLI does the bulk build once the design is scoped and specced.
- **Direction/review:** Nathan; Mira orchestrates.

## Status

Architecture ratified 2026-11-25: [design 001](docs/design/001-architecture.md).

Currently implemented:
- **Core & persistence (`cockpit-core`):** SQLite-backed workspaces, sessions, messages, usage tracking, and `TurnExecutor` with persistent provider session resume.
- **Live adapters:** Codex CLI (`codex_cli`, default active backend), OpenCode CLI (`opencode_cli`), Antigravity (`agy_acp`, enabled by default), Ollama / OpenAI-compatible HTTP (`openai_compat`), and Claude Code CLI (`claude_cli`, disabled by default; opt in via `config.toml`).
- **Desktop shell (`cockpit-desktop` + `ui/`):** Tauri v2 + SvelteKit 5 desktop app with workspace/session management, Chat vs Work mode, model switcher, usage/quota panels, and embedded production bundle (`custom-protocol`).
- **Supervised Skill Chains (`workflow.rs`):** Multi-step `skill`, `check`, and human `gate` workflows persisted in SQLite (`002_workflows.sql`) with crash recovery, per-step sandbox policies (`read_only` / `workspace_write` + opt-in `network = true`), automated test/build checks (`auto` detection for Rust, Node, Python, Go, and .NET, or custom commands), and generic `SKILL.md` discovery.

## Configuration, Skills & Workflows

Copy [`config.example.toml`](config.example.toml) to `~/.config/cockpit/config.toml` to configure providers and extra read-only skill directories:

- **Skills:** Discovered from `<dir>/<skill-name>/SKILL.md` across configured `skill_dirs` and `~/.agents/skills/` (the latter overrides identically named skills).
- **Workflows:** Defined locally as TOML files in `~/.config/cockpit/workflows/*.toml` (no personal presets are bundled in the repo) and launched from Work mode in the desktop app.

### Stack plans on local branches

Open **Workflow runs → Stack plans**, choose an existing workflow and put
your plans in order. Each plan runs that workflow once. Cockpit saves a local
branch on success and starts the next plan from that commit. Preview the
branch order and the model for each AI step before you run or schedule it.
Open **Stacks** to follow progress or answer a normal workflow decision.

The [stack guide](docs/local-runs.md) covers workflow selection, Git behavior
and recovery. Only run workflows you trust on the daemon host. This branch
adds database migration 12. Use a separate data directory for a trial or back
up the stopped daemon’s data before upgrading.

### Finding and starting a workflow

Open **Chain** in a Work session or **Workflows** in the sidebar. Search by
workflow name, ID, description, step or attached skill. In the launcher, select
a result and expand **Review steps** to see gates, check and script commands,
and the file and network access requested by skills. Auto checks resolve their
commands at launch. Actual sandbox support depends on the provider.

The goal starts with the current chat draft. You can clear or replace it.
Starting a chain clears the draft text only if it matches the submitted goal.
Each chat keeps its own unsent text and attachments in memory until you close
Cockpit or delete the chat. The workflow receives the goal text without chat
attachments.

For workflows that advertise `plan_approval`, the launcher sends the listed
definition hash with Start. If the workflow changed on disk, refresh and
review it again. These workflows keep their configured read-only Codex planner.
Edit the proposed plan at the approval gate before allowing work to continue.

### Configuring workflow steps

With an attached skill, `prompt` is the fallback if Cockpit cannot load the skill.
Use `instructions` for directions that should accompany either one on every attempt.
A pinned model takes priority over the step’s tier. Locking the provider at launch
uses that provider’s tier mapping and falls back to the launch model.

For human review after a failed check or count, set `max_auto_fix_attempts = 0`
and omit `fix_step`. A workflow with no AI steps can run without an AI provider.
If a count has a fix target, **Fix selected** sends the chosen findings and notes
back to that step and reruns the review. Ordinary triage records choices for
later steps.

The launcher asks for JSON when a step requires `trigger.json`. **Run trigger now**
executes the saved command and can start real workflows. Pausing a trigger blocks
manual and scheduled runs. Cockpit rejects unknown configuration fields, so
correct any flagged names in the TOML file before saving or running it.

### Following a workflow

Open **Workflow runs** in the sidebar or command palette. **View run** in a
chat opens that session’s run. Runs waiting for a decision or recovery appear
first. Search by goal, title or ID, or filter by project and status.

Select a step to inspect its output, tool log, decision or earlier attempts.
Text, Markdown, log and JSON files declared by the step have a 256 KiB preview.
**Follow live** returns to the current step. **Review decision** returns to the
approval form and keeps answers you typed while inspecting other steps.

When a step fails, **Retry** shows where the workflow will restart and asks
for a note. **Override** continues past the failure. If an interruption left
the outcome unknown, check for changes before resuming to avoid repeating
an action.

Token counts include input and output across all skill attempts, including
retries. A plus sign indicates partial reporting. Cost uses the current
provider prices and stays blank when usage or rates are missing.

## Development

```sh
# Rust core tests (offline suite)
cargo test --workspace

# Live Codex skill-chain E2E test (requires authenticated `codex` CLI)
cargo test -p cockpit-core --test live_codex_workflow -- --ignored --nocapture

# Frontend typecheck & static build (embedded into cockpit-desktop)
cd ui
npm ci
npm run check
npm run build
cd ..

# Build and run the desktop shell
cargo build --release -p cockpit-desktop
./target/release/cockpit-desktop
```

The workspace defaults to `cockpit-core` so `cargo test` does not require desktop WebView
libraries. Build or check the desktop shell explicitly with `-p cockpit-desktop` (Linux
requires the Tauri v2 GTK/WebKitGTK development libraries and `pkg-config`).

See [CLI probes](docs/research/phase0-cli-probes.md), the
[Phase 0 report](docs/research/phase0-report.md), and the
[Step 0 skill-chains probe](docs/research/step0-skill-chains-probe.md) for captured
evidence, commands, and verification notes.
