# PR 3 — Review swarm assignments before dispatch

> **Repo:** `miranorthstar/cockpit` · [Planning roadmap](../ROADMAP.md) · **Prepared:** 2026-12-14 · **Baseline:** `main` at `3262e4d`
>
> **Status:** Depends on PR 2, opt-in follow-up · **Estimate:** 8 h 5 min across 9 slices, excluding PR review.

## Objective and scope

Give the user a chance to edit the team before any worker runs. With a foreground `/swarm` task selected, offer **Review assignments** in the composer. One planner call produces a proposal. The Board then shows each worker, assigned role and model, brief and verifier coverage. Only **Approve & dispatch** permits provisioning and fan-out. Keep ordinary `/swarm`, `/swarm --read-only`, `/swarm board` and existing background launches compatible.

**Baseline:** `crates/cockpit-core/src/team.rs` currently chains `plan`, budget validation, `Team::isolate` and `dispatch` inside one live turn. `SwarmStatus.svelte` reads `swarm_plan` from recorded tool results. The workflow approval gate in [PR 1](2026-12-14-pr1-native-planning-plan.md) belongs to a different runner. Reuse [PR 2's Board layout](2026-12-14-pr2-whiteboard-workflows-plan.md), with a separate assignment decision bound to the live swarm.

**Proposed limits:** Review applies to foreground swarms (both Chat and Work). A model change selects another assigned Board role or the driver, with the resolved provider/model shown. No arbitrary model strings, role creation inside approval, background approval queue, database migration, automatic integration, durable restart or new worktree cleanup policy. Keep unsent edits in memory. If the daemon exits, a new proposal is required. A planner call may consume quota. Waiting for approval must never trigger further inference.

**Protocol choice:** Use an explicit reviewed-start route so a daemon that ignores unknown fields cannot accidentally dispatch an ordinary swarm. Use an authenticated session read and a conditional decision tied to an opaque proposal ID and revision. End waiting on cancellation, turn termination or a bounded deadline. Default initial deadline is 15 minutes (`remaining_ms` returned alongside `expires_at` for remote clock skew, and injected in tests).

## Ordered implementation slices

### S3.1 — Validate generated and edited assignments with the same rules

- **Area:** Swarm core · **Size:** M (45 min) · **Depends on:** PR 2 merged
- Refactor `Team::parse` in `crates/cockpit-core/src/team.rs` into output decoding and a reusable validator for typed `Job` data. Keep the existing planner envelope and limits. Accept only `name`, `role`, `task` and `checks` from reviewers. Never accept a `Worker`, path, sandbox or provider override. Preserve `@driver` and exact assigned roles. Derive `Clone, PartialEq, Eq` on `Role` (`crates/cockpit-core/src/store/knowledge.rs`) so later slices can snapshot and compare full rosters including instructions.
- Check duplicate names **before** computing worker/verifier counts so per-rule errors stay accurate, and move `<= self.worker_limit` enforcement into the shared validator (currently checked only after emitting `swarm_plan`). Enforce 2–16 workers within the session limit, 1–8 verifiers, unique valid names, nonempty bounded briefs (`chars().count() <= 8000`) and 1–4 distinct worker references per verifier. Every worker must be checked exactly once. Reject unknown roles, verifier references, oversized bodies, duplicate names and orphan checks. Add table-driven unit tests in the same module for valid edits and each boundary.
- **Done when:** `cargo test --locked --offline -p cockpit-core team::` passes and an invalid payload cannot reach isolation or dispatch.

### S3.2 — Pause reviewed turns before the first worktree or worker

- **Area:** Swarm coordination · **Size:** M (60 min) · **Depends on:** S3.1
- Add an optional review callback to `Team` in `crates/cockpit-core/src/team.rs`, absent for regular turns. Invoke it after read-only planning and budget checks, before building `Worker.board`, partitioning, `Team::isolate` or `dispatch`. Revalidate returned jobs. A declined, unavailable or dropped review fails closed. Keep the planner’s existing 90-second timeout separate from human review.
- Thread cancellation into `swarm()` / the review wait rather than letting `team::start`'s outer `tokio::select!` drop `swarm()` mid-review, so cancellation emits a paired closing `ToolCallResult` and settles as `TurnComplete { stop_reason: Some("cancelled") }` (leaving the session `idle`, not `error`). Use **distinct `call_id`s** for the proposal/review tool invocation vs the accepted `swarm_plan` tool invocation (since `record_tool_result` and the UI match on `call_id`), carrying a separate stable `run` ID in metadata and `Worker.run`. Persist structured settlement status (`approved`, `cancelled`, `expired`, `failed`) inside the paired review `ToolCallResult` (since SQLite does not persist `TurnError`/`Warning` payloads), and build the shared board, verification, corrections and synthesis from accepted assignments only. Keep the normal event contract for direct swarms.
- Also close unfinished `tool_invocations` inside `CockpitDb::recover_interrupted_sessions()` (`crates/cockpit-core/src/store.rs`) so a hard daemon exit (such as Windows desktop close) never leaves an open review tool call hydrated as `RUNNING` forever.
- Use fake reviewer and adviser implementations in `team.rs` tests to hold the callback, replace a brief, remove a worker, cancel while paused (asserting paired tool events and `stop_reason = "cancelled"`), expire and approve exactly once, plus a `store.rs` recovery test and a disposable Git fixture to inspect checkout creation.
- **Done when:** `cargo test --locked --offline -p cockpit-core team::` and `cargo test --locked --offline -p cockpit-core recover_interrupted_sessions` pass. Before approval there are zero worker calls and zero new checkouts. Only the accepted assignments appear in dispatch metadata.

### S3.3 — Own pending decisions for the lifetime of a turn

- **Area:** Daemon state · **Size:** M (60 min) · **Depends on:** S3.2
- Create `crates/cockpitd/src/swarm_review.rs` and register it in `crates/cockpitd/src/lib.rs` on `DaemonState`. Bridge the core callback to a bounded in-memory pending decision per driver session with a default **15-minute** deadline (injected in tests). Store the session, `turn_id` handoff slot (coordinating via `OnceLock`/watch before exposing the pending review so a fast planner cannot race ahead of `TurnExecutor::start_turn` returning `assistant_message.id`), proposal/run identity, revision, original worker/verifier partition, sanitized assignments, resolved roles, mode, project/worktree target, budget snapshot and deadline (`expires_at` + computed `remaining_ms` to avoid remote clock skew). Never expose raw credentials, session handles or the internal worker context.
- Use a single-use response channel and cleanup on future drop, cancellation, timeout and shutdown—subscribing to `state.shutdown_tx` (and/or closing active waiters in `RunningDaemon::shutdown()`, which does not drain active turns today). Avoid awaiting under a registry lock. Compare identity and revision when claiming or removing an entry so an old cleanup cannot erase a new turn. Invalid edits leave the live proposal open. Test time with an injected deadline or clock.
- Add `swarm_review` unit tests for simultaneous decisions, wrong session, expiry, dropped waiter, `shutdown_tx` cleanup, `turn_id` handoff, replacement, disconnect and empty state after a simulated restart.
- **Done when:** `cargo test --locked --offline -p cockpitd --lib swarm_review` passes with exactly one winner in a decision race and no remaining entry after cancellation, shutdown or expiry.

### S3.4 — Expose reviewed start and pending state without legacy fallback

- **Area:** Daemon API · **Size:** M (50 min) · **Depends on:** S3.3
- In `crates/cockpitd/src/routes.rs` factor the common `send_turn` path and add authenticated `POST /api/sessions/{id}/reviewed-swarm` for an explicit foreground swarm only (both Chat and Work). Reject missing tasks (including bare `/swarm --read-only`), Board navigation (`/swarm board`, `/swarm --read-only board`) and mismatched `body.mode != session.mode` against SQLite. Snapshot `mode`, `workspace_id`, `worktree_path`, `worktree_status`, `workspace.root_path`, driver, roster and limits. Preserve `--read-only`, configured limits, driver history, isolated checkouts, active-turn checks and cancellation. Install the callback before starting the turn and publish `turn_id` cleanly. Leave ordinary turns and `routes/collaboration.rs` background starts unchanged.
- Expose `GET /api/sessions/{id}/swarm-review` for current state and reconnect. Return the proposal, role labels, resolved models, limits, `expires_at`, `remaining_ms` (default 15 minutes) and revision, or an explicit empty state. Keep pending state readable while the session is streaming. Never infer pending approval from historical tool text.
- Create `crates/cockpitd/tests/api/swarm_review.rs` (with its own recording swarm stub backend, since `RecordingStubBackend` in `tests/api.rs` is workflow-specific) and register it in `crates/cockpitd/tests/api.rs`. Exercise route authentication, wrong sessions, mode mismatch, invalid starts, pending retrieval, cancellation and unchanged ordinary turns.
- **Done when:** `cargo test --locked --offline -p cockpitd --test api swarm_review` passes. Re-reading pending state does not call the planner again, and a normal turn creates no review record.

### S3.5 — Accept only the currently reviewed roster and budget

- **Area:** Decision API · **Size:** M (60 min) · **Depends on:** S3.4
- Add authenticated `POST /api/sessions/{id}/swarm-review` in `crates/cockpitd/src/routes.rs` with proposal ID, revision, action and edited jobs for approval. Route cancellation through both the live review waiter and `TurnExecutor::cancel_turn` scoped to this proposal's `turn_id`. Use `crates/cockpitd/src/swarm_review.rs` to serialize decisions and reject stale or conflicting submissions before release.
- Compare the current session, mode, workspace/worktree target, driver, roster including role instructions, provider availability (provider enabled in config, registered in `BackendRegistry` and unchanged config—**never** calling live `backend.list_models()`) and limits to the reviewed snapshot. Revalidate job coverage, worker budget, role resolution and **worker/verifier partition** server-side (preventing a direct API call from promoting a proposed read-only verifier into a writable worker by clearing `checks`). On unrecoverable context drift (`409`), settle/close the stale proposal so the turn does not stay stranded and require a fresh review; keep actionable edit validation errors (`422`) open for correction. Never promote read-only swarms, substitute roles or let an old request cancel a newer turn.
- Expose a narrow session-limits test/update helper in `cockpit-core` (since `branches` is insert-only and `cockpitd` does not depend on `rusqlite`), and extend `crates/cockpitd/tests/api/swarm_review.rs` with two clients, stale IDs, verifier-to-worker promotion rejection, roster mutation, reduced limits, invalid edits then correction, approving while cancelling and a read-only dispatch.
- **Done when:** `cargo test --locked --offline -p cockpitd --test api swarm_review` passes. The winning decision releases one fan-out and rejected decisions release none.

### S3.6 — Offer assignment review and reconnect to the pending turn

- **Area:** Composer and transport · **Size:** M (50 min) · **Depends on:** S3.5
- Extend `ui/src/lib/transport/client.ts`, `ui/src/lib/types/cockpit.ts` and `ui/src/lib/stores/cockpit.svelte.ts` with typed reviewed start, pending read and decision calls, reusing PR 1's `HttpError` (`status` + `code`) instead of `sendUserMessage`'s generic `error`/resync catch path so `404`/`405` (unsupported daemon) and `422` (validation) never flag the session as `FAULT`. Keep pending state and unsent review draft edits in `cockpit.svelte.ts` per connection/session/proposal/revision so view switches or Board close/reopen keep edits. Reconcile via `GET /api/sessions/{id}/swarm-review` on pending tool activity, active-session reconnect (even when optimistic `cancelTurn` left local status `idle`), Board reopen and turn completion. Bound any retries to a live reviewed turn.
- In `ui/src/lib/components/Composer.svelte`, show **Review assignments** for any foreground swarm with a task (both Chat and Work—do not gate behind `mode === 'work'`), checking task presence after stripping `--read-only` only for parsing (never from the outgoing prompt) so bare `/swarm`, `/swarm --read-only`, `/swarm board` and `/swarm --read-only board` stay excluded. Name the initial action **Draft assignments**. Keep one-shot selection explicit. Do not combine a single-agent `/plan` with a swarm, strip `--read-only` or use ordinary Send if the new endpoint fails. Keep the goal on unsupported servers and ambiguous responses. Offer **Open Board** when ready.
- Create `ui/tests/swarm-review.test.mjs` using mocked transport for `404` unsupported daemon, pending state, failed start, reconnect after optimistic cancel, cancellation, session switch, stale response and old action acknowledgements.
- **Done when:** `node --test ui/tests/swarm-review.test.mjs` and `npm --prefix ui run check` pass. A missing reviewed route produces zero ordinary turn requests and does not mark the session `error`.

### S3.7 — Edit worker briefs, role choices and verifier coverage

- **Area:** Assignment editor · **Size:** M (55 min) · **Depends on:** S3.6
- Create `ui/src/lib/components/SwarmReview.svelte` and `ui/src/lib/utils/swarmReview.ts`. Group workers and verifiers in compact rows with name, assigned role, visible model and brief, tracking explicit `kind: 'worker' | 'verifier'` in editor state so removing a worker cannot turn a verifier with emptied `checks` into a worker. Allow editing briefs, changing role/model through the roster and removing unnecessary members. Support verifier reassignment. Display coverage counts, unresolved checks, worker limit, read-only status and remaining review time computed from server `remaining_ms` against local monotonic receipt time (immune to remote daemon clock skew). Count brief length using `Array.from(task).length` (Unicode scalar values) to match Rust's `chars().count() <= 8000`.
- Keep edits scoped to the proposal and revision in `cockpit.svelte.ts`. Warn on uncovered workers or empty verifier lists. Provide **Reset edits**, **Cancel swarm** and **Approve & dispatch** with the reviewed worker count. Never send partial edits on input. Disable approval for invalid, expired or pending submissions. Use keyboard-accessible controls and explicit labels.
- Extend `ui/tests/swarm-review.test.mjs` with removal, reassignments, uncovered and duplicate checks, changed model, invalid role, Unicode length boundary, clock-skewed `remaining_ms` deadline and reset. Match server limits without treating the client validator as authoritative.
- **Done when:** `node --test ui/tests/swarm-review.test.mjs` and `npm --prefix ui run check` pass. Removing a worker cannot silently convert a verifier into a worker or weaken coverage.

### S3.8 — Show pending review and accepted assignments on the Whiteboard

- **Area:** Board integration · **Size:** M (50 min) · **Depends on:** S3.7
- Mount `<SwarmReview />` inside `ui/src/lib/components/Whiteboard.svelte` (gated by `{#if open}`) using PR 2's conditional workflow slot (precedence: active blocking workflow or live swarm review > inline preview > `interrupted` recovery notice). Update `SwarmStatus.svelte` to project both the proposal/review tool invocation (plus live store pending state) and `swarm_plan`—distinguishing planning, awaiting approval, dispatching, verification, reporting, cancellation and expiry without hiding pending/cancelled/expired runs or duplicating rows alongside `<SwarmReview />`. Show resolved provider/model from call metadata and show a compact chat link to the Board during review even before `swarm_plan` exists. Preserve existing role consultation, `RunDesk.svelte` worktree review and direct-swarm history.
- Keep edits in `cockpit.svelte.ts` across close/reopen and view switches for the same live revision. On a `409` stale/drift response reload current state, explain what changed (including when unrecoverable drift closed the proposal and requires a fresh draft) and never auto-resubmit. Surface errors after disconnect or timeout. On approval replace proposal rows with accepted jobs and actual call metadata. No proposed member may appear as working or verified before dispatch.
- Add status projection and history fixtures in `ui/tests/swarm-review.test.mjs`, including removed members, pending with no workers, cancelled vs expired settlement, an older direct swarm, restored connection and a second client winning.
- **Done when:** `npm --prefix ui test` and `npm --prefix ui run check` pass. Both chat and Board reflect the same review and eventually show only the accepted roster.

### S3.9 — Exercise the full reviewed fan-out against a local provider fixture

- **Area:** Integration and docs · **Size:** M (55 min) · **Depends on:** S3.8
- Extend `scripts/swarm.test.mjs` using its loopback HTTP provider, temporary data directory and real daemon. Add a status-returning fetch helper alongside `api()` (since `api()` asserts `res.ok`) to exercise `422` broken edits and `409` duplicate-decision races. Pause after planning, assert zero worker traffic, reject a broken edit, approve a corrected smaller roster, race a duplicate, verify actual prompts and exact coverage, then exercise cancellation. Preserve the original direct-swarm test (without breaking its `review-model` role against the mock `/v1/models` endpoint). Keep 15-minute expiry coverage in the Rust `swarm_review` and `api/swarm_review.rs` suites with injected deadlines so the 30s Node test never sleeps or needs a production deadline flag. Use deterministic state signals and bounded waits.
- Document foreground opt-in, role-based model selection, read-only behavior, quota boundary, 15-minute review deadline, cancellation and the restart limitation in `README.md`. Keep integration of reviewed diffs an explicit separate decision. Use a freshly built test daemon separate from any running desktop release. In PowerShell run `cargo build --locked --offline -p cockpitd`, then set `$env:COCKPIT_TEST_DAEMON = (Resolve-Path ./target/debug/cockpitd.exe).Path` for the test process. On Unix use the corresponding debug executable.
- **Done when:** `node --test scripts/swarm.test.mjs` passes against that build with both direct and reviewed scenarios and no external provider calls. `npm --prefix ui run build` passes.

## PR acceptance

Run `cargo test --locked --offline -p cockpit-core -p cockpitd`, the loopback test with the newly built daemon, `npm --prefix ui test`, `npm --prefix ui run check` and `npm --prefix ui run build`. Confirm review cancellation, a stale client and a daemon restart cannot launch workers (and restart does not leave an open review tool call stuck running). Confirm writable workers still get separate worktrees, verifiers remain read-only and integration still requires explicit review.

Manually exercise a compact and a wide Board with a stub roster in light and dark themes. Change one assigned model via a role, remove a worker, repair coverage and approve. Compare the displayed accepted tasks with actual recorded calls. Open an ordinary historical swarm and check that it still renders without a pending prompt.

## Implementation order

Each row is one commit inside this PR. Run from the repository root using Path 2 (`build-slice`, offline with cached dependencies). Use synthetic data and stub providers. Each test command must actually exercise the new cases.

| Slice | Title | Minutes | Depends on |
| --- | --- | ---: | --- |
| S3.1 | Validate generated and edited assignments with the same rules | 45 | PR 2 |
| S3.2 | Pause reviewed turns before the first worktree or worker | 60 | S3.1 |
| S3.3 | Own pending decisions for the lifetime of a turn | 60 | S3.2 |
| S3.4 | Expose reviewed start and pending state without legacy fallback | 50 | S3.3 |
| S3.5 | Accept only the currently reviewed roster and budget | 60 | S3.4 |
| S3.6 | Offer assignment review and reconnect to the pending turn | 50 | S3.5 |
| S3.7 | Edit worker briefs, role choices and verifier coverage | 55 | S3.6 |
| S3.8 | Show pending review and accepted assignments on the Whiteboard | 50 | S3.7 |
| S3.9 | Exercise the full reviewed fan-out against a local provider fixture | 55 | S3.8 |
