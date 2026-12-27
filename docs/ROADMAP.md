# Cockpit roadmap

**December 27, 2026** · P0 · Shared recovery test with Luopan

## Current priority — Recover a workflow without launching it twice

After a lost start response or a daemon restart, I can find the original attempt, see whether it needs a decision or inspection, and continue safely. A second launch must never be the way to find out what happened.

**Week 1 · December 28, 2026–January 3, 2027.** On day one, launch a test workflow from the [desktop](../ui/src/lib/transport/client.ts#L1307) in a disposable workspace. The launcher omits the request key that the [daemon accepts](../crates/cockpitd/src/routes.rs#L1375). Drop the start reply, restart the daemon at an open decision and deliver an older event after reconnect. Check whether the desktop can find the original run and latest decision without launching again. In parallel, Luopan will test how clearly it explains a changed destination.

If the desktop loses the run, save one request key for that launch before sending it. Offer **Find my run** after an uncertain start. Look up the key and fetch the matching run before acting. An ambiguous match must stop recovery. Never retry a start to discover its outcome.

**Week 2 · January 4–10, 2027.** Run the shared drill after both week-one checks. Luopan owns the signed selection and queue order. Cockpit owns the attempt and its open decision.

1. In a disposable project, approve two builds and skip a third suggestion. Verify that the skipped suggestion creates no task and the second build waits.
2. Lose the first build’s start reply. Restart the daemon at the decision and deliver a stale event after reconnect. Recover the same run ID and latest decision. Approve the edited instruction and count exactly one test write.
3. Change the destination before the second build can start. Expect no second launch. Check that Luopan names the changed destination on iPad and web. Record the run ID, decision revision, write count and reason for the pause. Stop on any ambiguous match.
4. Repeat in a fresh fixture using the trigger key and attempt ID for a leased run. Apply the same pass criteria.

**Next, after recovery.** Compare the one-click confirmation in [Chat](../ui/src/lib/components/MessageStream.svelte#L173) with the warning in [Runs](../ui/src/lib/components/workflows/RunDetail.svelte#L267) on the same uncertain step. Give both paths one inspection panel showing the workspace, last confirmed step and any evidence of a write. Cancelling must leave the step untouched. Require explicit confirmation before repeating a step with an unknown outcome. Do this before expanding Board or roster controls.

**What already works.** The [run lookup API](reference/daemon-api.md#finding-one-workflow-run) supports both kinds of lookup. The [API tests](../crates/cockpitd/tests/api/run_summaries.rs) cover exact matches and conflicts. [Trigger recovery tests](../crates/cockpit-core/src/workflow/trigger_recovery_tests.rs) cover a late claim and the exact receipt needed to return it. [Stack recovery](local-runs.md#git-and-recovery) already preserves uncertain work for inspection.

Reproduce a gap in the full sequence before proposing a change. Keep existing approvals, retry limits and workspace permissions intact.

## What the worker includes

| Area | Available behavior |
| --- | --- |
| Planning and execution | Workflow preview, [approval tied to the reviewed definition](../crates/cockpit-core/src/workflow/approval.rs), [editable Board plans](../ui/src/lib/components/BoardPlan.svelte), ordered local branches, concurrent worktrees, shared repair limits and run lookup. |
| Providers and workflow controls | Background provider checks, [model tier editing](../crates/cockpitd/src/routes/model_tiers.rs), [provider roles, Codex speed and repair context](guide/workflows.md), and opt-in [restricted CLI file tools on macOS](guarded-cli.md). |

A caller can request Standard or set a Fast deadline. The next Codex call after expiry uses Standard. Omitting both controls preserves host preferences. External schedulers own their queue policy, working hours and provider choices.

## Planning and runner proposals

The four design files contain 29 proposed changes. Their original baselines predate the current [schema version 20](../crates/cockpit-core/src/migrations.rs). Check each proposal against the current implementation and its prerequisites before scheduling it. The roadmap is an index. Import selected work from the individual files only.

| Proposal | Dependency and evidence needed |
| --- | --- |
| [P1 · Native planning](plans/2026-12-14-pr1-native-planning-plan.md) · 7 | The [composer](../ui/src/lib/components/Composer.svelte) lacks the proposed Plan toggle and `/plan`. The [Plan & Deliver template](../ui/src/lib/components/workflows/workflowTemplates.ts) uses a simple approval. P1 calls for a typed goal without setup and only the edited, approved plan reaching the writer. |
| [W2 · Whiteboard workflows](plans/2026-12-14-pr2-whiteboard-workflows-plan.md) · 6 | Depends on the P1 preview and launch behavior. Starting from a Board note must preserve one draft across chat, Board and Runs and open the exact result. |
| [S3 · Swarm assignment review](plans/2026-12-14-pr3-swarm-review-plan.md) · 9 | Optional after W2. Verify the [swarm coordinator](../crates/cockpit-core/src/team.rs) waits for roster approval before preparing checkouts or starting workers, then dispatches once. |
| [R1 · Runner hardening](plans/2026-12-11-runner-hardening-plan.md) · 7 | Independent of P1–S3. Recheck trigger handling, shutdown and diagnostics against current recovery tests. Keep only demonstrated gaps. |

## Later decisions

Consider per-project planning preferences and workflow selection after trying the composer control. Revisit background assignment approval together with durable swarm recovery if pending reviews need to survive restarts. Keep publishing, automatic merges, provider defaults and changes to existing user workflows outside this work.

See the [original daemon and workflows roadmap](design/003-daemon-and-workflows-roadmap.md) for earlier design decisions.
