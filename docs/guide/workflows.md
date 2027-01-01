# Workflows, Skills, Triggers & Live Runs

Cockpit's workflow engine (**Flight Plan**) executes deterministic, SQLite-persisted pipelines combining AI skill steps, shell verification checks, arbitrary scripts, JSON count assertions, and human decision gates—with crash recovery, per-run Git worktrees, and scheduled script triggers.

---

## 1. Skills (`SKILL.md` Discovery)

Skills are reusable instruction folders named `<skill-name>/SKILL.md` (hidden folders starting with `.` are skipped).

### Search Order & Precedence (First Match Wins)
1. **Workspace**: `<workspace_root>/.agents/skills/<skill-name>/SKILL.md`
2. **User**: `~/.agents/skills/<skill-name>/SKILL.md`
3. **Configured directories**: Each path in `config.toml`'s `skill_dirs` (checks both `<dir>/<name>/SKILL.md` and `<dir>/skills/<name>/SKILL.md`).

### Optional Frontmatter
`SKILL.md` may begin with a `---` YAML frontmatter block declaring single-line `name:` and `description:` metadata for UI display (otherwise the folder name is used). At runtime, Cockpit resolves skills by **folder name** and passes the trimmed file contents inside `<cockpit_skill>`.

---

## 2. Workflow Authoring & Scopes

Workflows are stored as TOML files:
- **Global workflows**: `~/.config/cockpit/workflows/*.toml`
- **Workspace-local workflows**: `<workspace_root>/.cockpit/workflows/*.toml`

When listing or starting a workflow for a workspace, a workspace-local definition overrides a global definition with the same `id` (even if the workspace override has syntax errors, it does not silently fall back to global). Workspace-local workflows never register background triggers automatically.

### Strict Validation & Flight Plan Editor
- Every workflow TOML table uses `#[serde(deny_unknown_fields)]`: unknown or misspelled keys are rejected immediately on validate, save, or launch.
- Open **Workflows** in the sidebar to use the **Flight Plan** editor:
  - Modes: **SCHEMATIC** (interactive step cards + SVG loop-back rails for `revise_to` and `fix_step`), **SPLIT**, and **TOML** (with **Format**).
  - Visual saves preserve existing TOML comments and formatting via `toml_edit`.
  - Four built-in starter templates: **Plan · Gate · Build · Verify** (`plan-build-verify`), **Fetch · Triage · Fix · Draft · Push** (`triage-fix-ship`), **Build · Review · Count Loop** (`review-count-loop`), and **Blank Pipeline** (`blank`).
  - Reorder steps via drag-and-drop or `Alt+ArrowUp` / `Alt+ArrowDown`; save with `Ctrl/Cmd+S`.

### Top-Level Workflow TOML Schema

```toml
id = "plan-build-verify"       # Required: <=80 chars, starts ASCII alnum, [A-Za-z0-9_-]
title = "Plan, Build & Verify" # Required
description = "Plan changes, approve, implement, and run tests."

[worktree]
enabled = true
base_ref = "HEAD"              # Default: "HEAD"
fetch_before_create = false
branch_prefix = "cockpit/run"  # Default: "<config.worktrees.branch_prefix>/run"
detached = false
cleanup = "on_finish"          # "on_finish" | "ttl" | "keep"
ttl_hours = 24
force_cleanup_dirty = false
delete_branch_on_cleanup = false

[on_failure]
command = "echo Failed: $COCKPIT_FAILURE_STATUS"
timeout_secs = 300             # >= 1

[[steps]]
# ... one or more steps ...
```

A workflow with no `skill` steps can run without any AI provider configured.

---

## 3. Step Types (`[[steps]]`)

Each step has a unique `id`, `title`, and `kind` (`"skill"`, `"gate"`, `"check"`, `"script"`, or `"count"`).

### `kind = "skill"` (AI Model Step)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `sandbox` | `"read_only"` \| `"workspace_write"` | *required* | Tool/filesystem policy enforced by the adapter. |
| `skill` | `string` | — | Folder name of a `SKILL.md` skill. |
| `prompt` | `string` | `""` | Primary prompt when `skill` is omitted, or fallback if the skill file cannot be loaded. |
| `instructions` | `string` | `""` | Extra per-step directions **always** appended in `<step_instructions>` on every attempt alongside `skill` or `prompt`. |
| `provider` | `string` | run provider | Optional step-level provider override. |
| `provider_role` | `string` | — | Optional name for assigning a provider to this step at launch. |
| `model` | `string` | resolved | Explicit model. A provider lock or an assignment to this step's role overrides it. |
| `tier` | `"heavy"` \| `"medium"` \| `"light"` | — | Resolved via `[providers.<id>.tiers]`. |
| `fresh_context` | `bool` | `false` | Disables binding reuse. **Required (`true`)** when switching providers relative to the previous skill step. |
| `captures_plan` | `bool` | `false` | Saves latest output before an approved gate to `approved_plan_md` and injects it into later non-`captures_plan` steps. |
| `include_diff` | `bool` | `false` | In writable local stacks, sends the full candidate patch against the approved base, including committed edits and new files. Unsupported changes or patches over 4 MiB stop the step. Other workflows receive the working tree status, diff statistics and an 8 KiB patch summary. |
| `network` | `bool` | `false` | Opt-in outbound network access (honored only when `sandbox = "workspace_write"`). |
| `verify` | `string` | — | Shorthand (e.g., `"auto"` or shell command) that expands on execution into an immediately following `check` step (`<id>_verify`, `max_auto_fix_attempts = 1`, `fix_step = <id>`). |
| `inputs` | `string[]` | `[]` | Artifact refs (`"trigger.json"`, `"run.json"`, or `"<earlier_step_id>/<file>"`) injected as `<cockpit_step_input>` (64 KiB cap each). |
| `output` | `{ file, schema }` | — | Extracts and validates structured stdout, writing `$COCKPIT_OUT/<file>`. |
| `required_artifacts` | `string[]` | `[]` | Relative files under `$COCKPIT_OUT` that must exist and be non-empty after exit. |
| `timeout_secs` | `u64` | `600` | Step timeout (`>= 1`). |
| `side_effecting` | `bool` | `false` | Marks crash recovery as `unknown` (requires confirmation) instead of `interrupted`; timeout parks an escalation gate. |

**Provider roles**

Use `provider_role` to let a caller choose who handles one or more skill steps. For example, a workflow could declare `builder` on implementation and repair steps and `reviewer` on the review step.

```toml
[[steps]]
id = "review"
kind = "skill"
title = "Review changes"
prompt = "Review the patch for regressions."
sandbox = "read_only"
fresh_context = true
provider = "codex"
model = "gpt-6.3-astra"
provider_role = "reviewer"
tier = "heavy"
```

In a `POST /api/runs` body or script trigger event, set `"provider_roles": {"reviewer": "gemini"}` at the top level. This example sends reviews to Gemini using its configured heavy model. The builder keeps its defaults. Assignments in `payload` have no effect. The base `provider_id` and `model_id` are still required for API launches with skill steps.

- Role names are case sensitive. Use up to 80 ASCII letters, digits, hyphens or underscores, starting with a letter or digit.
- Every key must match a role declared by the workflow. Every assigned step needs a `tier` configured on the selected, enabled provider. Assignment overrides both pins even when the selected provider matches the default.
- Set `fresh_context = true` on steps that may switch providers. The runner validates the resulting sequence before launch.
- Assignments cannot override a pinned read-only planner, run under `lock_provider = true`, or change providers on managed claims.
- Trigger preflight still checks the workflow defaults before polling. A poll script can check for `COCKPIT_PROVIDER_ROLES_VERSION=1` before claiming work that needs role assignments.

**Optional review fallback**

On workers advertising `review_fallback_v1`, add this line at the top of the
workflow, before any tables, to spend the ordinary output retry on Codex.

```toml
review_fallback = { provider = "codex", tier = "medium" }
```

Use a different primary provider on a fresh, read-only `review` skill with
`provider_role = "reviewer"` and `findings` output. Supply the entire change
as inputs. The runner asks both reviewers to use only that evidence and avoid
tools. It freezes both models at launch. On Unix a Codex CLI fallback uses
the host's guarded CLI where configured, otherwise the guarded subscription
adapter. Both need a working ChatGPT login.

An empty or invalid reply, or a confirmed provider failure without a reply,
can trigger one fresh turn. The fallback requires an available repair slot
and a new review authorization when the host uses a review guard. A valid
review stands, including all blocking findings. The runner also holds malformed
replies that mention a major or critical issue. Cancellation, a timeout or
an uncertain result stops the attempt. Provider locks, explicit reviewer
assignments, managed deadlines and pinned local stacks disable fallback.

**Model resolution**

The runner saves each resolved provider and model at launch. Retries, approvals and restarts use that snapshot. For a step without an assigned role, the usual rules apply.

1. With `lock_provider = true`, use the launch provider and ignore the step model. Otherwise use the step provider or the launch provider.
2. Prefer the explicit model when unlocked, then the provider's configured model for the step tier. Fall back to the run model for the launch provider or the medium tier for a different provider.

**Context & binding reuse**:
- `read_only` steps never modify `session_bindings` (a `captures_plan` or schema-retry attempt resumes its own prior step thread unless `fresh_context = true`).
- `workspace_write` steps with `fresh_context = false` share a cached write binding across implement → auto-fix → revise cycles.
- If an automatic retry starts a new thread, Cockpit includes the original goal alongside the latest feedback. A resumed thread keeps its existing context. Edits made at a plan gate remain in effect.

**Structured `output.schema` contracts**:
- `triage_items` — `{"items": [{"id", "title", "body"?, "default"?, "link"?, "meta"?, "images"?: [{"path", "caption"?, "url"?}]}], "images"?}`
- `findings` — `{"items": [{"id", "severity": "CRITICAL"|"MAJOR"|"MINOR"|"NIT", "title", "file"?, "line"?, "detail"?}]}`
- `edit_drafts` — `{"drafts": [{"id", "text", "title"?, "link"?}]}`
- `pick_options` — `{"options": [{"id", "label", "description"?}], "default"?}`
- `json_object` — Any valid JSON object `{ ... }`
- `markdown` — Non-empty Markdown text

For JSON output, return a single object. With the Codex CLI, Cockpit reads only the final answer immediately before the turn completes and waits for a successful CLI exit. The answer can also contain a single JSON code block at the end. Progress messages and earlier examples cannot clear a review. Other providers still accept raw JSON or the last fenced ```` ```json ```` block. Markdown and ordinary chat keep their usual streaming behavior.

**What happens on a retry?**

- By default, each step keeps its own retry rules. An invalid output or missing required file can get one correction with feedback. A failed `check` or `count` follows its own `max_auto_fix_attempts`.
- To share a repair limit across steps, set `max_auto_repairs` at the top of the workflow before the first section. Zero sends the first repairable failure to a human. A positive value caps total automatic repairs for that run. Each step’s own limit still applies.
- For example, with `max_auto_repairs = 1`, correcting a malformed review uses the only repair. If the corrected review reports a bug, Cockpit asks for a decision. Omit the setting to let the fix step run if its own rules allow it.
- Cockpit records each shared repair before retrying. Reconnecting, restarting or answering a gate keeps the count. Each plan in a local stack starts its own workflow run.
- If Cockpit cannot retry an invalid output or missing artifact, it opens `<id>_output_escalation` or `<id>_artifact_escalation`. A failed or cancelled Codex JSON turn, a lost connection, or an unsuccessful CLI exit stops the step without a format retry. In a stack, the next plan waits.

---

### `kind = "gate"` (Human Decision Gate)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `form` | `"approve"` \| `"pick_one"` \| `"edit_text"` \| `"triage_list"` | `"approve"` | Gate UI form and answer validation contract. |
| `description` | `string` | — | Default summary when source JSON omits `summary`. |
| `items_from` | `string` | — | Required for `pick_one`, `edit_text`, and `triage_list`. Ref: `"trigger.json"`, `"run.json"`, or `"<earlier_step_id>/<file>"`. `triage_list` also accepts `findings` files directly. |
| `choices` | `string[]` | `[]` | Required non-empty list of per-item choice labels for `triage_list`. |
| `revise_to` | `string` | — | Earlier `skill` or `script` step ID to rewind to when choosing **Revise**. |
| `skip_when` | `{ source, field, equals }` | — | Exact JSON match on dot-path `field` inside `source`; when true, auto-skips the gate (`status = "skipped"`, `auto_skipped: true`). |

Gate actions (`approve`, `revise` with required note, `abort`) require a matching optimistic `gate_revision` counter and write `<run_dir>/steps/<gate_id>/latest/decision.json` for downstream steps.

---

### `kind = "check"` (Automated Verification & Auto-Fix)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `command` | `string` | *required* | `"auto"` or a custom shell command. |
| `timeout_secs` | `u64` | `300` | Command timeout (`>= 1`). |
| `max_auto_fix_attempts` | `u32` | `1` | Auto-fix retries before parking an escalation gate. |
| `fix_step` | `string` | `""` | Earlier `workspace_write` `skill` step (required when `max_auto_fix_attempts > 0`; omit with `max_auto_fix_attempts = 0` for direct human review). |
| `skipped` | `bool` | `false` | Can also be overridden per-run via `skip_checks` or `check_commands`. |

**`command = "auto"` detection order** (fails launch with `422` if none match and no per-run override/skip is supplied):
1. `Cargo.toml` → `cargo test`
2. `package.json` → `npm test`
3. `pyproject.toml` or `pytest.ini` → `pytest`
4. `go.mod` → `go test ./...`
5. `*.sln`, `*.slnx`, `*.csproj`, or `*.fsproj` → `dotnet test`

Shell outputs are captured with a 16 KiB tail-biased cap (2 KiB head + 14 KiB tail), and process trees are killed on timeout or abort.

---

### `kind = "script"` (Deterministic Shell Step)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `command` | `string` | *required* | Shell command executed via `cmd.exe /D /S /C` (Windows) or `sh -c` (Unix). |
| `timeout_secs` | `u64` | `300` | Command timeout (`>= 1`). |
| `side_effecting` | `bool` | `false` | Crash recovery marks `unknown` instead of `interrupted`. |
| `capture_stdout_as` | `string` | — | Relative path under `$COCKPIT_OUT` where raw untruncated stdout is written atomically on exit `0`. |
| `output` | `{ file, schema }` | — | Validates an existing file under `$COCKPIT_OUT` against an `OutputSchema`. |
| `required_artifacts` | `string[]` | `[]` | Relative paths under `$COCKPIT_OUT` that must exist and be non-empty. |
| `revise_to` | `string` | self `id` | Target step for **Retry / Revise** if the script fails and parks an escalation gate. |

Scripts receive `COCKPIT_REPAIR_CONTEXT` as JSON. It is null on the first pass and after a human decision. When an automatic repair for a failed check or count repeats a script between the writer and that failure, the value identifies the failed step, the writer and the earlier completed attempt of this script. For example, a packaging script can compare its output to the package produced before a failed validation.

```json
{"failed_step":"validate","failed_kind":"check","failed_attempt":1,"repair_step":"edit","previous_attempt":1}
```

Look up the earlier files under `$COCKPIT_RUN_DIR/steps/$COCKPIT_STEP_ID/attempt-<previous_attempt>`. The value comes from persisted step history. It does not authorize execution or consume another repair.

A check between the writer and the original failure can pause an automatic repair by returning a nonzero status with `max_auto_fix_attempts = 0`. Set its `fix_step` to the same writer. The failed check keeps its own result. The escalation shows the original command and status along with the pause reason and the earlier failure output or matching findings. Choosing **Revise** sends that context to the writer. The script environment contains only the repair identifiers and attempt numbers.

---

### `kind = "count"` (Structured Count & Triage Escalation)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `source_step` | `string` | *required* | Earlier `skill` or `script` step ID. |
| `file` | `string` | *required* | Relative JSON file in `<source_step>/latest/`. |
| `items_field` | `string` | `"items"` | Dot-path to the JSON array to count. |
| `filter` | `{ field, in?, equals? }` | — | Optional filter (both `in` and `equals` are AND-ed if both set; legacy lowercase severities auto-normalize to `CRITICAL`/`MAJOR`/`MINOR`/`NIT` on declared `findings` files). |
| `max_count` | `usize` | `0` | Passes when `matched_count <= max_count`. |
| `max_auto_fix_attempts` | `u32` | `1` | Auto-fix retries before escalating. |
| `fix_step` | `string` | `""` | Earlier `workspace_write` `skill` step (required when `max_auto_fix_attempts > 0`). |

When `matched_count > max_count` and auto-fix attempts are exhausted:
- If `fix_step` is set, Cockpit parks a `triage_list` escalation gate (`choices = ["fix", "ignore"]`). Choosing **Fix selected** sends only items marked `"fix"` (with your notes) back to `fix_step` and reruns the review; marking all `"ignore"` continues the workflow.
- If `fix_step` is empty, Cockpit parks a standard `approve` escalation gate (override or abort).

---

## 4. Triggers & Schedules

Triggers poll a local script on a schedule and automatically launch workflows with deduplication and rate caps.

### Inline vs. Standalone Triggers
- **Inline**: Add a `[trigger]` table inside `~/.config/cockpit/workflows/<id>.toml` (defaults to launching that workflow).
- **Standalone**: Create `~/.config/cockpit/workflows/triggers/<id>.toml` with `id`, optional `title`, optional `workflow_id`, and `[trigger]`. A standalone trigger without `workflow_id` must specify a non-empty `trigger.allowed_workflows`.

```toml
id = "issue-poller"
title = "Poll open issues"
workflow_id = "triage-fix-ship"

[trigger]
kind = "script"                  # Only "script" is supported
command = "python3 scripts/poll_issues.py"
every_minutes = 5                # Default: 5 (>= 1)
timeout_secs = 30                # Default: 30 (>= 1)
workspace_path = "/path/to/repo" # Either workspace_id or workspace_path is required
provider = "codex"
model = "gpt-6.2-astra"
reasoning_effort = "high"        # Optional
allowed_workflows = ["triage-fix-ship"]
max_concurrent_runs = 1          # Default: 1 (enforced globally & per workflow)
max_runs_per_window = 10         # Optional rolling cap per workflow
window_hours = 24                # Default: 24 (>= 1)
enabled = true                   # false pauses both scheduled and manual ticks
lock_provider = false            # Lock all skill steps to the run's provider

[trigger.on_start_failure]
command = "echo Start failed: $COCKPIT_FAILURE_REASON"
timeout_secs = 60
```

### Scheduler, Preflight & Stdout JSON Contract
- `cockpitd` checks triggers every 15 seconds and runs each enabled trigger once `every_minutes` has elapsed (or immediately via **Run trigger now** / `POST /api/triggers/{id}/tick`).
- **Preflight**: Before executing the script, Cockpit checks `enabled`, concurrency/window caps, and workflow/provider readiness so pull-based scripts do not claim external work when Cockpit cannot launch.
- **Script environment**: Receives workspace env plus `COCKPIT_TRIGGER_ID`, `COCKPIT_WORKFLOW_ID`, `COCKPIT_WORKSPACE_ROOT`, `COCKPIT_BASE_REPO_ROOT`, `COCKPIT_TRIGGER_STATE_FILE` (temporary JSON map of saved `{ "<dedupe_key>": <watermark> }`), `COCKPIT_AVAILABLE_WORKFLOWS`, `COCKPIT_EXHAUSTED_WORKFLOWS`, and optional `COCKPIT_MISSING_WORKFLOWS`.
- **Stdout JSON shapes**:
  - No-op: `{"fire": false}` or `{"events": []}`
  - Single event: `{"fire": true, "dedupe_key": "issue-42", "user_goal": "Fix #42", "watermark": "2026-12-15T20:00Z", "payload": { ... }}`
  - Batch events: `{"events": [ { "dedupe_key": "...", "user_goal": "...", "workflow_id": "...", "payload": { ... } } ]}`
- **Deduplication**: Active runs (`running`, `awaiting_decision`, `unknown`) with the same `(workflow_id, dedupe_key)` are skipped, and each `(trigger_id, workflow_id, dedupe_key, watermark)` generates a deterministic idempotency key.

For a pull command that claims external work, configure
`[trigger.on_start_failure]` to return the claim in `COCKPIT_TRIGGER_JSON`.
Cockpit checks capacity before polling. If a run takes the last slot while
the poll is in progress, Cockpit calls that hook in the trigger workspace
for each new payload blocked by the concurrency or rolling window limit.
It leaves the watermark unchanged. The hook should be safe to repeat across
polls and should confirm ownership before releasing a claim. A failed hook
shows up in the trigger result. Check the claim at its source before retrying.
Overlapping requests to poll the same configured pull trigger return
`poll_in_progress`.

---

## 5. Launching, Plan Approval & Following Runs

### Finding & Starting a Workflow (`Chain`)
Open **Chain** in a Work session (or **Workflows** in the sidebar):
- **Search**: Multi-term filter across workflow name, ID, description, step ID/title, and attached skill names.
- **Review steps**: Expand **Review N steps** to inspect gates, check/script commands, and requested skill file/network permissions before starting. (Skill permissions are requests; enforcement depends on the provider.)
- **Draft handoff**: The goal pre-fills from your current chat draft (cleared on start only if unchanged); chat attachments are not forwarded to workflows.
- **Definition-pinned `plan_approval` workflows**: Workflows whose step 0 is a read-only `draft_plan` on a pinned provider with `codex_cli` or a compatible [guarded transport](../guarded-workflows.md) (`output.schema = "edit_drafts"`, containing a `"plan"` draft) followed by an `approve_plan` (`edit_text`) gate before any write step automatically send `expected_definition_sha256` and `expected_scope` on launch. If the TOML changed on disk, refresh and review again before starting. Pinned runs lock out `lock_provider = true` and per-run check/worktree overrides, and regenerate `approve_plan/decision.json` from committed SQLite state on continuation.

### Codex workflow speed

HTTP clients can check `capabilities.codex_speed_v1` on `GET /api/capabilities`.
For script polls, the worker sets `COCKPIT_CODEX_SPEED_VERSION=1` after resolving
workspace variables. Check for this exact value before claiming work that
requires a speed override. Older workers may set `COCKPIT_TRIGGER_ID` without
advertising speed support.

Ordinary [run requests](../reference/daemon-api.md#workflows-runs-gates--triggers)
and script trigger events accept two optional top-level fields. This example
asks for Fast on Codex turns before 18:00 in UTC−04:00 on the specified day.

```json
{
  "fire": true,
  "dedupe_key": "issue-42",
  "user_goal": "Review the fix for issue 42",
  "codex_fast_until": "2027-08-30T18:00:00-04:00"
}
```

- `codex_fast_until` accepts an RFC 3339 timestamp with a time zone. Each
  Codex turn starting before the deadline requests Fast. Later turns use
  Standard, including when the deadline has passed at launch.
- `codex_standard_speed: true` requests Standard throughout the run. A Fast
  deadline takes precedence while active. With no deadline, omitting the flag
  or setting it to `false` keeps the host's speed preferences.

Cockpit saves these options with the run and checks the time again on retries,
after a gate, and after a daemon restart. An in-progress turn can finish.
Speed does not change model routing, reasoning effort, or chat settings.
Fields inside `payload` are ordinary input data. Managed claims reject speed
overrides.

Fast may consume more quota. The capability describes daemon support.
Availability also depends on the selected model, account and Codex CLI.
Use a CLI with app-server `serviceTierForTurn` support for Fast and with
`fast_mode` and `ultrafast_mode` feature controls for Standard on native
`exec` turns, including resumed threads.

### Stacking Plans on Local Branches

Open **Workflow runs → Stack plans**, put the plans in order, and choose a trusted workflow. Preview the models, commands, and approval steps before starting or scheduling the stack. In **Stacked branches** mode, each successful plan creates a local branch that becomes the starting point for the next plan.

Follow progress in **Stacks**. If a workflow stops, inspect the last attempt and its worktree before continuing. The standalone resume controls below do not apply to workflows owned by a stack. See [Stack plans and recover interrupted work](../local-runs.md).

### Following Runs, Artifacts & Crash Recovery

Open **Workflow runs** in the sidebar (or click **View run** inside a session):
- Runs waiting on a decision or recovery sort to the top. Filter by search query (goal, title, ID), project, or status (`Needs attention`, `Running`, `Needs review`, `Interrupted`, `Check outcome`, `Completed`, `Aborted`).
- **Step Inspector**: Switch between attempts, inspect commands/diagnostics/model output/tool logs/decisions, and preview declared text, Markdown, log, or JSON artifacts up to **256 KiB** (full raw files are served at `GET /api/runs/{id}/artifacts/{*rel_path}`).
- **Follow live / Review decision**: Jump back to the active step or return to an open approval form without losing typed answers.
- **Tokens & Cost**: Token counts sum input + output across all skill attempts including retries (`+` denotes partial reporting). Estimated cost uses the provider's configured `input_price_per_mtok` / `output_price_per_mtok` and stays blank when rates or usage are unavailable.
- **Run Artifacts on Disk**: Stored under `<data_dir>/runs/<run_id>/` (`run.json`, optional `trigger.json`, `steps/<step_id>/attempt-<n>/`, `steps/<step_id>/latest/`, `on_failure.log`).

### Crash Recovery Semantics
When `cockpitd` restarts:
- Runs in `awaiting_decision` remain parked intact with their open gate.
- In-flight steps with `side_effecting = false` transition to **`interrupted`** (resume directly via **Resume run**).
- In-flight steps with `side_effecting = true` transition to **`unknown`** (blocks session until confirmed via **Review & resume** / `confirm_unknown: true` so you can verify external side effects before repeating them).
- **Abort** stops active turns or kills shell process trees, runs `[on_failure]` at most once (guarded by `on_failure.ran`), and cleans up `on_finish` worktrees.
