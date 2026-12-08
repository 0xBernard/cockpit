# Cockpit

A standalone desktop chat harness that sits in front of the AI CLIs/APIs Nathan already
pays for, instead of keeping 3-4 terminal windows open. One UI, many backends, shared
memory and a shared working tree.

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
