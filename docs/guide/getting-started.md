# Getting Started & Desktop Guide

This guide covers installing Cockpit, completing first-run onboarding, working in Chat and Work modes, navigating the desktop UI, and using keyboard shortcuts.

## Installation

### Windows x64 (Installer or Portable)

Published Windows releases ship two unsigned x64 builds along with `SHA256SUMS.txt`:

1. **Per-user NSIS Installer (`Cockpit_<version>_x64-setup.exe`)**
   - Installs per-user without administrator rights.
   - Silently bootstraps the Microsoft Edge WebView2 runtime if missing.
   - Bundles `cockpit-desktop.exe`, `cockpitd.exe`, `consult.mjs`, `model-policy.mjs`, `Connect-Cockpit.ps1`, `dev-box.md`, and `config.example.toml`. If you move the bridge, keep `model-policy.mjs` next to `consult.mjs`.
2. **Portable ZIP (`Cockpit_<version>_x64-portable.zip`)**
   - Extract the entire archive and run `cockpit-desktop.exe` from the extracted folder alongside `cockpitd.exe` and any bundled DLLs (`WebView2Loader.dll`).
   - Also includes `cockpit-source.tar.gz` for deploying a matching Linux dev box.
   - Portable builds still store data in your standard user data directory (`%APPDATA%\com.cockpit.desktop` unless `COCKPIT_DATA_DIR` is set).

### Building from Source

To build and run locally (requires Rust stable, Node.js 22+, and npm; Linux also requires Tauri v2 GTK/WebKitGTK dev libraries and `pkg-config`):

```sh
cd ui
npm ci
npm run check
npm run build
cd ..
cargo build --release -p cockpitd -p cockpit-desktop
```

On Windows, `./scripts/build-windows.ps1` runs the full UI + Rust build and packages both the portable ZIP and NSIS installer under `target/release/bundle/`. See [Building, Testing & Releases](../reference/development.md) for details.

## First-Run Onboarding

On first launch (when at least one live provider is configured), Cockpit opens the onboarding flow:

1. **Six-Step Tour** (`Skip tour` available at any point):
   - **1. One chat, several models** — Switch models with `Ctrl+M` and run parallel comparisons via **Consult**.
   - **2. Carry decisions across chats** — Save wiki pages in **Wiki & Memory → New page**, reference them with `[[Page title]]`, and inspect outgoing prompts with **Context**.
   - **3. Delegate across providers** — Assign persistent roles in **Board → Assign role** and query them directly.
   - **4. Split work across a team** — Launch multi-agent `/swarm` runs and track them on the **Board**.
   - **5. Move from planning to code** — Toggle between Chat and Work mode, add projects, run read-only or background swarms.
   - **6. Chain skills into a workflow** — Build multi-step pipelines in **Workflows**.
2. **Provider setup**:
   - Select a provider to see its status and setup steps. On Windows, **Ollama Cloud** and **OpenCode Go API** can save a key in Windows Credential Manager.
   - For a local Windows daemon, choose **Enable provider** if needed, then **Install CLI** to install a missing tool. Selecting an enabled provider with a missing CLI starts its installer on local Windows.
   - Choose **Sign in with CLI** where available or follow the terminal instructions on the daemon host. Click **Check again** and select **Add model**. Repeat for other providers, choose your **Starting model**, then select **Next**. You can also leave setup and choose a model later.

You can reopen onboarding anytime from **Providers → Setup guide** (and select **Replay tour** to revisit the walkthrough).

> **Note:** Remote daemons and custom binary paths require installing and signing in to provider CLIs directly on the daemon host. Restart `cockpitd` if `PATH` changes.

## Core Concepts

### Chat Mode vs. Work Mode

Toggle between **Chat** and **Work** in the session header:

| Behavior | Chat Mode | Work Mode |
| --- | --- | --- |
| **Workspace** | Unattached; runs in `<temp_dir>/cockpit-chat-scratch` | Bound to a project root directory (or isolated Git worktree) |
| **Tools** | Disabled / read-only scratch | Full workspace tools ([`CodeIndex`](providers.md#exploring-a-codebase), `Read`, `Write`, `Edit`, `Grep`, `Glob`, or native CLI tools) |
| **Memory & Instructions** | Global instructions + Harness SQLite wiki pages only | Global + project `AGENTS.md`, `.cockpit/wiki/*.md`, and both Harness & Project SQLite wiki pages |
| **Composer Extras** | Model picker, Consult, Context, `/swarm` | Adds `@` file mentions, **Chain** (workflow launcher), and **Manual / YOLO** approval policy toggle |

Switching an existing Chat session to **Work** attaches it to your first configured project (or prompts you to add one via `+` next to **Projects**). Switching a Work session with an active Git worktree back to Chat or to a different workspace is blocked until the worktree is cleaned up.

### Execution Gate Policy (`Manual` vs. `YOLO`)

In Work mode, the composer toggle sets the per-turn approval policy (default configurable in **Settings**):
- **Manual** — In interactive AGY Work turns, reads, searches, fetches, thinking and enabled Board role consultations run automatically. Other permission requests appear above the composer. Choose **Allow once**, **Always allow in this chat**, or **Deny**. Cockpit offers Always when AGY supplies the action inputs. The saved approval covers the exact action and inputs for this chat, provider, working directory and workspace environment. Clear it under **Settings → Work approval**. Codex CLI keeps its read-only sandbox.
- **YOLO** — Grants `workspace_write` tool execution automatically without interactive confirmation prompts.

### Switching Models & Context Handoff

Open the **Model Selector** (`Ctrl+M`) to switch provider or model mid-conversation, and adjust reasoning effort (`low`, `medium`, `high`, `xhigh`) when supported by the selected model.

- **Warm Bindings (`WARM`)**: Stateful CLIs (`agy_acp`, `codex_cli`, `opencode_cli`) bind a remote session/thread ID so subsequent turns reuse provider-side prompt caches.
- **Cross-Provider Catch-Up**: When you switch to another CLI provider, Cockpit replays missed user/assistant messages since that provider's last synced sequence number.
- **Stateless Replay**: `openai_compat` replays recent conversation history on each turn.
- **History Bounds**: Both catch-up and stateless replay are capped at **40 messages** and **100,000 characters** (stopping before an oversized message). Handoff dividers, empty messages, and raw tool outputs are never replayed.
- **Inspect Before Sending**: Click **Context** in the composer toolbar to preview the exact driver history, any truncation warnings, recalled wiki excerpts, assigned board roles, and adviser-sharing state before dispatching a turn.

> Earlier messages can cross providers when you switch models. Start a fresh chat (`Ctrl+N`) for sensitive topics.

### Branching & Exporting Conversations

From **Board** (the **RunDesk** section inside the Whiteboard modal):
- **Branch conversation** — Clones an idle, non-worktree conversation (including transcript, selected model, assigned roles, and recall settings) into a linked child session. Provider bindings, tool records, reasoning traces, attachments, and usage records remain on the original session.
- **Export Markdown** — Downloads the conversation and up to 100 recent board cards as `cockpit-<session>.md`.

## Desktop UI Overview

### Sidebar (`Ctrl+B`)
- **Header**: Wordmark (returns to chat view), **Command Palette** (`Ctrl+K`), collapse toggle.
- **Filter**: Searches sessions by title, model, or message content.
- **Projects**: Add local or remote repository paths (`+`), create Work sessions per project, and see `GATE` / `CHAIN` indicators for active workflows.
- **Chats**: Standalone Chat sessions (`Ctrl+N`).
- **Usage & Quotas**: Quick telemetry summary (`Today`, PAYG spend, provider quota bars); clicking opens the **Usage Popover**.
- **Navigation Footer**: `Usage`, `Workflows`, `Workflow runs` (with green running / amber attention lamp), `Providers` (`online/total` lamp), `Settings`, and a quick Dark/Light theme button.

### Message Stream & Composer
- **Header**: Editable session title, Chat/Work toggle, active status lamp (`FAULT`, `GATE`, `ACTIVE`, `CHAIN`), **Board** button, and **Subagents** / **Wiki & Memory** drawer toggles.
- **Stream**: Renders handoff dividers (`WARM Δ #seq`, `REPLAYING HISTORY`, `FRESH THREAD`), collapsible reasoning blocks, inline tool & subagent cards, workflow step strips, and inline **Decision Gate** cards.
- **Composer**:
  - `@` mentions (Work mode): type `@` or click `@` to attach up to 6 matching workspace files.
  - **Model Selector**, **Consult**, **Context**, `/swarm` toggle, **Chain** (Work mode), **Manual/YOLO** toggle (Work mode), and **Send / Stop**.
  - Bottom telemetry bar: active provider/model, binding sync sequence, turn/token counts, cache hit percentage, and status lamp.

### Right Inspector Drawer (`Ctrl+\`)
- **SUBAGENTS tab**: Inspects dispatched swarm workers, `consult_role` calls, and subagent runs (status, duration, telemetry, prompt, and rendered Markdown output).
- **WIKI & MEMORY tab**: Manage the SQLite **Shared wiki** (recall toggles, search, editor, pinning, links/backlinks), inspect workspace Git branch/status, edit on-disk `.cockpit/wiki/*.md` pages (with a 16 KiB context budget gauge), view/edit global `AGENTS.md` instructions, and reset active provider session bindings.

### Settings, Themes & Windows Updates
Open **Settings** from the sidebar footer or Command Palette:
- **Display Theme**:
  - **Dark** — Dark Flight Ops Console (default).
  - **Light** — 1976 NASA Graphics Standards Manual light theme (labeled `Manual` in the sidebar quick toggle).
  - **System** — Follows the OS `prefers-color-scheme` setting.
- **Work Approval**: Default execution gate policy (`Manual` or `YOLO`).
- **Skill Directories**: Add or remove extra read-only skill directories (`PUT /api/config/skill-dirs`).
- **Config Preview**: Live read-only preview of `~/.config/cockpit/config.toml` with one-click copy.
- **Updates (Windows desktop)**: Cockpit checks for a stable release on startup and every 15 minutes while visible. Select **Update available** above Settings (at the top of the window with the sidebar hidden) to review the version. You can also use **Settings → Check for updates**. Choose **Install and restart** when ready. Cockpit checks the public [latest GitHub release](https://github.com/0xBernard/cockpit/releases/latest) without authentication, reuses a matching installer from Downloads only if both file size and SHA-256 digest match (otherwise downloads and verifies it in memory), stages it to the app cache, runs an NSIS upgrade, and restarts. Updates are blocked while an unsaved draft, CLI installation, or active local turn/workflow is in progress.

### Remote Connection Indicator
When connected to a remote daemon (e.g., via `Connect-Cockpit.ps1` or `daemon.remote_url`), the UI shows a **Remote · `<host>`** bar with a **Refresh sessions** button. If the network drops or your laptop wakes from sleep, Cockpit automatically reconnects SSE with exponential backoff (500 ms up to 5 s) and resyncs server state without resending prompts.

## Keyboard Shortcuts & Slash Commands

### Keyboard Shortcuts

| Shortcut | Scope | Action |
| --- | --- | --- |
| `Ctrl/Cmd + K` | Global | Toggle Command Palette |
| `Ctrl/Cmd + M` | Global | Switch to Chat and toggle Model Selector |
| `Ctrl/Cmd + N` | Global | New Chat session |
| `Ctrl/Cmd + Shift + N` | Global | New Work (project) session |
| `Ctrl/Cmd + B` | Global | Toggle Sidebar |
| `Ctrl/Cmd + \` | Global | Toggle Right Inspector Drawer |
| `Esc` | Global | Close open popover/modal/palette, return to Chat, or stop active turn/run |
| `Enter` / `Shift + Enter` | Composer | Send message / insert newline |
| `Tab` | Composer | Autocomplete `/s`…`/swarm` → `/swarm `, or select `@` file mention |
| `ArrowUp` / `ArrowDown` / `Enter` | `@` menu, Model Selector, Command Palette | Navigate and select |
| `Ctrl/Cmd + S` | Workflows editor | Save current workflow |
| `Alt + ArrowUp` / `Alt + ArrowDown` | Flight Plan canvas (focused step) | Reorder step up / down |
| `Ctrl/Cmd + Enter` | Decision Gate card | Approve (or submit Revise note) |

### Slash Commands (Composer)

| Command | Behavior |
| --- | --- |
| `/swarm [--worker <role>] [--verifier <role>] <task>` | Launch an inline multi-agent swarm led by the active driver model, optionally pinning Board worker/verifier roles (quote names with spaces; use `@driver` for the current model). |
| `/swarm --read-only <task>` | Launch a read-only swarm without creating writable Git worktrees. |
| `/swarm board` | Open the **Whiteboard (Board)** modal for the active session. |
