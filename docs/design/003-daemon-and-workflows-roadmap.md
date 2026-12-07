# Cockpit — Daemon, Automation API & Deterministic Workflows Roadmap (003)

- **Status:** Ratified by Nathan 2026-12-03 (approved `cockpitd` single-writer daemon split, opt-in workflows, and `claude_cli` disabled by default)
- **Date:** 2026-12-02
- **Audience:** Nathan (design sign-off), Mitchell (implementation & workflows)
- **Builds on:** [001-architecture.md](001-architecture.md), Supervised Skill Chains (`crates/cockpit-core/src/workflow.rs`), and [openai-compat-adapter.md](../tasks/openai-compat-adapter.md).

---

## 1. Design Principle

Keep `cockpit-core` **100% generic and workbench-focused**. Every capability in this roadmap serves any Cockpit user (headless daemon, remote attach, structured workflow gates, worktree isolation, Claude Code CLI support) with zero external-app-specific concepts, schemas, or presets in the repository.

---

## 2. Five Architectural Decisions Locked Before Implementation

1. **Single-writer daemon (`cockpitd`) + thin desktop client:**
   - Today `src-tauri/src/main.rs` opens `cockpit.db` directly, calls `recover_interrupted_workflow_runs()` on startup, and holds `active_runs` in memory. Two processes cannot share `cockpit.db` as independent runners without corrupting live run state.
   - `cockpitd` becomes the **single engine** owning SQLite, `TurnExecutor`, `PipelineRunner`, triggers, and the loopback HTTP/SSE API.
   - `cockpit-desktop` auto-attaches to a configured/running `cockpitd` (local loopback or remote URL over Tailscale) or auto-spawns a managed local `cockpitd` automatically—preserving zero-friction desktop UX while unlocking headless `launchd`/service mode and remote GUI attach.
2. **Artifact directory (`$COCKPIT_RUN_DIR`) + stdout-validated output schemas for `read_only` steps:**
   - Every workflow run gets a run-scoped artifact directory (`<data_dir>/runs/<run_id>/steps/<step_id>/`).
   - `script` steps can write directly to `$COCKPIT_OUT/<file>`.
   - `skill` steps running under `sandbox = "read_only"` do not rely on filesystem write escapes: Cockpit validates structured JSON from the model's output (using native `--json-schema` / `--output-schema` where supported, or validated JSON extraction) and writes `$COCKPIT_OUT/<file>` itself after schema validation (1 auto-retry, then escalation gate).
3. **Autonomous runs & trigger state in SQLite:**
   - `POST /api/runs` and `[trigger]` blocks auto-create a Work-mode session under the target `workspace_id` instead of requiring a pre-existing interactive chat session.
   - Triggers track `(workflow_id, dedupe_key)` and optional opaque watermark/state JSON in SQLite so trigger scripts stay pure and never launch duplicate runs for the same entity (e.g., `pr:1234`).
4. **Honest crash/restart recovery (`interrupted` vs `unknown`):**
   - Pure/read-only steps interrupted by a daemon restart recover as `interrupted` (safe to resume).
   - Side-effecting steps (`script` marked `side_effecting = true`, remote SSH/GPU commands, or other non-idempotent external calls) recover as `unknown` on restart—requiring explicit human confirmation (`confirm_unknown`) before re-running.
   - All step kinds (`skill`, `check`, `script`, `count`) support configurable `timeout_secs`.
5. **Worktrees + SSD hygiene in core; stacked branches stay external:**
   - `cockpit-core` owns per-run `git worktree` creation from a chosen base ref, auto-pruning on run finish/abort (or TTL), and per-workspace `env` config (e.g., shared `CARGO_TARGET_DIR` / `SCCACHE_DIR` to protect 256 GB SSDs).
   - Opinionated PR stacking (`git rebase --update-refs`, stack tables, PR target retargeting) lives in external scripts invoked by `script` steps rather than adding a bespoke VCS stack engine to `cockpit-core`.

---

## 3. Build Order (Prerequisite + 4 Slices)

| Slice | Scope | Spec / Status | Unlocks |
| --- | --- | --- | --- |
| **Pre-Slice 1: Core hardening & UI cleanup** | Enforce `SandboxPolicy::ReadOnly` in `agy_acp`, add `supports_readonly_sandbox` capability, share `kill_process_tree` across CLI adapters, replace `list_sessions()` N+1 in `workflow.rs`, hydrate custom providers, and remove/hide unwired UI stubs. | [core-hardening-and-ui-cleanup.md](../tasks/core-hardening-and-ui-cleanup.md) *(Implemented)* | Trustworthy sandbox enforcement, clean Windows process cancellation, and honest UI before building on top of `cockpit-core`. |
| **Slice 1: `claude_cli` adapter** | Official Claude Code CLI (`claude -p --output-format stream-json --verbose`) behind `Backend`, disabled by default in config, `acceptEdits` + scoped tools for `WorkspaceWrite` (opt-in bypass), Step 0 live probe + fixture tests. | [claude-cli-adapter.md](../tasks/claude-cli-adapter.md) *(Implemented)* | Running Claude Code inside Cockpit chat and Work-mode workflows (including employer Claude Work accounts). |
| **Slice 2: `cockpitd` single engine + thin desktop client + HTTP/SSE API** | Extract `cockpitd` binary owning `cockpit-core` + `axum` loopback HTTP/SSE API (`/api/workspaces`, `/api/workflows`, `/api/runs` with `idempotency_key`, `/api/gates?status=open`, `/api/runs/{id}/gates/{gate_id}` with Bearer auth + `gate_revision` `409`/`422` + optional generic `webhook_url`). `cockpit-desktop` auto-attaches or auto-spawns local `cockpitd`. | [cockpitd-daemon-and-http-api.md](../tasks/cockpitd-daemon-and-http-api.md) *(Implemented)* | 24/7 headless Mac mini & background work-laptop runs, remote MBP GUI attach, single contract shared by UI and external automation. |
| **Slice 3: Deterministic workflow primitives + structured gates + triggers** | Split `workflow.rs` into submodules, add `$COCKPIT_RUN_DIR` artifact store, stdout-validated skill `output` schemas, `script` & `count` step kinds, 4 typed gate forms (`approve`, `pick_one`, `edit_text`, `triage_list` with `Revise`/`Abort` + `422` validation), `[trigger]` interval scheduler with `dedupe_key` & watermarks, per-step `timeout_secs`, and `unknown` crash recovery state. | [deterministic-workflows-and-triggers.md](../tasks/deterministic-workflows-and-triggers.md) *(Implemented)* | Zero-token polling triggers, code-owned review/fix loops, structured decision cards in Cockpit UI & external clients (e.g., Handle PR comments end-to-end). |
| **Slice 4: Optional worktrees (sessions & workflows) & workspace env** | Opt-in `git worktree` isolation for both interactive Work sessions (Claude Code style) and per-run workflows (base ref + auto-cleanup/TTL policy), plus per-workspace `env` maps (`CARGO_TARGET_DIR` / `sccache`). External orchestrators drive `cockpitd` directly via its HTTP/SSE API rather than Cockpit embedding a downstream orchestrator adapter. | [worktrees-and-workspace-env.md](../tasks/worktrees-and-workspace-env.md) *(Implemented)* | Concurrent isolated sessions and runs without SSD bloat, safe autonomous dispatch from external orchestrators, and external stack scripts via `script` steps. |

---

## 4. Open Questions for Nathan Before Slices 2–4

1. **Daemon architecture (Slice 2):** Comfortable moving to `cockpitd` as the single engine with `cockpit-desktop` auto-spawning/attaching to it (so desktop double-click UX is unchanged while enabling headless + remote attach)?
2. **Triggers in core (Slice 3):** Happy having opt-in interval `[trigger]` blocks in `cockpitd` (only active when a user workflow declares `[trigger]`)?
3. **Claude default (Slice 1):** Confirmed `providers.claude` ships `enabled = false` by default so existing setups with `agy`/`codex`/`opencode`/`ollama` see zero changes unless opted in.
