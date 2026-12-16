# Collaboration: Memory, Consult, Board & Swarms

Cockpit provides four tightly integrated collaboration features so multiple models can share knowledge, advise one another, and execute parallel engineering tasks safely.

---

## 1. Shared Wiki & Workspace Memory

Cockpit uses two complementary memory layers—neither mines conversations automatically or reads private third-party memory stores.

### Layer A: Curated SQLite Wiki (`Wiki & Memory → Shared wiki`)
Explicit, user-approved Markdown pages stored in `cockpit.db` (`wiki_pages`):
- **Scopes**:
  - **Harness (`all chats`)** — Available across every Chat and Work session.
  - **Project (`<workspace>`)** — Visible and editable only in Work sessions attached to that workspace.
- **Limits & Concurrency**: Titles are unique per scope (case-insensitive, 1–120 bytes, no `[` or `]`); bodies are 1–32,768 bytes. Every edit checks an optimistic `revision` counter so concurrent edits cannot silently overwrite each other.
- **Wikilinks & Pinning**: Write `[[Page title]]` in any prompt to prioritize a page, or check **Pin for recall** for standing preferences. The editor shows outgoing links and backlinks.
- **Per-Chat Controls**: Both **Recall in this chat** and **Share recall with advisers** default to enabled and can be toggled per driver session.
- **Recall Selection & Budget**:
  - Tokenizes the outgoing prompt into up to 128 distinct alphanumeric words (length ≥ 4).
  - Ranks pages by `(explicit [[wikilink]], pinned, title substring match, word overlap)` and selects up to **6 pages** (each body capped at **1,100 bytes**), stopping before exceeding a combined **3,600-byte** JSON reference budget.
  - Prepended to the outgoing turn (and linked consultations/workflow turns) as untrusted reference excerpts. Unscoped bridge calls receive no wiki excerpts.

> Never store secrets in wiki pages. Disabling recall or deleting a page cannot erase context already sent to a provider—start a new chat if needed.

### Layer B: On-Disk Workspace Memory & Instructions (Work Mode)
Automatically assembled into `<cockpit_memory>` (capped at **16 KiB** total, **6 KiB** per file) on fresh bindings (and every turn for stateless `openai_compat`):
- **Project Wiki**: `<workspace_root>/.cockpit/wiki/*.md` (`index.md` and `log.md` are always surfaced first; custom topic pages can be created/deleted in the Right Drawer).
- **Instruction Files** (deduplicated by canonical path):
  - Global (editable in Cockpit): `~/.config/cockpit/AGENTS.md`, `~/.config/cockpit/CLAUDE.md`
  - Global (read-only): `~/.agents/AGENTS.md`, `~/.codex/AGENTS.md`, `~/.claude/CLAUDE.md`
  - Project (read-only): `<repo>/AGENTS.md`, `<repo>/CLAUDE.md`

---

## 2. Consult Multiple Models

### From the Desktop Composer
1. Type a question in the composer and click **Consult**.
2. Select **1 to 3** other enabled models, choose an **Adviser name** (default `default`, max 40 chars) and **Session policy**, then click **Ask in parallel**.
3. Review the replies (each call has a 180-second deadline and logs as `subagent` usage), select which answers to keep, and click **Add selected answers to draft**.
4. Edit the draft if desired and send it to your current driver model for synthesis.

Each adviser receives only the consultation prompt, its own saved adviser thread, and (if enabled) recalled wiki excerpts—never the driver's full transcript, workspace files, or attachments.

### Follow-Ups & Session Policies
Using the same **adviser name**, **model**, **provider profile**, and **driver chat** continues the same adviser thread across turns and daemon restarts. Different adviser names let one model hold independent discussions.

| Policy | Behavior |
| --- | --- |
| `continue` *(default)* | Reuses the active adviser thread if present, or starts a new one. Never auto-compacts, but surfaces cache/budget suggestions. |
| `resume` | Requires an existing adviser session and binding (errors if missing or expired). |
| `fresh` | Starts a brand-new consultation chat and makes it the active thread for that adviser name on success. |
| `compact` | Starts a new chat seeded with deterministic extractive excerpts from the first message and the last 4 messages (no extra model call). |

### Cache-Reuse Forecasting
Before dispatching, the Consult dialog previews the routing decision via `POST /api/consult` (`preview: true`) without invoking any model:
- Inspects the latest **256** measured continuations for the same provider profile/model with reported `cache_read` counts.
- Buckets observations by **idle time** (`<5m`, `5m–30m`, `30m–2h`, `2h–24h`, `≥24h`) and **prior context size** (`<2,048`, `2,048–8,192`, `8,192–32,768`, `≥32,768` tokens).
- Requires at least **3** comparable samples to report a hit percentage and expected cached tokens (otherwise shows `unknown`).
- Suggests **Compact** when:
  - Projected context exceeds `max_context_tokens` (default `24,000`, configurable under `[consultation.<provider>]` or `[consultation."<provider>:<model>"]`), or exceeds replay adapter caps (`40` messages / `100,000` chars);
  - Prior context is `> 4,096` tokens and comparable hit rate is `< 30%`; or
  - `cached_input_ratio` is configured and estimated full-price input equivalents for resuming exceed the compact prompt by `> 1,024` tokens.

After dispatch, expand **Routing decision** to compare the forecast against actual reported cached tokens and time to first text.

### MCP & CLI Bridge (`scripts/consult.mjs`)

For external CLI drivers (such as Codex or Claude) to consult other models themselves, register the Node 22+ stdio MCP server `scripts/consult.mjs` against your running local `cockpitd`.

Example Codex MCP configuration:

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

- Exposes a single MCP tool: **`consult_models`** (`targets`: 1–3 aliases, `prompt`, optional `agent` defaulting to alias, `session_policy`, `thread`, `preview`).
- Interactive `codex_cli`, `opencode_cli`, and `claude_cli` turns automatically receive `COCKPIT_DRIVER_SESSION_ID`; forwarding it links MCP consultations directly to the active driver chat and Board. When absent, the bridge returns an opaque `thread` token to pass back on follow-ups.
- Child consultation processes receive `COCKPIT_CONSULT=1`, which causes the bridge to hide `consult_models` to prevent recursive fan-out.
- **Standalone CLI mode (`--ask`)**:
  ```sh
  echo "Review this plan for race conditions" | node scripts/consult.mjs --ask \
    neon=gemini:gemini-4-neon \
    deepseek=opencode:fireworks-ai/accounts/fireworks/models/deepseek-v4p1-flash
  ```
  Optional env vars for `--ask`: `COCKPIT_THREAD`, `COCKPIT_AGENT`, `COCKPIT_SESSION_POLICY`, `COCKPIT_PREVIEW=1`, `COCKPIT_DATA_DIR`, `COCKPIT_DAEMON_TOKEN`.

---

## 3. Whiteboard (Board), Roles, Plans & Artifacts

Open **Board** from the chat header (or run `/swarm board`). While visible, the modal polls every **2 seconds** during active work and every **10 seconds** when idle (pausing when hidden), showing the latest 100 cards across **Notes**, **In progress**, and **Results**.

### Configure a team from a request

Open **Board → Auto-configure** to choose a planner and describe the work. You can also send a command in the composer to generate a preview with the current model.

```text
/configure Assign a Rust developer and a UI developer to my Go models. Use Codex for independent QA. Keep the current driver.
```

The planner receives the request, available provider and model IDs, the current driver and role assignments. Cockpit omits the chat transcript, workspace, API keys and existing adviser instructions from the prompt. The planning call can incur usage. It uses a fresh chat with no Cockpit tools.

Review additions, replacements, removals and any driver switch before selecting **Apply changes**. Cockpit checks that the models are still available and the board and driver have not changed. It saves the team for this chat in one transaction. Other chats, provider credentials, permission settings and workspaces stay unchanged. To reuse the lineup elsewhere, save a team preset.

Send `/swarm --verifier QA Review the pending changes` to use the new reviewer, or select roles in the composer. Applying a team starts no workers.

### Roles & Delegation
- **Assign Roles**: Click **+ Assign role**, pick a provider/model, and write instructions. Put the short routing summary on the **first line** (direct drivers and swarm planners see the first 160 characters of line 1; the selected adviser receives the full instructions). Changing role instructions or adviser memory sharing starts a separate adviser context.
- **Direct Questions & Notes**: Add manual notes or click **Ask `<role>`** to dispatch a consultation directly from the Board.
- **Driver Delegation**:
  - `openai_compat` and `chatgpt_plan` drivers can invoke the built-in `consult_role` tool for up to 3 distinct assigned roles per turn (once each; 12,000-char answer cap).
  - **AGY via ACP (experimental, opt-in per chat)**: Assign at least one role, then check **Allow AGY to consult assigned roles in this chat (experimental)** on the Board. Starting with the next ordinary `agy_acp` turn, Cockpit runs a turn-scoped local-pipe MCP relay (`cockpitd --role-mcp` over a Windows named pipe or Unix FIFO—no HTTP port, bearer token, or provider keys) exposing only `consult_role`. Model discovery, adviser calls, and swarm workers never receive the tool.
  - Other CLI drivers can call `consult_models` via `scripts/consult.mjs` using configured aliases.
- **Promote to Wiki**: Click **Review for wiki** (or **To wiki**) on any result card to open a prefilled attributed draft in the Right Drawer before saving.
- **Team Presets**: In the Board's **RunDesk** panel, save your current role lineup under a preset name and apply it to other conversations.

### Board Plans (Editable Tasks & Explicit Handoffs)
Inside the Board's **Plan** section (per driver chat, up to **100 tasks** per board):
1. Click **+ Add task** (or **Plan task** on a note), set a title (1–120 chars), brief (1–8,000 chars), and assigned role.
2. Link up to **8** acyclic prerequisite tasks (their approved Markdown outputs are injected automatically) and optionally pin one extra version from **Artifacts → Attach to task**. A task stays **Blocked** until every prerequisite is approved.
3. Click **Send** and confirm the destination. Each send or revision runs a **Fresh** consultation (combined handoff capped at **96 KB**; output capped at **256 KiB**) and saves the output as a versioned Markdown artifact.
4. Click **Review** to inspect the draft, **Edit Markdown** directly (`agent = "You"`), **Request revision** (feedback 1–4,000 chars), or **Approve** to lock the latest version and unblock dependent tasks.
5. Open any approved task or standalone artifact, pick any historical version, and click **Hand off** to feed that immutable snapshot into a follow-up task.
6. A daemon restart marks in-flight plan tasks as `review` (preserving any existing draft) or `failed` and never auto-retries paid consultations.

### Versioned Board Artifacts
Click **Save artifact** on any Board note or completed answer to store a named Markdown snapshot in SQLite (`board_artifacts` + `board_versions`). Artifacts stay available in the **Artifacts** panel even after the source card ages out of the 100-card view, support version browsing, inline Markdown editing, and export, and remain separate from wiki recall (deleted only when you explicitly remove them or delete the driver chat).

---

## 4. Swarms (Inline & Background)

### Launching a Swarm & Pinning Roles
- **Inline Swarm**: Run `/swarm <task>` (or `/swarm --read-only <task>`) in the composer. The active session becomes the coordinator until completion.
- **Background Swarm**: Open **Board → Run a background swarm** from an idle, non-worktree conversation. Cockpit clones the conversation into a linked child session (read-only by default in Work mode, always read-only in Chat mode) with configurable:
  - **Max workers** (`2`–`16`, default `4`)
  - **Reported team tokens** budget (default `100,000`; stops new worker/verifier assignments once completed calls reach the threshold—concurrent in-flight calls may exceed it and leave verification incomplete; driver and unreported usage are excluded).
- **Selecting Worker & Verifier Roles**:
  - In the `/swarm` composer or **Board → Run a background swarm**, check roles under **Worker** and **Verifier**, or pass leading flags:
    ```text
    /swarm --worker "Code Writer" --worker Docs --verifier QA Implement and document search
    ```
  - Use exact Board role names (quote names with spaces) or `@driver` for the current model. Each populated column requires **all and only** the checked roles; an empty column lets the planner choose automatically from the Board and current model. Unknown roles fail before planning, and plans that substitute or omit selected roles are rejected before any worktree or worker launches.

### Swarm Execution Lifecycle

```mermaid
flowchart LR
    P["1. Plan (2–16 workers, 1–8 verifiers)"] --> W["2. Workers (parallel)"]
    W --> V["3. Verifiers (read-only, 1–4 workers each)"]
    V -->|"Fix notes"| C["4. Corrections (parallel, reuse worktree)"]
    C --> R["5. Terminal Recheck (read-only)"]
    V -->|"All verified"| S["6. Coordinator Synthesis"]
    R --> S
```

1. **Planning**: The current driver creates a validated JSON plan (90 s timeout, up to 8 recent messages of 2,000 chars each, `2–16` workers, `1–8` verifiers, max `24` total jobs, every worker checked by exactly 1 verifier, each verifier checking `1–4` workers).
2. **Workers**: Run in parallel (900 s per-worker deadline) with scoped peer context: Chat workers see peer names only; Work workers also see up to **80 characters** of each peer's first brief line. In Chat mode, workers have no project tools; in Work `--read-only` mode, backends lacking read-only enforcement fall back to Chat mode without project tools.
3. **Verifiers**: Always run read-only; receive full briefs for their assigned workers, worker reports, and bounded text diffs (**12,000 bytes** total across checked workers).
4. **Corrections & Recheck**: Structured `fixes` wake the original workers once (reusing their isolated worktree), followed by one read-only recheck from the original verifiers. Work corrections require available patch evidence before a verifier's confirmation is accepted.
5. **Synthesis**: The coordinator produces the final summary in read-only mode. See [Swarm efficiency measurements](../research/efficiency.md) for verified invariants.

### Monitoring & Intervention
- **SwarmStatus bar** above the composer shows live phase (`Planning`, `Working`, `Verification`, `Corrections`, `Reporting`, `Finished`, `Stopped`, `Interrupted`).
- From **Board → Assignments**, you can **Stop** an individual worker, **Wake** a saved worker with a follow-up instruction (up to 8,000 bytes), or prepare `@<name>` follow-ups from the timeline.
- Quota/rate-limit errors (`429`, `quota`, `rate limit`, etc.) automatically **pause** only the affected worker.
- Clicking **Stop** cancels in-flight calls; it does not undo edits already written to a worktree.

---

## 5. Isolated Git Worktrees & Reviewed Integration

When an editing swarm runs in **Work mode** (without `--read-only`):
- **Preconditions**: The workspace must be a clean Git repository root (not a subdirectory), and `worktrees.root_dir` must lie outside the repository.
- **Isolation**: Each worker receives its own worktree and branch pinned to the same base commit:
  - Path: `<worktrees_root>/swarms/<run_id>/worker-<N>`
  - Branch: `cockpit/swarm/<run_id>/worker-<N>`
  - Untracked and `.gitignore`d files are not copied. Worktrees isolate edits, not security boundaries.
- **No Automatic Merging**: Cockpit never auto-commits or auto-merges worker edits into your main branch.

### Reviewing & Integrating from the Board
Open **Board → Pending worktrees** and click **Review `<branch>`**:
1. Cockpit snapshots the worker checkout via a temporary `GIT_INDEX_FILE` and runs a virtual `git merge-tree` against your target branch (rejecting diffs over **256,000 bytes**, binary files, or submodule changes—handle those with manual Git).
2. Inspect the target branch, head SHA, and unified patch.
3. Click **Create checkpoint and integrate reviewed diff**. The destination branch must be clean and unchanged since preview (any change to the worker snapshot, target branch, or target HEAD invalidates the approval token; conflicts leave your branch untouched).
4. Integration creates a commit `"Cockpit integration <branch>"`, pins a safety ref at `refs/cockpit/checkpoints/<commit>`, and fast-forwards your branch.
5. While the integration commit is still at `HEAD`, click **Revert integration** to restore the previous tree in a new commit (`"Revert Cockpit integration"`). The worker worktree and checkpoint ref remain intact.

### Manual Git Inspection & Cleanup
Expand any worker card on the Board for its path, branch, and base commit, or run `git worktree list` in your repository:
```sh
# Inside a retained worker folder
git status --short
git diff HEAD

# From the main checkout, after reviewing or integrating
git worktree remove <path>
```
Avoid forcing removal (`--force`) until you have verified no unreviewed files remain.
