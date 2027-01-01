# Cockpit

[![License: MITNC-1.1](https://img.shields.io/badge/License-MITNC--1.1-red.svg)](https://github.com/the-shop/mitnc/blob/v1.1/LICENSE)

**[Start here — install Cockpit and send your first message](docs/START-HERE.md)** · [Download for Windows](https://github.com/0xBernard/cockpit/releases/latest)

Both Windows builds include the offline guide `START-HERE.txt`. No repository clone is required.

A standalone desktop harness and daemon (`cockpit-desktop` + `cockpitd`) that puts your AI CLIs, cloud subscriptions, and OpenAI-compatible APIs behind one workspace, one session store, shared curated memory, multi-model collaboration, and deterministic skill workflows.

> **Documentation:** **[Docs Hub](docs/README.md)** · **[Getting Started](docs/guide/getting-started.md)** · **[Providers & API Keys](docs/guide/providers.md)** · **[Memory, Board & Swarms](docs/guide/collaboration.md)** · **[Workflows & Triggers](docs/guide/workflows.md)** · **[Configuration](docs/reference/configuration.md)** · **[Daemon API](docs/reference/daemon-api.md)** · **[Linux Dev Box](docs/deploy/dev-box.md)** · **[Changelog](CHANGELOG.md)** · **[Roadmap](docs/ROADMAP.md)**

---

## Quick Start & Onboarding

### 1. Install Cockpit

- **Windows x64 Installer (recommended):** Download `Cockpit_<version>_x64-setup.exe` from the [latest GitHub release](https://github.com/0xBernard/cockpit/releases/latest) and run it for a per-user installation. Setup silently downloads the Microsoft Edge WebView2 runtime if missing.
- **Windows x64 Portable ZIP:** Extract `Cockpit_<version>_x64-portable.zip` completely and run `cockpit-desktop.exe` alongside `cockpitd.exe` and bundled DLLs. Portable builds still use your normal user data directory (`%APPDATA%\com.cockpit.desktop` unless `COCKPIT_DATA_DIR` is set).
- **From source (Windows / macOS / Linux):** See [Development & Building](#development--testing) or [Building, Testing & Releases](docs/reference/development.md).
- **Remote Linux dev box:** Run `cockpitd` persistently on Linux and connect from Windows over SSH—see the [Linux Dev Box guide](docs/deploy/dev-box.md).

*(Windows release builds are currently unsigned unless you configure code signing.)*

### 2. First-Launch Tour & CLI Providers

On first launch, take the six-step tour (or click **Skip tour**) to open **Provider setup**. You can revisit both anytime via **Providers → Setup guide** (**Replay tour**). Select **Add model** for each model you want to set up, choose a **Starting model**, then select **Next**.

| Provider | How to Connect | Notes |
| --- | --- | --- |
| **Antigravity / Gemini** (`agy_acp`) | Click **Install CLI** (Windows local) or install `agy`, then use **Sign in with CLI** or run `agy login` on the daemon host. | Enabled by default; uses official `agy acp`. |
| **ChatGPT** (`chatgpt_plan`, local Windows) | Choose **Continue with ChatGPT** and authorize plan use in your browser. | No CLI required. **Manage usage** opens ChatGPT plan and app limits. |
| **Codex CLI** (`codex_cli`) | Click **Install CLI** (Windows local) or install `codex`, run `codex login` on the daemon host, then click **Check again**. | Sign in with ChatGPT to see Codex limits and reset times in Cockpit. |
| **OpenCode CLI** (`opencode_cli`) | Click **Install CLI** (uses `npm`) or install `opencode` on the daemon host. | Optional. Use **OpenCode Go API** for hosted access. |
| **Ollama** (`openai_compat`) | Choose **Install CLI** on local Windows or run Ollama on `http://localhost:11434/v1`—no API key needed. | Enabled by default. |

> Restart `cockpitd` if you updated `PATH` while installing a CLI. Remote daemons and custom binary paths require installing and signing in on the daemon host.

---

### 3. Setting Up API Keys

Cockpit **never writes raw API keys into `config.toml` or SQLite**. How you configure an API key depends on whether you are using one of the built-in Windows cloud profiles or a custom OpenAI-compatible provider:

#### A. Built-in Cloud Profiles on Windows (`Ollama Cloud` & `OpenCode Go API`) — Credential Manager

On local Windows desktop installations, **Ollama Cloud** (`https://ollama.com/v1`) and **OpenCode Go API** (`https://opencode.ai/inference/go/v1`) are built-in profiles backed by **Windows Credential Manager**:

1. Open **Providers** (or **Setup guide**) and expand **Ollama Cloud** or **OpenCode Go API**.
2. Paste your API key into **Paste API key** and click **Connect**.
   - Cockpit verifies account access and loads your model list **before saving** without sending prompts or billable turns (OpenCode Go keys require *Models Read* permission).
   - The key is saved in Windows Credential Manager under `com.cockpit.desktop/api/ollama-cloud` or `com.cockpit.desktop/api/opencode-go`, strictly bound to that provider's official HTTPS origin.
   - The UI can replace (**Verify & replace**) or remove (**Forget saved key**) a credential, never read it back.
3. **Migrating an existing plaintext key file:** If `~/.config/cockpit/keys/ollama-cloud.key` or `~/.config/cockpit/keys/opencode-go.key` exists on Windows, click **Protect existing key file → Verify & move**. Cockpit verifies the key, saves it to Credential Manager, confirms the live connection, and only then removes the plaintext file.

#### B. OpenRouter, OpenAI, DeepSeek, Groq, Together, LM Studio & Custom Endpoints

Open **Providers → Add provider** and pick one of the **6 built-in presets** (or enter any OpenAI-compatible `base_url`), then supply your key via **`api_key_file`** (recommended) or **`api_key_env`**:

| Preset | Provider ID | Base URL | Default `api_key_env` | Billing Mode |
| --- | --- | --- | --- | --- |
| **OpenRouter** | `openrouter` | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY` | `payg` *(live `/credits` probe)* |
| **OpenAI** | `openai` | `https://api.openai.com/v1` | `OPENAI_API_KEY` | `payg` |
| **DeepSeek** | `deepseek` | `https://api.deepseek.com/v1` | `DEEPSEEK_API_KEY` | `payg` |
| **Groq** | `groq` | `https://api.groq.com/openai/v1` | `GROQ_API_KEY` | `payg` |
| **Together** | `together` | `https://api.together.xyz/v1` | `TOGETHER_API_KEY` | `payg` |
| **LM Studio** | `lmstudio` | `http://localhost:1234/v1` | *(none required)* | `local` |

> **Important:** In `api_key_env`, enter the **environment variable name** (for example `OPENROUTER_API_KEY`)—**never** paste the secret value (`sk-...`) itself into `api_key_env` or `config.toml`.

**Recommended: Key file (`api_key_file`)** — GUI-launched apps (Start Menu, Dock) and `systemd` daemons do not inherit interactive shell exports. Using a private key file works reliably everywhere, takes precedence over `api_key_env`, and is re-read on every request so key rotation takes effect immediately without restarting `cockpitd`. **Must be an absolute path** (no `~/`).

Windows (PowerShell):
```powershell
$keyDir = "$env:USERPROFILE\.config\cockpit\keys"
New-Item -ItemType Directory -Force -Path $keyDir | Out-Null
Set-Content -Path "$keyDir\openrouter.key" -Value "sk-or-v1-..." -NoNewline
"$keyDir\openrouter.key"   # Copy this exact absolute path into api_key_file
```

macOS / Linux:
```sh
mkdir -p ~/.config/cockpit/keys && chmod 700 ~/.config/cockpit/keys
printf '%s' 'sk-or-v1-...' > ~/.config/cockpit/keys/openrouter.key
chmod 600 ~/.config/cockpit/keys/openrouter.key
echo "$HOME/.config/cockpit/keys/openrouter.key"   # Copy into api_key_file
```

**Alternative: Environment variable (`api_key_env`)**
- **Windows:** Run `setx OPENROUTER_API_KEY "sk-or-v1-..."`, then close and reopen Cockpit (and restart any background `cockpitd.exe`).
- **Linux dev box:** Put `OPENROUTER_API_KEY=sk-or-v1-...` in `~/.config/cockpit/devbox.env` (`chmod 600`) and run `systemctl --user restart cockpit-devbox.service` between jobs.

**Example `~/.config/cockpit/config.toml` entry** (see [`config.example.toml`](config.example.toml)):
```toml
[providers.openrouter]
transport = "openai_compat"
base_url = "https://openrouter.ai/api/v1"
api_key_file = "/absolute/path/to/openrouter.key"
# api_key_env = "OPENROUTER_API_KEY"
```

**Quick API key troubleshooting:**
- *`api_key_file must be an absolute path`* → Expand `~/` to the full path (`C:\Users\...` or `/home/...`).
- *`API key is missing or empty`* → If using `api_key_env`, restart Cockpit/`cockpitd` after setting the variable, or switch to `api_key_file`.
- *Remote dev box* → Key files and env vars are always read on the **daemon host**, not your local desktop client.

Credential resolution order for `openai_compat`: **`api_key_file` → `api_key_env` → Windows Credential Manager** (built-in `ollama-cloud` and `opencode-go` only). See [Providers, Authentication & Quotas](docs/guide/providers.md) for full details.

---

## Core Features

### Chat vs. Work Mode & Model Handoffs
- **Chat mode** runs in a clean scratch context with no workspace tools. **Work mode** attaches to a project root (or isolated Git worktree) with `@` file mentions, Git status, project memory, and **Manual / YOLO** approval controls.
- Switch models mid-chat (`Ctrl+M`). Stateful CLIs keep persistent bindings for prompt caching and replay missed messages on switch; stateless HTTP adapters replay bounded history (**40 messages / 100,000 chars**). Click **Context** in the composer to inspect history, truncation warnings, recalled memory, and roles before sending.
- See [Getting Started & Desktop Guide](docs/guide/getting-started.md).

### Shared Wiki, Board Plans, Artifacts & Opt-in AGY Delegation
- **Shared Wiki (`Wiki & Memory → New page`):** Explicitly approved Markdown pages in SQLite (`Harness` or `Project` scope) with `[[Page title]]` wikilinks, pinning, optimistic concurrency, and a per-chat recall / adviser-sharing toggle (up to 6 excerpts / 3,600-byte budget). Never mines conversations automatically.
- **Configure your team** with `/configure Set up a Rust developer and an independent QA reviewer using my Go models` or **Board → Auto-configure**. Review assignments, instructions and optional driver changes, then select **Apply changes**. Saved roles work with `/swarm` and Board consultations.
- **Board Roles & Plans (`Board` / `/swarm board`):** Assign models to named roles (first instruction line acts as routing summary; remaining lines are sent to the selected adviser). Turn notes into editable tasks with up to 8 prerequisites, explicit **Send** confirmation, versioned Markdown **Review** / **Edit** / **Approve**, and **Hand off**. Save named **Board artifacts** separately from wiki recall.
- **Experimental AGY Role Calls:** Opt in per chat via **Board → Allow AGY to consult assigned roles in this chat (experimental)** to expose a turn-scoped local-pipe MCP relay (`cockpitd --role-mcp`) offering `consult_role` (up to 3 assigned roles/turn).
- See [Collaboration: Memory, Consult, Board & Swarms](docs/guide/collaboration.md).

### Parallel Consultations & MCP Bridge (`scripts/consult.mjs`)
- Click **Consult** in the composer to query **1–3 advisers** in parallel with `continue`, `resume`, `fresh`, or `compact` policies and empirical cache-reuse forecasting (based on the last 256 continuations).
- Register the Node 22+ stdio bridge [`scripts/consult.mjs`](scripts/consult.mjs) so CLI drivers (such as Codex) can call `consult_models` directly:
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
- CLI-only usage: `echo "Review this plan" | node scripts/consult.mjs --ask neon=gemini:gemini-4-neon`. See [Collaboration](docs/guide/collaboration.md#mcp--cli-bridge-scriptsconsultmjs).

### Swarms & Reviewed Git Worktrees
- Run `/swarm <task>` (or `/swarm --read-only <task>`) inline, or launch a **Background swarm** from **Board → Run a background swarm** with worker count (`2–16`) and reported-token limits.
- Pin exact Board roles with composer checkboxes or `--worker` / `--verifier` flags (e.g., `/swarm --worker "Code Writer" --worker Docs --verifier QA Implement and document search`).
- Writable Work swarms isolate each worker on its own Git worktree (`cockpit/swarm/<run_id>/worker-<N>`). Cockpit never merges automatically—inspect diffs on the Board, approve explicit checkpointed integration, and **Revert integration** if needed.
- See [Collaboration](docs/guide/collaboration.md#4-swarms-inline--background) and [efficiency measurements](docs/research/efficiency.md).

### Supervised Workflows & Live Runs
- Define multi-step TOML pipelines (`skill`, `gate`, `check`, `script`, `count`) globally in `~/.config/cockpit/workflows/*.toml` or per-repo in `.cockpit/workflows/*.toml`, and edit them visually in **Workflows** (**Flight Plan**).
- Launch from **Chain** in Work mode with workflow search, expandable **Review steps** permission previews, optional `trigger.json` inputs, and definition-pinned `plan_approval` verification.
- Monitor attempts, 256 KiB artifact previews, crash recovery (`interrupted` vs. `unknown`), and scheduled script triggers in **Workflow runs**.
- Set [Codex workflow speed](docs/guide/workflows.md#codex-workflow-speed) for a run or script event. You can request Standard throughout or Fast until a deadline. Existing workflows and chats keep their configured defaults.
- Open **Workflow runs → Stack plans** to run an existing workflow on a series of plans. In **Stacked branches** mode, each successful plan gets a local branch and the next plan starts from that commit. Preview the branch order and models before starting. Track progress and approvals in **Stacks**. See the [stack guide](docs/local-runs.md) for Git behavior and recovery.
- See [Workflows, Skills, Triggers & Live Runs](docs/guide/workflows.md).

### Usage, Live Quotas & Windows Updates
- **Usage** combines local turn telemetry with shared daemon-cached account probes (`agy usage --json`, `codex app-server`, `opencode`, `ollama-cloud`, `opencode-go`, OpenRouter `/credits`) while honoring HTTP `Retry-After` headers and pausing when idle/hidden.
- On Windows, select **Update available** above Settings, then **Install and restart**. You can also use **Settings → Check for updates** (reads the public [latest release](https://github.com/0xBernard/cockpit/releases/latest) and verifies SHA-256 before staging).
- Always run matching `cockpit-desktop` and `cockpitd` versions. Migration **012** adds local run history. Older binaries refuse newer schemas. To keep a rollback option, stop the daemon and back up its data directory before upgrading.

---

## Development & Testing

```sh
# Rust core + daemon offline test suite
cargo test --workspace

# Live Codex workflow E2E test (requires authenticated `codex` CLI)
cargo test -p cockpit-core --test live_codex_workflow -- --ignored --nocapture

# Frontend typecheck, build, and tests
cd ui
npm ci
npm run check
npm run build
npm test
cd ..
node --test ui/remote.test.mjs

# Bridge & swarm integration tests
cargo build -p cockpitd
node --test scripts/consult.test.mjs
node --test scripts/swarm.test.mjs

# Build and run the desktop shell
cargo build --release -p cockpitd -p cockpit-desktop
./target/release/cockpit-desktop
```

On Windows x64, run `./scripts/build-windows.ps1` to build the portable ZIP, NSIS installer, and `SHA256SUMS.txt` under `target/release/bundle/`. See [Building, Testing & Releases](docs/reference/development.md) for full details.

## License

Cockpit is licensed under the MIT + No Capture License (`MITNC-1.1`). See the repository's [LICENSE](LICENSE) and the [published MITNC-1.1 text](https://github.com/the-shop/mitnc/blob/v1.1/LICENSE).

Commercial use, forks, and resale are free for everyone except Excluded Parties as defined in the license. The initials `NC` stand for No Capture.

`SPDX-License-Identifier: LicenseRef-MITNC-1.1`
