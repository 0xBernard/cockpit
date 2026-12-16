# Cockpit Documentation

> **Documented baseline:** Published `origin/main` commit `b9273c8` (SQLite schema `user_version = 11`).

**Cockpit** is a standalone desktop harness and local/remote daemon that puts multiple AI CLIs and OpenAI-compatible APIs behind one workspace, one session store, shared curated memory, multi-model collaboration, and deterministic skill workflows.

Instead of juggling separate terminal windows and re-explaining your project whenever you switch models, Cockpit keeps provider sessions warm, transfers bounded conversation history across providers on handoff, and lets models collaborate through parallel consultations, structured boards, isolated Git worktree swarms, and resumable multi-step workflows.

## Documentation Map

### User Guides
- **[Getting Started & Desktop Guide](guide/getting-started.md)** — Installation, Windows first-run onboarding, Chat vs. Work mode, model switching, UI tour, themes, updates, and keyboard shortcuts.
- **[Providers, Authentication & Quotas](guide/providers.md)** — Setup and capability matrix for Antigravity (`agy_acp`), Codex CLI, Direct ChatGPT (Windows), OpenCode CLI, Claude Code CLI, and OpenAI-compatible HTTP providers, plus built-in tools and quota tracking.
- **[Collaboration: Memory, Consult, Board & Swarms](guide/collaboration.md)** — Shared SQLite wiki, workspace instructions, parallel model consultations with cache forecasting, the `consult.mjs` MCP/CLI bridge, Whiteboard roles/presets, inline & background swarms, and reviewed Git worktree integration.
- **[Workflows, Skills, Triggers & Runs](guide/workflows.md)** — `SKILL.md` discovery, Flight Plan visual/TOML authoring, all 5 step types (`skill`, `gate`, `check`, `script`, `count`), scheduled triggers, crash recovery, and the live Workflow Runs dashboard.

### Reference
- **[Configuration, Data Layout & Environment](reference/configuration.md)** — Full `config.toml` reference, workspace environment precedence and token expansion, `COCKPIT_*` variables, data directory paths, and SQLite schema (`001`–`009`).
- **[`cockpitd` Daemon, HTTP/SSE API & Webhooks](reference/daemon-api.md)** — Running and securing `cockpitd`, desktop attach modes, complete HTTP/SSE endpoint inventory, and webhook payload schemas.
- **[Building, Testing & Releases](reference/development.md)** — Repository layout, local dev/test suites, Windows packaging, installer lifecycle checks, and GitHub Actions release automation.

### Deployment & Planning
- **[Linux Remote Dev Box & Windows SSH Tunnel](deploy/dev-box.md)** — Run `cockpitd` persistently on a Linux host with `systemd` and connect from Windows over SSH.
- **[Windows Background Daemon](deploy/windows-background.md)** — Keep `cockpitd.exe` alive across window closes via `persist_on_close` or Windows Task Scheduler.
- **[Roadmap](ROADMAP.md)** & **[Swarm Efficiency Measurements](research/efficiency.md)** — Planned milestones and verified swarm context/handoff invariants.

## System Overview

```mermaid
flowchart LR
    UI["cockpit-desktop (Tauri v2 + SvelteKit 5)"]
    MCP["scripts/consult.mjs (MCP / CLI bridge)"]
    WH["External Webhook Receivers"]

    subgraph Daemon["cockpitd (Rust / Axum HTTP + SSE)"]
        API["REST API + /api/events SSE"]
        CORE["cockpit-core (Turns, Workflows, Swarms, Worktrees)"]
        DB[("SQLite WAL (cockpit.db, v11)")]
        SCHED["Trigger Scheduler & Worktree Reaper"]
    end

    subgraph Providers["Configured Providers"]
        AGY["Antigravity (agy_acp / agy_cli)"]
        CDX["Codex CLI (codex_cli)"]
        CGPT["Direct ChatGPT (chatgpt_plan, Win)"]
        OC["OpenCode CLI (opencode_cli)"]
        CLD["Claude Code CLI (claude_cli)"]
        OAI["Ollama / OpenAI-Compatible (openai_compat)"]
    end

    UI -->|"Bearer HTTP + SSE"| API
    MCP -->|"Loopback HTTP (/api/consult)"| API
    API --> CORE
    SCHED --> CORE
    CORE --> DB
    CORE -->|"gate_waiting / run_finished"| WH
    CORE --> Providers
```

## Core Capabilities at a Glance

| Area | What Cockpit Provides |
| --- | --- |
| **Multi-provider sessions** | Switch providers/models mid-chat with persistent native session bindings (prompt-cache friendly) or bounded history replay (`40` messages / `100,000` chars). |
| **Chat vs. Work mode** | **Chat** runs in a clean scratch context without repo tools; **Work** binds to a project workspace with repository context, `@` file mentions, Git status, and sandboxed tools. |
| **Shared Memory & Wiki** | Explicit, user-approved Markdown pages in SQLite (harness-wide or project-scoped, `[[Page]]` links, pinning, optimistic concurrency) plus on-disk `.cockpit/wiki/*.md` and `AGENTS.md`/`CLAUDE.md` discovery. |
| **Parallel Consultation** | Query 1–3 advisers in parallel from the UI or via `scripts/consult.mjs` (MCP/CLI), with `continue`, `resume`, `fresh`, and `compact` policies plus empirical cache-hit forecasting. |
| **Swarms & Mission Control** | Plan and dispatch 2–16 workers + 1–8 verifiers inline (`/swarm`, with optional `--worker`/`--verifier` role pinning) or in the background, with Board plans, versioned Markdown artifacts, opt-in AGY role calls, and optional per-worker Git worktrees with explicit diff review, checkpointing, and revert. |
| **Supervised Workflows** | Deterministic TOML pipelines (`skill`, `gate`, `check`, `script`, `count`) with visual **Flight Plan** editing, scheduled script triggers, crash recovery, and artifact inspection. |
| **Local or Remote Daemon** | Auto-spawned locally by `cockpit-desktop`, kept alive in the background, or hosted on an always-on Linux dev box over an SSH tunnel (`Connect-Cockpit.ps1`) with automatic reconnect. |
