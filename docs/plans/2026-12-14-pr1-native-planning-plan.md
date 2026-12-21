# PR 1 — Native planning from the composer

> **Repo:** `miranorthstar/cockpit` · [Planning roadmap](../ROADMAP.md) · **Prepared:** 2026-12-14 · **Baseline:** `main` at `3262e4d`
>
> **Status:** Ready for local review, first in sequence · **Estimate:** 6 h 5 min across 7 slices, excluding PR review.

## Objective and scope

Let someone type `/plan <goal>` or select **Plan** for one Work message, inspect the stages, then start a read-only draft. The selected implementer can change project files only after the user approves the edited text. Ordinary Send and existing workflow approvals keep their current behavior.

**Interaction:** Plan selected → preview goal, project, models and final check → **Draft plan** → edit in chat → **Request revision**, **Cancel run** or **Approve & implement** → show the actual check outcome. Preview is local to the session and makes no model call. Drafting can consume quota. Show that distinction before launch.

**Baseline:** The editor's Plan & Deliver template in `ui/src/lib/components/workflows/workflowTemplates.ts` uses `captures_plan` and an `approve` form. It fails the editable gate checks in `crates/cockpit-core/src/workflow/approval.rs`. The API fixture in `crates/cockpitd/tests/api/approval.rs` proves the required shape but expects trigger input. A typed goal needs no trigger payload.

**Design choice:** Offer a daemon-owned built-in with a reserved ID (`builtin:plan-first`, rejected by `validate_workflow_id` for catalog workflows) via a session-scoped preview/start pair. It feeds the existing pipeline and normal run events. This avoids creating files in the user's workflow catalog, colliding with project definitions or weakening `has_plan_gate`. Keep custom workflows intact. No Board UI, swarm dispatch, migrations, live model calls in tests or changes to provider defaults here.

## Ordered implementation slices

### P1.1 — Build a verified definition for a typed goal

- **Area:** Workflow core · **Size:** M (60 min) · **Depends on:** None
- Create `crates/cockpit-core/src/workflow/plan_first.rs`, register it in `workflow/mod.rs` and re-export the public builder/preview types through `crates/cockpit-core/src/lib.rs`. Build a validated `WorkflowDefinition` using reserved ID `builtin:plan-first` with `draft_plan` (Codex CLI, concrete configured model resolved from `codex.tiers.heavy` → `codex.tiers.medium` → first `codex.model_catalog` entry while rejecting empty or `"default"`, `fresh_context = true`, `read_only`, network off, no external skill, `run.json`, `edit_drafts` containing `plan`), `approve_plan` (`edit_text` from that file, unconditional, revise to `draft_plan`), then `implement` (`workspace_write`, `fresh_context = true` so non-Codex implementers pass provider-switch validation and driver bindings stay clean, `approve_plan/decision.json` and `run.json`). Never include the raw planner output in the writer prompt.
- In `crates/cockpit-core/src/turn.rs`, gate stateless `openai_compat` / `chatgpt_plan` `driver_history` replay on `input.resume_binding` (so `fresh_context = true` steps never replay `draft_plan`'s raw assistant message from `messages` into a stateless implementer), and skip `update_session_model` when `!input.resume_binding` so `draft_plan` or `review` cannot overwrite the user's selected session model.
- Use `workflow/checks.rs` detection on the effective checkout. Pin the concrete check command as a final `Check` with `max_auto_fix_attempts = 0` and empty `fix_step` (no automatic fixes). If there is no detected command, use a fresh read-only Codex `review` pinned to that same concrete Codex model consuming `approve_plan/decision.json` and label it “Review only · no automated checks”. Expose the distinction in the preview. Keep inputs and output paths compatible with `approval.rs`.
- Add `plan_first_` cases in `crates/cockpit-core/src/workflow/tests.rs` for both definition variants, missing concrete planner model (clearing default tiers), non-Codex implementer validation, edited input wiring, mandatory gate proof and pin changes when model or check changes, plus `turn.rs` tests proving `resume_binding = false` suppresses stateless history replay and preserves `sessions.active_provider`/`active_model`.
- **Done when:** `cargo test --locked --offline -p cockpit-core plan_first_` and `cargo test --locked --offline -p cockpit-core turn::` pass, and both supported variants produce a nonempty approval pin with no trigger input.

### P1.2 — Preview the exact plan for a Work session

- **Area:** Daemon and runner · **Size:** M (50 min) · **Depends on:** P1.1
- In `crates/cockpit-core/src/workflow/runner.rs` expose a narrow preview helper using the new builder, existing session/workspace checks, effective session worktree (`is_dir()` verified), implementer provider/model validation and `PipelineRunner::plan_approval`. Return a preview with `available` flag/reason, project, effective target identity (workspace + active session worktree path), resolved planner and implementer, steps, check kind (`command` vs `review_only`) and definition hash. Use the resolved concrete Codex model for planning (and fallback review) and the explicitly selected provider/model for implementation. Bind the implementation choice into the definition.
- Add authenticated `GET /api/sessions/{id}/plan-first` in `crates/cockpitd/src/routes.rs` accepting URL-encoded `workspace_id`, `provider_id` and `model_id` query parameters. Require an eligible Work session (`400` for Chat/missing workspace, `409` for workspace mismatch). Return `200 OK` with an actionable `{ available: false, reason, ... }` payload if no read-only Codex CLI backend, concrete Codex model, available implementer or valid checkout directory exists (distinct from `404` on older daemons). Avoid model calls, file creation and session updates on preview.
- Extend `crates/cockpitd/tests/api/approval.rs` using its recording backend. Exercise Work, Chat, wrong workspace, disabled planner, disabled implementer, missing target directory, session worktree and a user catalog workflow named `plan-first.toml`.
- **Done when:** `cargo test --locked --offline -p cockpitd --test api approval` passes and preview creates zero runs, model turns or catalog files.

### P1.3 — Start the pinned built-in once and enforce the edited decision

- **Area:** Daemon and runner · **Size:** M (60 min) · **Depends on:** P1.2
- Add authenticated `POST /api/sessions/{id}/plan-first` beside preview in `crates/cockpitd/src/routes.rs`. Parse the request body from `Bytes` with `#[serde(deny_unknown_fields)]` and return structured JSON `error_response(422, ...)` (not Axum's `text/plain` `JsonRejection`). Accept a nonempty goal, workspace, displayed target identity, selected provider/model, reasoning effort, required preview pin and idempotency key. Reject extra overrides, stale targets, missing pins and competing active work. Rebuild from trusted session state and compare before creating resources.
- In `crates/cockpit-core/src/workflow/runner.rs`, tighten session-scoped idempotency matching in `start_with_definition` (and `approval::matches_pin`) to also check `existing.session_id == session_id` and effective target identity so two sessions in the same workspace or a changed worktree cannot cross-replay under the same key. Let `start_custom_definition_idempotent` (`expected_definition_sha256`, `lock_provider = false`) run idempotency lookup **before** checking `SessionBusy` (do not pre-reject busy sessions in the route handler), and map concurrent unique-index races cleanly to replay/conflict instead of `500`. Reuse the normal run-detail response, gate endpoints, event stream and conflict mapping. A repeated key for the identical intent returns the same run, including while busy. Reject a changed intent under the same key.
- Extend `crates/cockpitd/tests/api/approval.rs` with a typed goal, non-Codex/stateless implementer, changed model/check, cross-session key collision, identical busy retry, revision, abort (asserting unchanged session model), edited approval and final review. Assert zero writer invocations before approval and inspect both `context_delta` and `req.history` on the recorded writer call for the replacement text only.
- **Done when:** `cargo test --locked --offline -p cockpitd --test api approval` passes including one start for a busy retry, `409` for cross-session/changed-intent keys, and zero starts for stale previews.

### P1.4 — Share preview and launch state without consuming other drafts

- **Area:** UI store · **Size:** M (55 min) · **Depends on:** P1.3
- In `ui/src/lib/transport/client.ts` and `ui/src/lib/types/cockpit.ts` add typed `HttpError` (carrying HTTP `status` and server error `code`, preserving `GateConflictError`) in `requestJson` plus typed preview/start calls (`URLSearchParams` for `workspace_id`/`provider_id`/`model_id`). In `ui/src/lib/stores/cockpit.svelte.ts` factor a run-merge helper out of `startWorkflow` that handles both early SSE events and fresher idempotent replays without reopening terminal runs, and add a Plan intent with `origin` (`'composer' | 'board_task' | 'board_note'`), `originDraftText` (raw draft text before `/plan` stripping), session, workspace, model, goal snapshot, preview pin and retry key. Keep composer, Board task and Board note ownership separate even if their text matches.
- Guard preview and launch when `!cockpit.isDesktop` or `daemonStatus !== 'connected'`. Ignore late previews after session, model, goal or project changes, and invalidate `planIntent` on `selectSession`, `createSession`, `deleteSession` and `switchMode`. Guard double clicks, preserve the retry key only on ambiguous network/5xx errors (resetting/refreshing on definitive `404`/`409`/`422`) and reconcile early run events. Clear `composerDrafts` only when `origin === 'composer'` and `composerDrafts.get(sessionId)?.text === originDraftText`. Keep input on error, conflict or unsupported daemon. Never fall back to a normal turn.
- Create `ui/tests/plan-first.test.mjs` using `ui/tests/workflow-test-env.mjs` with mocked responses for the above races, `/plan <goal>` clearing, `404` unsupported daemon, `200` unavailable preview, busy runs and delayed acknowledgements.
- **Done when:** `node --test ui/tests/plan-first.test.mjs ui/tests/workflow-runs.test.mjs` passes including a run event arriving before the start response and a fresher idempotent replay.

### P1.5 — Route the one-shot Plan toggle and slash command through one parser

- **Area:** Composer · **Size:** M (40 min) · **Depends on:** P1.4
- Create `ui/src/lib/utils/planIntent.ts` for exact leading `/plan` token parsing. Wire `ui/src/lib/components/Composer.svelte`, `+page.svelte` (Escape closes an open preview and returns focus to the composer) and per-session Plan toggle state in `ui/src/lib/stores/cockpit.svelte.ts`. Keep Plan toggle state in a separate `SvelteSet<string>` (pruned on `deleteSession`/`hydrateFromBootstrap`) rather than mutating `ComposerDraft`'s `{ text, attachments }` shape so existing draft equality assertions stay intact. Bare `/plan` selects Plan and requests a goal. `/planet` and embedded text remain ordinary messages.
- Intercept Plan submissions in `Composer.svelte` **before** eager draft clearing, `/swarm board` handling or ordinary Chat sends. Keep `/swarm board`, existing swarm commands and workflow selection unambiguous. Explain incompatible combinations (attachments, `/swarm`, or Chat mode / missing Work project) instead of dispatching them. Use the existing control style, a visible pressed state, `aria-pressed` and a keyboard-accessible exit. Reset after accepted submission or explicit deselection. Preserve unsent text and attachments on unsupported input and never silently drop files or submit them to chat.
- Extend `ui/tests/plan-first.test.mjs` with parser, per-session toggle, Chat-mode rejection, attachment rejection, `/swarm` conflict and ordinary-send regression cases.
- **Done when:** `node --test ui/tests/plan-first.test.mjs ui/tests/workflow-editor.test.mjs` and `npm --prefix ui run check` pass. Toggle and slash routes produce the same intent without sending a chat turn.

### P1.6 — Render a reusable preview and a clear approval boundary

- **Area:** Svelte UI · **Size:** M (60 min) · **Depends on:** P1.5
- Create `ui/src/lib/components/workflows/PlanFirstPreview.svelte` around the existing `WorkflowPreview.svelte`, scoped to its owning `origin` (`'composer'` vs Board) so mounting in Composer and (in PR 2) Whiteboard never shows duplicate previews simultaneously. Mount it in `ui/src/lib/components/Composer.svelte`. Show the task, project, planner, writer, detected check or review-only fallback, and the pre-launch quota notice (preview makes no model call; **Draft plan** starts a model call that can consume quota). Use **Draft plan** for the first model call and **Cancel** to return focus to the untouched draft. Keep launch pending and failure/unavailable states inline.
- Export one shared editable-plan predicate (checking `builtin:plan-first`, `!gate.is_escalation`, `gate.step_id === 'approve_plan'`, `gate.gate_form === 'edit_text'` and a `plan` draft) and wire `MessageStream.svelte` and `DecisionGateCard.svelte` in `ui/src/lib/components/`. Specialize copy only for the built-in editable plan; keep ordinary `edit_text` gates (such as `approve_replies`) unchanged. Require nonblank edits (`.trim().length > 0`) on both click and `Ctrl/Cmd+Enter`, clear or omit abandoned revision notes when leaving revise mode so they never leak into an `approve` payload, surface prior revision feedback from `run.steps`, and make **Approve & implement** the sole approval action. In `MessageStream.svelte`, render the actual check/review outcome on completion (passed check command vs failed/overridden check vs “Review only · no automated checks”). Respect server validation and refresh stale decisions.
- Extend `ui/tests/plan-first.test.mjs` with deterministic preview, quota-notice, outcome-banner and action-state tests, including no detected check, failed preview, whitespace drafts, abandoned revision note and double clicks. Use the existing Vite SSR test loader and pure view helpers where useful.
- **Done when:** `node --test ui/tests/plan-first.test.mjs ui/tests/workflow-editor.test.mjs` and `npm --prefix ui run check` pass. Preview and editing alone never start implementation.

### P1.7 — Prove the end-to-end contract and document the two planning choices

- **Area:** Regression and guidance · **Size:** M (40 min) · **Depends on:** P1.6
- In `crates/cockpitd/tests/api/approval.rs` exercise preview → launch → revise → reject stale decision → approve updated text → review using a temporary project and the recording stub. Cover a failed check offline (e.g., a minimal malformed `Cargo.toml` so `checks.rs` deterministically runs `cargo test` without external tools or network) and a missing check without reporting verification success. In `ui/tests/plan-first.test.mjs` cover cancelling and retrying without draft loss.
- Update `README.md` with `/plan`, the per-message toggle, Work-only scope, provider requirements and the difference between preview, paid drafting and approval. In `ui/src/lib/components/workflows/workflowTemplates.ts` clarify the existing template’s simple approval behavior without rewriting saved workflows. Cover the template distinction in `ui/tests/workflow-editor.test.mjs`.
- **Done when:** `cargo test --locked --offline -p cockpitd --test api approval`, `npm --prefix ui test` and `npm --prefix ui run build` pass. A clean project can use Plan without saving a workflow.

## PR acceptance

Run `cargo test --locked --offline -p cockpit-core -p cockpitd`, `npm --prefix ui run check`, `npm --prefix ui test` and `npm --prefix ui run build` with dependencies installed. Verify that tests exercise real assertions, including the mock writer payload (`context_delta` and `history`). Keep live provider tests disabled.

With a stub session in both themes, try a bare command, a typed goal, cancellation, a revised plan, a stale approval and a normal chat message. Verify focus returns to the composer, the toggle resets only on success or deselection, and only the correct session shows the run. Hand off the origin-scoped preview component, editable-plan predicate, `HttpError` and shared launch action to [PR 2](2026-12-14-pr2-whiteboard-workflows-plan.md).

## Implementation order

Each row is one commit inside this PR. Run from the repository root using Path 2 (`build-slice`, offline with cached dependencies). Use synthetic data and stub providers. Each test command must actually exercise the new cases.

| Slice | Title | Minutes | Depends on |
| --- | --- | ---: | --- |
| P1.1 | Build a verified definition for a typed goal | 60 | — |
| P1.2 | Preview the exact plan for a Work session | 50 | P1.1 |
| P1.3 | Start the pinned built-in once and enforce the edited decision | 60 | P1.2 |
| P1.4 | Share preview and launch state without consuming other drafts | 55 | P1.3 |
| P1.5 | Route the one-shot Plan toggle and slash command through one parser | 40 | P1.4 |
| P1.6 | Render a reusable preview and a clear approval boundary | 60 | P1.5 |
| P1.7 | Prove the end-to-end contract and document the two planning choices | 40 | P1.6 |
