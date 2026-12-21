# Providers, Authentication & Quotas

Cockpit wraps official AI CLIs and OpenAI-compatible HTTP endpoints behind a unified adapter layer. You can configure built-in providers or add custom providers via **Providers** in the desktop UI or directly in `~/.config/cockpit/config.toml`.

## Adapter Comparison Matrix

| Provider ID (Default) | Transport | Enabled by Default | Auth Mechanism | Session Resume | Read-Only Sandbox Enforced | Attachments | Notes / Limitations |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `gemini` | `agy_acp` | Yes | Local `agy` CLI auth (ACP) | Stateful (`session/resume` → `session/load` → `session/new`) | Yes (via `session/request_permission`) | No | Warm `agy acp` pool (max 4 processes, 600 s prompt timeout). Supports `-low`/`-medium`/`-high`/`-xhigh` effort levels. |
| *(legacy opt-in)* | `agy_cli` | No | Local `agy` CLI auth | Stateful (`--conversation <id>`) | **No** | No | Legacy CLI transport; subject to Windows 7,500-byte argv prompt cap (prefer `agy_acp`). |
| `chatgpt` (Windows) | `chatgpt_plan` | Yes | Browser OAuth | Stateless (bounded history replay) | Yes (Cockpit tools) | No | Uses the ChatGPT plan directly through the Responses API. |
| `codex` | `codex_cli` | Yes | Local `codex login` (ChatGPT OAuth) | Stateful (`codex exec resume <id> -`) | Yes (`-s read-only` / `workspace-write`) | No | Prompt piped over stdin (no argv cap). Cannot disable native tools (`supports_tool_disable = false`). |
| `codex` (Unix) | `codex_guarded` | No | Codex ChatGPT login | Fresh turn | Yes | No | [Guarded workflow setup](../guarded-workflows.md) with Cockpit file tools and host-side verification. |
| `opencode` | `opencode_cli` | No | Local `opencode` CLI auth | Stateful (`opencode run --format json -s <id>`) | **No** | No | Subject to Windows 7,500-byte argv prompt cap. Does not forward `reasoning_effort`. |
| `claude` | `claude_cli` | **No** (opt-in) | Local `claude` CLI auth | Stateful (`--resume <id>`) | Yes (`--tools Read,Glob,Grep`) | **No** (skips with warning) | Prompt piped over stdin. No MCP injection. Opt in by setting `enabled = true`. |
| `ollama-cloud`, `opencode-go` *(Win)* | `openai_compat` | No (built-in on Windows) | Windows Credential Manager (`com.cockpit.desktop/api/<id>`), or `api_key_file`/`api_key_env` | Stateless (bounded history replay) | Yes (in-process Cockpit tools) | `image/*` only | Bound strictly to official origins (`https://ollama.com/v1`, `https://opencode.ai/inference/go/v1`); live account verification & quota probes. |
| `ollama` / custom | `openai_compat` | Yes (`ollama`) | Optional Bearer key (`api_key_file` > `api_key_env`); none for local Ollama | Stateless (bounded history replay) | Yes (in-process Cockpit tools) | `image/*` only (base64 data URLs) | Streams `/chat/completions` with up to 16 parallel tool rounds; redacts keys from errors, deltas, and usage JSON. |

## Provider Setup Details

### Antigravity / Gemini (`agy_acp`)
- Default Gemini backend; wraps `agy acp` (permitted under Antigravity ToS §6).
- Use **Sign in with CLI** on local Windows or run `agy login` on the daemon host. Cockpit checks `agy login --status` and lists the models returned by ACP.
- Supports native tools, read-only sandboxing, streaming text and thoughts, exact token usage, and reasoning effort (`default_effort = "high"`).
- When a stored ACP session expires, Cockpit falls back to a fresh session and emits a `stale_acp_session` warning.
- Cockpit includes the bundled [GEMINI.md](../../crates/cockpit-core/src/adapters/GEMINI.md) in the first prompt of each new Antigravity conversation, including a fresh session after a failed resume. It asks Gemini to batch independent work and avoid repeated reads and checks. Successful resumes and loads reuse conversation history. This also applies to the legacy print CLI. Cockpit leaves your personal and project rule files alone.

### Direct ChatGPT (`chatgpt_plan`)
- On local Windows, choose **Providers → ChatGPT → Continue with ChatGPT**. Approve plan use in your browser. Cockpit protects the session with Windows DPAPI. **Sign out** disconnects Cockpit independently of Codex.
- With both providers signed in, **Codex** shows one set of limits from the Codex account and workspace. Cockpit totals their turns and tokens on that card and keeps individual records in the activity history. **Manage usage** opens [ChatGPT usage settings](https://chatgpt.com/settings/usage) for plan and app limits.

### Codex CLI (`codex_cli`)
- Run `codex login` on the daemon host and click **Check again** in Cockpit.
- Health checks rely on the exit status of `codex login status` (6 s timeout); passing does not guarantee quota or access to every model.
- Reads the default model from `$CODEX_HOME/config.toml` or `~/.codex/config.toml` and lists visible models from the CLI’s `models_cache.json`. An explicit `model_catalog` takes precedence.
- In Work mode, `Manual` maps to `-s read-only`, `YOLO` maps to `-s workspace-write`, and workflow `network = true` enables `sandbox_workspace_write.network_access=true`.

### OpenCode CLI (`opencode_cli`)
- Inherits local `opencode` CLI configuration and discovers models via `opencode models` (filtering `provider/model` entries).
- Does **not** enforce a read-only sandbox (read-only swarm verifiers fall back to Chat mode without project tools).

### Claude Code CLI (`claude_cli`)
- Disabled by default. Enable it in **Providers** or `config.toml`:
  ```toml
  [providers.claude]
  enabled = true
  transport = "claude_cli"
  binary = "claude"
  default_effort = "high"
  permission_mode = "acceptEdits"   # or "dontAsk" / "bypassPermissions"
  allowed_tools = ["Read", "Edit", "Write", "Glob", "Grep"]
  ```
- In Chat mode, tools are disabled (`--tools ""`). In `read_only` workflow/swarm steps, only `Read,Glob,Grep` are allowed. In `workspace_write` steps without `network = true`, `WebFetch` and `WebSearch` are disallowed unless `permission_mode = "bypassPermissions"`.

### Built-In Cloud Providers on Windows (`ollama-cloud` & `opencode-go`)
On Windows, Cockpit ships two built-in `openai_compat` cloud profiles (disabled until connected; cannot be deleted):
- **`ollama-cloud`** (`Ollama Cloud`, `https://ollama.com/v1`) — Verified via `POST https://ollama.com/api/me` and model list `GET https://ollama.com/v1/models`.
- **`opencode-go`** (`OpenCode Go API`, `https://opencode.ai/inference/go/v1`) — Verified via `GET https://opencode.ai/console/api/v1/models` (requires *Models Read* permission).

**Saving & migrating keys via Windows Credential Manager:**
1. Open **Providers** (or **Setup guide**) on a local Windows desktop connection, paste your key into **Paste API key**, and click **Connect** (or **Verify & replace**).
2. Cockpit validates key format (`1–2,560` ASCII graphic characters, no spaces/newlines), verifies account access and model availability without billable turns, and stores the key in **Windows Credential Manager** (`CRED_TYPE_GENERIC`, `CRED_PERSIST_LOCAL_MACHINE`, target `com.cockpit.desktop/api/<provider_id>`).
3. Credentials are strictly bound to their exact built-in provider ID and origin (`Cloud::bound`)—they are never sent to a modified `base_url`, never stored in `config.toml` or SQLite, and never readable back by the UI.
4. **Migrating an existing plaintext key file**: If `~/.config/cockpit/keys/ollama-cloud.key` or `~/.config/cockpit/keys/opencode-go.key` exists (regular file, `<= 4096` bytes, no symlinks/reparse points), click **Protect existing key file → Verify & move**. Cockpit verifies the key, saves it to Credential Manager, confirms the live daemon connection, and only then removes the plaintext file.
5. Click **Forget saved key → Remove key** to delete the credential and disable the provider.

### Ollama & Custom OpenAI-Compatible Providers (`openai_compat`)
- `ollama` is enabled by default pointing at `http://localhost:11434/v1` with no API key required.
- Any OpenAI-compatible HTTP endpoint (cloud APIs or local servers like LM Studio) uses `transport = "openai_compat"`.
- Models are fetched from `GET <base_url>/models`, falling back to `model_catalog` if configured. HTTP redirects are disabled, so use the exact API base URL (trailing `/` is stripped automatically).
- **Credential resolution precedence**: `api_key_file` → `api_key_env` → Windows Credential Manager (for built-in `ollama-cloud` / `opencode-go` only).

#### Setting Up API Keys (Custom Endpoints & Linux/macOS)

Cockpit **never stores raw API keys inside `config.toml` or SQLite**. Instead, point each custom provider at either a **key file (`api_key_file`)** or an **environment variable name (`api_key_env`)**. When both are set, **`api_key_file` takes precedence**.

> **Common pitfall:** Enter the **variable name** (such as `OPENROUTER_API_KEY`) in `api_key_env`—never paste the secret key itself (`sk-...`) into `api_key_env` or `config.toml`.

**Option A: Key file (`api_key_file`) — Recommended for desktop & background daemons**

GUI-launched apps (Windows Start menu, macOS Dock) and `systemd` services do not inherit interactive shell exports. Storing each key in a private file works reliably across launches, and Cockpit re-reads the file on each request so key rotation takes effect immediately without restarting `cockpitd`.

- `api_key_file` **must be an absolute path** (do not use `~/`). Leading and trailing whitespace/newlines are trimmed automatically.

Windows (PowerShell):
```powershell
$keyDir = "$env:USERPROFILE\.config\cockpit\keys"
New-Item -ItemType Directory -Force -Path $keyDir | Out-Null
Set-Content -Path "$keyDir\openrouter.key" -Value "sk-or-v1-..." -NoNewline
# Copy this exact absolute path into api_key_file:
"$keyDir\openrouter.key"
```

macOS / Linux:
```sh
mkdir -p ~/.config/cockpit/keys
chmod 700 ~/.config/cockpit/keys
printf '%s' 'sk-or-v1-...' > ~/.config/cockpit/keys/openrouter.key
chmod 600 ~/.config/cockpit/keys/openrouter.key
# Print the exact absolute path to paste into api_key_file:
echo "$HOME/.config/cockpit/keys/openrouter.key"
```

**Option B: Environment variable (`api_key_env`)**

- **Windows (persistent user env var):**
  ```powershell
  setx OPENROUTER_API_KEY "sk-or-v1-..."
  ```
  Close and reopen Cockpit (and stop any background `cockpitd.exe`) so the new process inherits the variable.
- **Linux dev box (`systemd`):** Add `OPENROUTER_API_KEY=sk-or-v1-...` to `~/.config/cockpit/devbox.env` (`chmod 600`) and restart `systemctl --user restart cockpit-devbox.service` between jobs.
- **Terminal launch (macOS/Linux):** Export the variable in the shell that starts `cockpitd` or `cockpit-desktop`.

#### Adding a Provider in the UI (6 Built-In Presets)

Open **Providers → Add provider** and click a preset (or enter a custom endpoint), set either **API key file** (recommended) or **API key env var**, optionally set PAYG rates (`Input $/1M tok`, `Output $/1M tok`) for spend tracking, save, and click **Check**:

| Preset | Provider ID | Base URL | Default `api_key_env` | Billing Mode | Default Fallback Models |
| --- | --- | --- | --- | --- | --- |
| **OpenRouter** | `openrouter` | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY` | `payg` | *(fetched from `/models`)* |
| **OpenAI** | `openai` | `https://api.openai.com/v1` | `OPENAI_API_KEY` | `payg` | `gpt-4.1`, `o4-mini` |
| **DeepSeek** | `deepseek` | `https://api.deepseek.com/v1` | `DEEPSEEK_API_KEY` | `payg` | `deepseek-chat`, `deepseek-reasoner` |
| **Groq** | `groq` | `https://api.groq.com/openai/v1` | `GROQ_API_KEY` | `payg` | *(fetched from `/models`)* |
| **Together** | `together` | `https://api.together.xyz/v1` | `TOGETHER_API_KEY` | `payg` | *(fetched from `/models`)* |
| **LM Studio** | `lmstudio` | `http://localhost:1234/v1` | *(none)* | `local` | *(fetched from `/models`)* |

Or add the same configuration directly in `~/.config/cockpit/config.toml`:

```toml
[providers.openrouter]
transport = "openai_compat"
base_url = "https://openrouter.ai/api/v1"
api_key_file = "/absolute/path/to/openrouter.key"
# Alternative (if set in the daemon's environment):
# api_key_env = "OPENROUTER_API_KEY"
```

#### Troubleshooting API Keys
- **`api_key_file must be an absolute path`**: Replace `~/...` or relative paths with the full path (`C:\Users\...` or `/home/...`).
- **`API key is missing or empty`**: If using `api_key_env`, verify the variable is exported in the environment that launched `cockpitd` (restart `cockpitd` after `setx` or editing `devbox.env`), or switch to `api_key_file`.
- **`Could not read API key file`**: Confirm the path exists on the **daemon host** (on remote dev boxes, key files live on the Linux server, not your Windows laptop) and is readable by the daemon user.

### Binary Resolution (CLI Providers)
When `binary` is a bare command name (e.g., `agy`, `codex`, `claude`, `opencode`), Cockpit searches `PATH` plus common user install directories:
- **Windows**: `%USERPROFILE%\.local\bin`, `.claude\local`, `.opencode\bin`, `%APPDATA%\npm`, `%LOCALAPPDATA%\agy\bin`, `Programs\OpenAI\Codex\bin`, `Programs\Antigravity\bin`, `Programs\Antigravity\resources\app\bin`, `C:\nvm4w\nodejs`.
- **Unix**: `~/.local/bin`, `~/.claude/local`, `~/.opencode/bin`, `/opt/node-v22/bin`.

## Built-In Tools (In-Process Execution)

In Work mode, OpenAI-compatible providers and direct ChatGPT OAuth sessions use Cockpit’s built-in workspace tools. CLI providers keep their own tools.

| Tool | Purpose & Limits |
| --- | --- |
| `CodeIndex` | Finds definitions, calls, type uses, imports and related tests. Can trace a call path or estimate which code a change affects. |
| `Read` | Reads UTF-8 text files with line numbers (`offset`, `limit` 1..2000; 48 KiB output cap; rejects binary files). |
| `Write` | Atomic write (`.cockpit-<id>.tmp` + rename; creates parent dirs; 5 MiB cap; blocked in `read_only`). |
| `Edit` | Exact literal string replacement (`replace_all` optional; blocked in `read_only`). |
| `Grep` | Regex search respecting `.gitignore` (`content` / `files_with_matches` / `count`; up to 1,000 results; 500-char line cap). |
| `Glob` | Glob file listing respecting `.gitignore`, sorted newest-first (capped at 200 paths). |
| `consult_role` | Calls an assigned Board role (up to 3 distinct roles per turn, once each; answer truncated at 12,000 chars). Offered when Board roles exist outside a swarm. |

All file tools enforce strict canonical-path confinement inside the active workspace root (blocking path traversal and symlink escape beyond the workspace), strip unsafe terminal control characters, and enforce a 60-second timeout per file tool call.

### Exploring a codebase

Ask “Which adapters call `execute_call`, and how does it reach `grep`?” Cockpit can add a short list of relevant symbols and file locations to the current Work request. It uses the current task to select hints, leaves them out of saved chat history, and proceeds without hints if selection takes more than two seconds. CLI providers keep their own navigation tools. Chat and swarm planning skip the index. Consultations with workspace tools can query it explicitly.

The model can use the following `CodeIndex` operations to follow up.

| Goal | Example tool arguments |
| --- | --- |
| See prominent symbols across the workspace | `{"operation":"overview"}` |
| Search a name or filename, including examples of links | `{"query":"execute_call"}` |
| Find definitions or list a file in source order | `{"operation":"definition","query":"send_turn"}` or `{"operation":"outline","path":"src/lib.rs"}` |
| Trace calls in either direction | `{"operation":"callers","query":"execute_call"}` or `{"operation":"callees","query":"execute_call"}` |
| Follow calls, type uses and imports back to their sources | `{"operation":"references","query":"TurnRequest"}` |
| Find modules that import a file | `{"operation":"importers","query":"src/lib.ts"}` |
| Find potential dependents or related tests | `{"operation":"impact","query":"execute_call","depth":3}` or `{"operation":"tests","query":"execute_call"}` |
| Find a shortest directed call path | `{"operation":"path","query":"execute_call","to":"grep"}` |

Search accepts case-insensitive fragments. For graph queries, disambiguate an exact name with `Owner::name`, `file:line` or `file::Owner::name`. The optional `path` field restricts the entire graph to a file or subtree. Traversal goes one hop by default, four for impact and tests, and eight for call paths. The maximum is eight. Output defaults to 15 results and about 1,024 tokens. Set `limit` (1–50) and `token_budget` (128–2,048) to adjust it.

Cockpit uses Tree-sitter locally for Rust, Go, Python, JavaScript, JSX, TypeScript, TSX and Svelte script blocks. Links are labeled by evidence, including local definitions, imports, qualified names and inferences. Aliases and typed receivers can resolve across files. Dynamic calls, macros and ambiguous names can leave gaps. Verify important links in the source and use `Grep` for other languages or text.

Each query checks workspace visibility and file metadata. The index skips ignored and protected paths, symlinks, hidden files and common build and dependency directories. A scan covers up to 5,000 files, 32 MiB total, 512 KiB per file and 150,000 structural records. Narrow `path` if results are partial.

Open **Wiki & Memory → Workspace → Code index** and refresh the workspace to see scan coverage, reuse, tool calls and reported input by provider and model. Hint and full-file sizes use four bytes per estimated token. They measure text volume only. Reported input includes the provider's rounds for each turn. See [code index settings](../reference/configuration.md#code_index) for storage and privacy controls.

## Default Model Tiers

Workflow steps can specify a `tier` (`heavy`, `medium`, or `light`) instead of hardcoding a model ID. Built-in defaults are merged automatically unless overridden under `[providers.<id>.tiers]`:

| Provider | `heavy` | `medium` | `light` |
| --- | --- | --- | --- |
| `gemini` | `gemini-4-neon` | `gemini-4-neon` | `gemini-4-neon` |
| `codex` | `gpt-6.2-astra` | `gpt-6.2-astra` | `gpt-6.2-sol` |
| `claude` | `claude-opus-5-5` | `claude-sonnet-5-5` | `claude-sonnet-5-5` |

## Usage Tracking, Billing Modes & Live Quotas

Every completed turn records a `usage_events` row in SQLite (`input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, `reasoning_tokens`, `latency_ms`, `usage_source`: `exact` | `estimated` | `unavailable`, and `role_kind`: `driver` | `subagent`).

Each provider has a resolved `billing_mode`:
- **`local`** — Default for keyless `openai_compat` endpoints on `localhost` / `127.0.0.1` / `[::1]` (reports no API spend or rate limits).
- **`payg`** — Default for keyed or remote `openai_compat` endpoints. Configure `input_price_per_mtok`, `output_price_per_mtok`, and optional manual `credits_balance_usd` on the provider card (or in `config.toml`) to display estimated spend.
- **`subscription`** — Default for CLI providers, and built-in Windows cloud profiles (`ollama-cloud`, `opencode-go`).

### Shared Live Account Probes & Caching
`cockpitd` maintains a single shared `QuotaCache` across all connected clients (`GET /api/providers/quotas?mode=visible|active|manual`):
- **Automatic polling**: Refreshes every **60 s** (`mode=visible`) while the Usage dashboard or popover is open, and every **5 minutes** (`mode=active`) elsewhere—automatically pausing when the window is hidden, offline, or idle for 5 minutes. `GET /api/bootstrap` returns cached snapshots without spawning new probes.
- **Rate-limit backoff**: Honors HTTP `Retry-After` headers on `429`/`503` responses (default 300 s cooldown), including on manual **CHECK LIMITS** clicks.
- **Supported read-only live probes**:
  - `agy_acp` / `agy_cli` → `agy usage --json` (grouped buckets, credit units, remaining USD).
  - `codex_cli` → short-lived `codex app-server` (`account/rateLimits/read` for 5h/Daily/Weekly windows and credits).
  - `opencode_cli` → `opencode api experimental.usage.limits` (rolling window, monthly budgets, prepaid balance).
  - `ollama-cloud` → `GET https://ollama.com/api/balance` + `GET https://ollama.com/api/usage?range=24h` (session/monthly included limits, purchased balance, 24 h USD usage).
  - **OpenCode Go API** uses the Go key as a bearer token for `GET https://opencode.ai/inference/go/v1/usage`. It displays the five-hour, weekly and monthly percentages and reset times. No Console billing permission is needed. The **OpenCode CLI** has separate limits. On local Windows desktops with a saved Go key and the API profile disabled, **Check Go usage** reads the meters once without enabling the profile or moving the key.
  - OpenRouter (`openrouter.ai`) → `GET /credits` (spend and remaining balance).

Open **Usage** in the sidebar for the quick flyout popover, or **Full dashboard** to filter local Cockpit activity by time window (`Today` / `7D` / `30D` / `All`), project, and role (`driver` / `subagent`), inspect current account limits/balances separately, and export usage tables to **CSV** or **JSON**.
