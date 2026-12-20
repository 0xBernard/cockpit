# Stack plans with an existing workflow

Use a stack when the next change needs the previous change’s code. For example, add a data model, build a form for that model, then add validation to the form. One workflow handles each plan from beginning to end.

1. Open **Workflow runs → Stack plans**. Choose a Git project and a workflow that normally starts with a goal.
2. Paste plans, import text files or copy tasks from the current Board. Use the arrows to put them in dependency order. Each document is one plan by default, regardless of its headings or checklists.
3. Select **Preview stack**. Check the branch order, the provider and model for each AI step, the commands, any decision gates and the deadline. Preview starts no workflow or model call.
4. Select **Run now** or use **Schedule once**. Leave the daemon running.
5. Open **Stacks** for progress, local branch names and summaries. Open a plan’s workflow to inspect its steps, artifacts or pending decisions. A gate waits for the same answer it would require in a standalone run.

For three successful plans, Git history looks like this.

```text
starting commit
  └── local/01-data-model-69ca482d
        └── local/02-form-69ca482d
              └── local/03-validation-69ca482d
```

If the form workflow stops, the data model branch stays available and validation never starts. To try again after resolving the problem, select the saved branch as your starting checkout and preview a new stack with the remaining plans.

## What the workflow controls

Choose a trusted project or global workflow. A project workflow wins if they share an ID. The stack sends the plan text as the ordinary workflow goal. Grouped sections are separated by blank lines. A plan title labels the branch and commit. Supplying a goal never approves a planning gate.

The existing workflow runner handles skills, model tiers, provider changes, commands, retries, verification and decisions. An explicit model wins over its tier. The base provider and model in **Advanced** supply defaults. Switching providers follows the normal workflow rules, including fresh context. A reasoning effort override applies across the run. Preview resolves the actual AI stages. A script-only workflow needs no model.

Preview checks each provider against the workspace permission profile. The standard `codex_cli` transport reports that it cannot enforce strict Git, protected-path and shell controls. With these controls required, preview names the blocked step and submission stops before running scripts or making provider calls. For trusted local work, the host can [opt selected CLI providers into native permissions](reference/configuration.md#trusted-workflow-settings). Review the limitations displayed in preview before submitting. A [guarded provider](guarded-workflows.md) applies the literal write paths before editing. Select each provider and model explicitly for guarded failure isolation.

For example, an implementation step can use a coding model, a check can run tests, and a fresh review step can use another provider. Every plan follows that same workflow. If you need the final code tested, put a check after the last editing step. A saved branch records successful workflow completion. A workflow with no checks supplies no test evidence.

Use a workflow that accepts a goal directly. Trigger workflows, required trigger data, failure hooks and steps declared side-effecting are ineligible. The stack controller only creates local branches. **Use trusted workflows and repositories.** Commands run on the daemon host under normal workflow permissions. A Git worktree keeps checkouts separate but cannot contain arbitrary commands. Review commands, tools and skills for network access, publishing or other external actions before scheduling. Providers may process project content.

## What the stack controls

- **Stacked branches** start at the previewed commit, then at the preceding saved tip. Cockpit checks the project, selected workflow, provider settings and prerequisite branches again. A changed prerequisite, unresolved check, missing result or empty change prevents the handoff.
- **Independent branches** start from the same previewed commit. They run in order. A failed plan can leave the others free to proceed. An uncertain workflow stops the stack.
- **Read-only** requires a workflow with read-only AI steps on capable providers and no scripts or shell checks. It creates no output branches. A non-Git project is read in place.
- **Advanced** includes a branch prefix, optional path limits, custom document splitting, model defaults, a time limit and personal presets. A preset excludes the project, workflow, plan text and schedule. Keep a whole document together or split it by headings, unchecked boxes or a literal separator. Preview the result before launching.
- **Minimum free space (MiB)** in **Advanced** applies to immediate and scheduled plans. Enter a whole number such as 3072 for 3 GiB per volume. Leave it blank or enter 0 to disable the check. Preview shows the requested minimum and any storage problem. Personal presets remember this setting.
- **Schedule once** uses a start, a last permitted plan start and a hard stop. A missed window never rolls forward. The default immediate time limit is four hours. Workflow retries and models determine actual usage. A time limit is not a spending cap.
- **Capacity** defaults to two active stacks. Set `[daemon].local_run_capacity` from 0 to 32. Zero suspends new starts and continuations. A pending decision frees a compute slot and keeps the checkout and output branches reserved. If all slots are busy when you answer, the decision stays open. Stop remains available.
- **Parallel work** is allowed in separate worktrees of the same repository, including two stacks launched from one workspace. Each stack gets its own detached worktrees. Use distinct branch prefixes for simultaneous copies of an otherwise identical plan. Two writers cannot own the same checkout or target branch. Read-only workflows can share a checkout. Sessions still run one workflow at a time.
- **Shared resources** such as a common build directory may require exclusive access even across worktrees. Give the affected workspaces the same `resource_id` in the host workspace overrides to serialize their writers. Reservations apply within one Cockpit daemon. Other daemons and external Git commands operate independently.

## Git and recovery

Cockpit asks the workflow runner for a detached worktree at the exact starting commit, with fetching disabled. A new worktree excludes uncommitted source changes and local dependencies such as ignored build directories. Provide any setup your workflow needs. On success the stack collects the final edits, including new non-ignored files and workflow commits, into one local commit per plan. It never overwrites an existing branch. The controller leaves the original checkout and staging area alone.

The whole project is eligible by default. Optional literal path restrictions apply when saving the branch. They do not limit what the workflow can read or execute. Out-of-scope edits block the entire checkpoint. Binary changes, links, submodule changes, common credential paths, sparse checkouts and custom Git filters require separate handling. Keep secrets out of source and prompts. Limits include 32 plans, 100 sections and a 256 KiB request. Changed files are limited to 8 MiB each and 64 MiB combined across old and new versions.

Once the branch is saved, Cockpit removes the temporary worktree when its files match the saved result and Git can remove it normally. The workflow can leave its changes uncommitted. Failed runs, locked worktrees, separate staged edits, later changes and extra files (including ignored build output) are kept for inspection in the worktree manager. Cleanup never force-removes a worktree.

**Pause after plan** takes effect at the next boundary. **Stop** cancels the current workflow and leaves saved branches intact. A restart can reconnect an existing decision gate. A workflow interrupted with an unknown outcome is marked uncertain. Inspect its original run and worktree before trying again. Cockpit never silently repeats that workflow.

If a model call fails, open **Stacks** and select the workflow to see **Diagnostics** on the failed step. When available, the stack shows the step, attempt number, and a short explanation such as a provider rate limit, process exit code, or Unix signal. Cockpit uses fixed descriptions for model errors so raw provider messages and standard error stay out of these notices. Earlier runs may have no recorded cause. An interrupted workflow from a stack cannot resume separately.

If a completed stack record is unreadable, Cockpit starts normally and shows a warning in **Stacks**. It leaves the stored record unchanged and never repeats the work. In the list API these warnings have status `unavailable`. Only the ID, status and reason are meaningful for those entries. An unreadable record for active or queued work still blocks recovery, so the daemon cannot accidentally repeat a run.

For a first trial, use a disposable Git project and separate daemon data directory. This build upgrades the database to schema 19. Stop the daemon and back up the entire data directory before upgrading. Versions 16–18 add admission and writer reservations, optional shared repair limits and optional trigger deadlines. Version 19 replaces the repository-wide exclusion with checkout and branch reservations. The upgrade also recognizes the earlier admission pilot that used schema 14. To roll back, stop the daemon and restore the complete pre-upgrade backup before opening it with the older build. Keep the upgraded data separately for reconciliation of any work started since the backup. Old experimental local runs without a workflow selection remain visible, with pending work blocked until you create a fresh stack.

## API

Use the normal daemon bearer token. The capability is `workflow_stacks_v1`. The [transport types](../ui/src/lib/types/localRuns.ts) define the request and response fields. Supply `allowed: ["."]` for the whole project, literal paths to restrict saved changes or an empty list in read-only mode.

On daemons advertising `external_task_id_v1`, you can enter **External task ID** in Advanced or supply `external_task_id` in the preview request. Use 1–128 visible ASCII characters without spaces, such as `org/repo#42`. Leave the field blank in the UI or omit it from the API to run without a task reference.

The ID applies to the entire stack. It appears in the preview, history and each child workflow’s trigger, so keep secrets out of it. Changing the ID requires another preview. Presets omit it. To associate a new attempt with the same task, submit the ID again with a fresh submission key. Each attempt has its own run ID. This field works with ordinary providers and is independent of the [optional review guard](reference/configuration.md#optional-review-guard-for-triggered-workflows).

| Operation | Request |
| --- | --- |
| Preview | `POST /api/local-runs/preview` with the settings |
| Submit | `POST /api/local-runs` with the preview’s `request`, `digest` and a unique `key` |
| Inspect | `GET /api/local-runs` or `GET /api/local-runs/{id}` |
| Control | Empty `POST /api/local-runs/{id}/pause`, `/resume` or `/stop` |

After a lost acknowledgement, repeat the exact submission with the same key. Each item’s `workflow_run_id` links to its normal workflow record.

To require free disk space before a new workflow starts, include `min_free_bytes` in the preview request. For example, `3221225472` requires 3 GiB available on each filesystem used for the workspace, daemon data, workflow artifacts, Git storage and worktrees. Omit the field or set it to zero to keep the previous behavior. Include the same value when submitting. The digest pins the requirement. It does not reserve space.

Cockpit measures space during preview, at submission and before each new plan. A shortfall or unreadable destination reports `Storage check failed.` in preview readiness or blocks a pending start. Existing branches and the original checkout stay in place. After freeing space, inspect the run and preview any unstarted work again. A storage problem does not authorize a retry of an interrupted workflow.

For [guarded failure isolation](guarded-workflows.md), supply `isolate_guarded_failure: true` on a single linked plan. It defaults to false. A `blocked` run may include `isolated_failure` with one of `upstream`, `rate_limited`, `quota`, `auth`, `model_not_found`, `context_length_exceeded` or `turn_failed`. Only the first two indicate a potentially transient condition. Check the run, child, base, absence of a published head, deadline and retry budget before previewing a fresh branch with a new key. An uncertain status or missing receipt cannot authorize an automatic retry.

## What the results show

Stacks shows the final assistant message as a short summary. Plain text and Markdown work as before. If your workflow returns a JSON object, it can include either or both of these optional fields.

```json
{
  "summary": "The editor keeps earlier versions when you revise a plan.",
  "manual_checks": ["Edit a saved plan and open the previous version."]
}
```

A summary works on its own. Only nonempty strings in `manual_checks` appear under **What to test**. If the response contains only machine-readable data, the card points you to **Open workflow** for details. Missing instructions say nothing about whether testing is necessary. Display formatting does not change the original workflow output, checks or decisions.

## Example walkthrough

These screenshots show a disposable Notes project using scripted model replies. Cockpit ran the checks and saved the branches locally.

- [Arrange three plans](images/workflow-stacks/01-stack-plans.png) and [preview their branches, models and test command](images/workflow-stacks/02-preview-stack.png).
- [See the saved branches and the manual test](images/workflow-stacks/03-completed-stacks.png) after all three plans finish.
- In a separate run, the reviewer stopped on plan two. [See which work was saved](images/workflow-stacks/05-stack-interrupted.png) and [inspect the failed attempt](images/workflow-stacks/06-review-diagnostics.png).
- [See the warning for an unreadable history entry](images/workflow-stacks/04-recovery-warning.png) alongside a completed stack.

## Measuring workflow responsiveness

Run from the repository root with Node, npm and Google Chrome installed. The [browser test](../ui/tests/workflow-latency.mjs) loads a production build in 20 fresh headless Chrome contexts. Playwright stays in a temporary directory. The test simulates the desktop bridge, the daemon and its event stream, and blocks external page requests.

```sh
cd ui
npm ci
npm run build
bench=$(mktemp -d)
npm install --prefix "$bench" --no-save --no-package-lock playwright@1.65.1
NODE_PATH="$bench/node_modules" node tests/workflow-latency.mjs 20
```

The fixture has 1,000 runs, 200 active, and 100 summaries per page. It delays provider responses by 10 seconds, the second active page by 1.2 seconds and running details by 800 ms. It drops the Abort event, holds the response through an explicit reconnect, then checks that a later stream resync preserves the review draft and keyboard focus.

On the reference Mac with Chrome 159 and Node 26, these were p95 times to the first animation frame showing the expected UI. The baseline combined upstream `74290df` and `320f8a1` before the UI changes. These measurements exclude native startup, real network and daemon latency, and provider execution.

| Interaction | Baseline | Updated |
| --- | ---: | ---: |
| Page load to active workflow status | 1,321 ms | 57 ms |
| View run to history rows | 43 ms | 20 ms |
| View run to available Abort control | 817 ms | 20 ms |
| Submit Abort to pending feedback | 21 ms | 18 ms |
| Reconnect to recovered Abort outcome | 1,720 ms | 18 ms |
| Select run to review form | 18 ms | 17 ms |
| Stream resync to updated review | 1,235 ms | 18 ms |

Draft and focus survived in 20 of 20 updated runs and 0 of 20 baseline runs. To check the daemon separately, run `cargo test -p cockpitd --test api compact_run_lookup_and_stop_ignore_large_history_and_stalled_providers` from the repository root.
