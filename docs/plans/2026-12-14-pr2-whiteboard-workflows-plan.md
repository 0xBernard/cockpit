# PR 2 — Whiteboard workflow integration

> **Repo:** `miranorthstar/cockpit` · [Planning roadmap](../ROADMAP.md) · **Prepared:** 2026-12-14 · **Baseline:** `main` at `3262e4d`
>
> **Status:** Depends on PR 1 · **Estimate:** 5 h 15 min across 6 slices, excluding PR review.

## Objective and scope

Start a plan from a task or note, follow the live workflow, edit its plan and return to the result in the current Whiteboard. Reuse [PR 1](2026-12-14-pr1-native-planning-plan.md) for preview and launch. Existing workflows launched elsewhere should also appear for their owning session.

**Layout:** Keep the session title and connection status visible. Place the task row and role actions next, followed by one conditional workflow slot (precedence: active blocking run > inline preview > non-blocking `interrupted` recovery notice; an idle Board has no empty workflow section), then the existing Notes, In progress and Results lanes. Move infrequent session tools into a disclosure, keeping pending changes and active assignments discoverable. The full editor, search, long logs and recovery stay in Workflows or Runs.

**Visual rules:** Reuse `ui/src/app.css`, IBM Plex, existing control shapes and `Icon.svelte`. Use paper for the primary action, amber for a decision, green for success and red for destructive actions or failures. Pair color with labels and symbols. Collapse to a vertical stage list at narrow widths. Keep approval reachable without a nested modal.

**Boundary:** No new Board persistence, duplicate workflow engine, changes to server APIs or worker dispatch. Start only in eligible Work sessions. A saved note remains available until explicitly removed. The plan uses the displayed workflow models, independent of the selected adviser.

## Ordered implementation slices

### W2.1 — Project session runs into a single Board view

- **Area:** State and selectors · **Size:** M (45 min) · **Depends on:** PR 1 merged
- Create pure selectors in `ui/src/lib/utils/boardWorkflows.ts` taking `(runs, sessionId, workspaceId)` and using `workflows/runTimeline.ts` helpers (do not couple the selector module to the `cockpit.getSessionBlockingWorkflowRun` singleton method, which lacks workspace filtering and excludes `'interrupted'`). Filter Board display by session and workspace while keeping session-level launch blocking authoritative if a session's workspace changed via `PATCH /api/sessions/{id}`. Prioritize active blocking runs (`running | awaiting_decision | unknown`), then the latest `interrupted` run for recovery, then none. Derive progress from the stored run definition, current attempt and actual steps. Surface extra runs (including additional `interrupted` runs) in Runs rather than silently replacing the current review.
- In `ui/src/lib/stores/cockpit.svelte.ts`, add a non-regression guard in `applyWorkflowEvent` so late non-terminal SSE events (fewer steps, older `gate_revision`, older `updated_at`) cannot roll back a newer live gate or attempt.
- Create `ui/tests/board-workflows.test.mjs` using `ui/tests/workflow-test-env.mjs`. Exercise empty state, two sessions in one workspace, changed session workspace, simultaneous blocking + `interrupted` runs, revision loops, early completion, unsupported step data, stale non-terminal SSE events, refresh after events and duplicate IDs. Keep Board cards and runs as separate sources.
- **Done when:** `node --test ui/tests/board-workflows.test.mjs` passes with no cross-session entries, no stale non-terminal rollback and no repeated run after an event followed by refresh.

### W2.2 — Keep one editable decision across chat, Board and Runs

- **Area:** Approval state · **Size:** M (60 min) · **Depends on:** W2.1
- Move editable plan text, revision note and revision-composer (`revising`) state from local component state in `ui/src/lib/components/DecisionGateCard.svelte` into a session-lifetime buffer in `ui/src/lib/stores/cockpit.svelte.ts`. Key by session, run ID, gate instance (`gate.id`) and `gate_revision`. Read buffered values via `$derived` (not `$effect`) so SSR `render()` tests observe them. Initialize once from the server payload. Preserve edits on remount, polling and transport errors. Because `decideWorkflowGate` catches errors internally, purge buffers inside `cockpit.svelte.ts` on resolved `decideGate` for the submitted key, on new revisions/terminal runs/session removal, and when the daemon connection identity (`${daemonMode}:${base_url}`) actually changes—never on transient disconnects (`daemonStatus === 'reconnecting'`). Never restore withdrawn text into a replacement gate.
- Keep `decideWorkflowGate`, `pendingRunActions` and the existing conflict refresh authoritative. Scope all form IDs and radio `name` attributes per mounted instance using Svelte 5's `$props.id()` (`gate-pick-*`, `gate-draft-*`, `gate-revise-note-*`) so labels and radios target the visible editor. Only the focused surface handles `Ctrl/Cmd+Enter`, and call `e.preventDefault()` alongside `e.stopPropagation()` on `Escape` while `revising` so exiting revise mode inside `Whiteboard`'s `<dialog>` never closes the Board. Keep unrelated forms unchanged.
- Add store/helper and SSR `render()` tests for buffer lifecycle, remount, simultaneous editors, rejected request, stale revision, transient disconnect vs daemon switch and double-submit in `ui/tests/board-workflows.test.mjs` and `ui/tests/workflow-runs.test.mjs` (resetting buffers in `beforeEach`).
- **Done when:** `node --test ui/tests/board-workflows.test.mjs ui/tests/workflow-runs.test.mjs` passes. One revision yields one request even with two mounted editors, and `Escape` in revise mode calls `preventDefault()`.

### W2.3 — Launch a plan from a task or saved note

- **Area:** Board entry · **Size:** M (45 min) · **Depends on:** W2.2
- Edit `ui/src/lib/components/Whiteboard.svelte`. Guard `panel.showModal()` with `if (!panel.open)` to avoid `InvalidStateError` when re-requested while open, and gate `PlanFirstPreview.svelte` (scoped to Board origin) with `{#if open}` so a closed `<dialog>` never keeps duplicate preview/gate UI mounted ahead of chat. Put **Plan first** in the task row and **Plan this** on notes using PR 1's three-way origin (`'board_task'` vs `'board_note'`, separate from `'composer'`). Keep the source goal snapshot separate from chat and role consultation. A note can start a workflow without selecting a role. Show provider, model and project before drafting.
- Keep Add note, Ask role, To wiki and Remove distinct. Look up session metadata by the `session` prop (not `cockpit.activeSession`) and check live `cockpit.daemonStatus !== 'connected'` alongside local `disconnected`, plus live `session.status === 'streaming'` alongside polled `board.status`. Explain unavailable actions for Chat, disconnected desktop, active turn or blocking workflow. Cancel preview without changing the note or text. On successful start clear only an unchanged `'board_task'` input. Never remove the source note or clear an identical chat draft. Switching sessions invalidates the old preview.
- Factor launch-guard and draft/note-clearing rules into pure testable helpers and exercise task, note, cancel, busy, edited input during launch, session switch and matching chat text with mocked transport and SSR checks in `ui/tests/board-workflows.test.mjs`.
- **Done when:** `node --test ui/tests/board-workflows.test.mjs` and `npm --prefix ui run check` pass. A Board plan sends one workflow start and zero adviser, note removal or chat calls.

### W2.4 — Show progress and edit the plan in place

- **Area:** Board review · **Size:** M (60 min) · **Depends on:** W2.3
- Create `ui/src/lib/components/workflows/BoardWorkflow.svelte` and mount it inside `Whiteboard.svelte` gated by `{#if open}` using the single conditional workflow slot (blocking run > inline preview > `interrupted` recovery notice; render no empty workflow section when idle). Use `timeline`, `activeGate` and `runLabels` from `runTimeline.ts` to show task, distinct step models from `run.definition_json` (handling Codex planner + different implementer cleanly), actual stage names and current state. Expand automatically when approval first arrives. Distinguish passed checks (`check_exit_code === 0`, none skipped/overridden/failed) from failed/overridden, skipped and review-only runs. Do not hard-code four stages for custom workflows. Reuse `app.css` tokens (paper primary, amber decision, green success, red failure/destructive) paired with labels/symbols and collapse to a vertical stage list at narrow widths.
- Render the shared `DecisionGateCard.svelte` only when PR 1's shared editable-plan predicate matches (so non-plan `edit_text` gates like `approve_replies` stay on **Open in Runs**). Offer **Open in Runs** for other gates, recovery or complex forms, calling `panel.close()` before `openWorkflowRuns(run.id)`. Refresh runs on Board open and when `cockpit.daemonStatus` transitions back to `'connected'` using the existing store and event stream. Never add workflow fetches to the two-second Board poll. Closing the dialog never aborts the run.
- Extend `ui/tests/board-workflows.test.mjs` with stage selection, multi-model display, multiple attempts, non-plan `edit_text` gates, errored fetch, reconnect and late event cases. Verify fallbacks when a definition cannot be parsed.
- **Done when:** `node --test ui/tests/board-workflows.test.mjs ui/tests/workflow-runs.test.mjs` and `npm --prefix ui run check` pass. The visible plan is the latest editable revision and a resumed run leaves review mode.

### W2.5 — Put finished runs in Results with reliable history links

- **Area:** Results and navigation · **Size:** M (45 min) · **Depends on:** W2.4
- Use `ui/src/lib/utils/boardWorkflows.ts` and `ui/src/lib/components/Whiteboard.svelte` to merge visible terminal run summaries with existing result cards, sorted by timestamp with a deterministic secondary tie-breaker (SQLite `now_iso()` has 1-second resolution) and keyed by `source:id` (`run:${id}` vs `card:${id}`). Bound the display and link to all Runs. Give each run its actual outcome, task, time and **View run**. Distinguish aborted, failed/overridden check, skipped check and successful review-only runs. Never advertise verification from completion alone.
- In `ui/src/lib/components/workflows/RunDetail.svelte` mirror `approval.rs::approved_decision`: inspect the **latest** `approve_plan` step (not `.findLast` of any earlier approved step) and require `!is_escalation && gate_form === 'edit_text' && status === 'completed' && decision === 'approved'` with a valid nonempty `plan` draft in `gate_answer_json`. Keep legacy `approved_plan_md` handling strictly for non-editable workflows—never fall back to `run.approved_plan_md` on an editable-plan run (even if aborted, unapproved or holding corrupt JSON). Handle invalid historical JSON safely.
- Add fixtures in `ui/tests/board-workflows.test.mjs` covering mixed results, same-second time ties, two revisions (latest revised/aborted vs approved), superseded `approved_plan_md` suppression, missing approval, cancelled runs and exact run selection.
- **Done when:** `node --test ui/tests/board-workflows.test.mjs ui/tests/workflow-runs.test.mjs` passes and reopening the Board yields one card per terminal run with the correct detail target.

### W2.6 — Tighten the Board layout and keyboard flow

- **Area:** Visual polish and access · **Size:** M (60 min) · **Depends on:** W2.5
- In `ui/src/lib/components/Whiteboard.svelte`, replace the overly broad scoped `dialog button, dialog input, ...` rules that override Tailwind/NASA token utilities (`--radius-ctrl`, `--btn-primary-bg`), and bound dialog scrolling cleanly using `open:flex` / `dialog[open]` (never unconditional `flex` on `<dialog>`) so the header stays visible and closing `<dialog>` hides it properly.
- Restructure `ui/src/lib/components/RunDesk.svelte` and `Whiteboard.svelte` / `workflows/BoardWorkflow.svelte` so the goal and pending decision stay prominent, moving infrequent session tools (`Branch conversation`, `Export Markdown`, `Run a background swarm`, `Team presets`, `Board timeline`) into a disclosure while keeping active `Assignments` (`Stop @name`), `Pending worktrees` (`Review`), role management and `SwarmStatus.svelte` discoverable without breaking `RunDesk`'s polling. Wrap long text, preserve native dialog focus return, and use brief status announcements for stage changes only.
- Test the presentation logic and SSR output for idle (no empty workflow section), active, waiting, blocked and completed states in `ui/tests/board-workflows.test.mjs`. Record Board entry points and the difference between Ask role and Plan in `README.md`. Check keyboard-only operation, high zoom, reduced motion and light/dark tokens manually with fixtures.
- **Done when:** `npm --prefix ui test`, `npm --prefix ui run check` and `npm --prefix ui run build` pass. At 1200 px and 640 px widths every decision is reachable without horizontal scrolling, duplicate prompts or a second modal.

## PR acceptance

Walk this scenario in a desktop fixture. Type a chat draft, open **Board**, select **Plan this** on a different note, inspect the project and draft the plan. Edit it, close the Board, continue the same edit in chat, reopen the Board, request a revision and approve the replacement. Check that the original note and chat draft remain, only one writer starts, and **View run** resolves to the approved text.

Repeat with a dropped connection, stale approval from a second client, cancellation, an interrupted run and a non-planning workflow. Confirm that neither polling nor keyboard shortcuts double-submit, and that `Escape` inside revise mode exits revise mode without closing the Board. Run the full UI test, check and build commands above before review. [PR 3](2026-12-14-pr3-swarm-review-plan.md) adds a separate assignment review to this layout.

## Implementation order

Each row is one commit inside this PR. Run from the repository root using Path 2 (`build-slice`, offline with cached dependencies). Use synthetic data and stub providers. Each test command must actually exercise the new cases.

| Slice | Title | Minutes | Depends on |
| --- | --- | ---: | --- |
| W2.1 | Project session runs into a single Board view | 45 | PR 1 |
| W2.2 | Keep one editable decision across chat, Board and Runs | 60 | W2.1 |
| W2.3 | Launch a plan from a task or saved note | 45 | W2.2 |
| W2.4 | Show progress and edit the plan in place | 60 | W2.3 |
| W2.5 | Put finished runs in Results with reliable history links | 45 | W2.4 |
| W2.6 | Tighten the Board layout and keyboard flow | 60 | W2.5 |
