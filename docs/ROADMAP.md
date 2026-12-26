# Cockpit roadmap

**December 26, 2026** · Local worker `cdf130f` · Integration base `62a9464` on main

## Current priority — Recover a workflow without launching it twice

After a lost start response or a daemon restart, I can find the original attempt, see whether it needs a decision or inspection, and continue safely. A second launch must never be the way to find out what happened.

**How to verify it.** In a disposable workspace, discard the start response, let the workflow reach a decision and restart the daemon. Reconnect with the original request key. Check that the same run ID and open decision appear, a stale event cannot replace a newer revision, and the approved step runs exactly once. Repeat with a trigger key and attempt ID. An ambiguous match must stop recovery. Inspect uncertain steps for possible side effects before repeating them.

**What already works.** The [run lookup API](reference/daemon-api.md#finding-one-workflow-run) supports both kinds of lookup. The [API tests](../crates/cockpitd/tests/api/run_summaries.rs) cover exact matches and conflicts. [Trigger recovery tests](../crates/cockpit-core/src/workflow/trigger_recovery_tests.rs) cover a late claim and the exact receipt needed to return it. [Stack recovery](local-runs.md#git-and-recovery) already preserves uncertain work for inspection.

Reproduce a gap in the full sequence before proposing a change. Keep existing approvals, retry limits and workspace permissions intact.

## What the worker includes

| Version | Available behavior |
| --- | --- |
| Main at `62a9464` | Workflow preview, [approval tied to the reviewed definition](../crates/cockpit-core/src/workflow/approval.rs), [editable Board plans](../ui/src/lib/components/BoardPlan.svelte), ordered local branches, concurrent worktrees, shared repair limits and run lookup. |
| Local integration at `cdf130f` | Background provider checks, [model tier editing](../crates/cockpitd/src/routes/model_tiers.rs), [provider roles, Codex speed and repair context](guide/workflows.md), and opt-in [restricted CLI file tools on macOS](guarded-cli.md). These six additions await upstream review. |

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
