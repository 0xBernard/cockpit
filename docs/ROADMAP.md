# Cockpit roadmap

> **Updated:** 2026-12-14 · **Baseline:** `main` at `3262e4d` · **Next:** [Native planning](plans/2026-12-14-pr1-native-planning-plan.md)

## Mission / Goal

Let people preview how a task will run, edit the proposed work and decide when execution begins. Keep chat, the Whiteboard and Runs in agreement about the current decision. This master roadmap tracks both the PR 1–3 planning series and the independent [runner hardening plan](plans/2026-12-11-runner-hardening-plan.md), leaving the historical [daemon and workflows roadmap](design/003-daemon-and-workflows-roadmap.md) in place for reference.

## Where We Are Today

- The launcher previews workflow steps. The runner can require a fresh read-only Codex draft and an editable approval tied to a specific workflow definition. See [approval rules](../crates/cockpit-core/src/workflow/approval.rs) and [API tests](../crates/cockpitd/tests/api/approval.rs).
- The existing [Plan & Deliver template](../ui/src/lib/components/workflows/workflowTemplates.ts) uses a simple approval. A built-in editable path, per-message toggle and `/plan` command are still proposed.
- [Whiteboard](../ui/src/lib/components/Whiteboard.svelte) is a session dialog reached through **Board** or `/swarm board`. It handles notes, roles, work and results. The [chat stream](../ui/src/lib/components/MessageStream.svelte) and [Run Detail](../ui/src/lib/components/workflows/RunDetail.svelte) already mount the decision editor.
- The [swarm coordinator](../crates/cockpit-core/src/team.rs) validates a generated team and proceeds directly to checkout preparation and dispatch. Reviewing assignments adds a separate pause to that live turn.

## Core Next Stages

| Proposed PR / Stage | Scope | Status | Path | Exit gate |
| --- | --- | --- | --- | --- |
| [1 · Native planning](plans/2026-12-14-pr1-native-planning-plan.md) | P1.1–P1.7 · 7 slices | First | Path 2 · offline | A typed goal needs no setup. Only the edited, approved plan reaches the writer. |
| [2 · Whiteboard workflows](plans/2026-12-14-pr2-whiteboard-workflows-plan.md) | W2.1–W2.6 · 6 slices | After PR 1 | Path 2 · offline | Start from a note, edit across views and open the exact result without losing a draft. |
| [3 · Swarm assignment review](plans/2026-12-14-pr3-swarm-review-plan.md) | S3.1–S3.9 · 9 slices | After PR 2, separately shippable | Path 2 · offline | No worker or checkout before approval. The accepted roster dispatches once. |
| [R1 · Runner hardening](plans/2026-12-11-runner-hardening-plan.md) | R1.1–R1.7 · 7 slices | Parallel track (independent) | Path 2 · offline | Trigger safety, graceful shutdown draining and authenticated daemon diagnostics pass offline. |

**Execution order:** Each planning file describes one proposed PR; `R1` is an independent pure-Rust track that can run before or after PRs 1–3 with zero schema overlap (all stay on SQLite migration version 9). Each slice is a focused commit with tests. Import files separately in order if scheduling later. Prerequisites in the tables express intended sequencing, not an automatic queue dependency. Recheck the current branch and the previous PR's contracts before starting a dependent plan. The estimates cover focused implementation time and exclude review, setup and release work.

**Product boundary:** PRs 1 and 2 deliver the requested planning control and Board integration. PR 3 extends that design to the swarm coordinator. It can be deferred without blocking the first two.

## Future Horizon (Parking Lot)

- Revisit background assignment approval and durable swarm recovery together if users need to resume a pending review after daemon restart.
- Consider a remembered per-project planning preference after trying the one-message control.
- Consider letting people choose a different eligible planning workflow after the built-in path has shipped.

## Deliberately Out of Scope

- Replacing the workflow engine, weakening required gates or silently converting existing user workflows.
- Automatically merging worker changes, publishing releases or changing provider defaults.
- Mixing runner hardening, trigger behavior or remote deployment changes into the PR 1–3 planning series.
