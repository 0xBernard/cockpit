# Task: Deterministic Workflow Primitives, Structured Gates & Triggers (Slice 3)

- **Date:** 2026-12-03
- **Author:** Mitchell / Antigravity
- **Status:** Implemented (Backend & `cockpitd` complete; `DecisionGateCard.svelte` 4-form UI deferred until after `ui/mission-control-rework` merge — Slice 3 of [003-daemon-and-workflows-roadmap.md](../design/003-daemon-and-workflows-roadmap.md))
- **Repo:** root of `cockpit`

---

## Goal

Extend `cockpit-core`'s Supervised Skill Chains and `cockpitd` so deterministic code owns **data flow, loop termination, side effects, and human decision shapes**, while models only execute scoped `skill` steps:

1. **Modularize `workflow.rs`** (~3,250 lines) into focused submodules before adding new step kinds.
2. **Run artifact store (`$COCKPIT_RUN_DIR`) + stdout-validated `output` schemas** so `read_only` skill steps produce structured JSON without filesystem write escapes.
3. **`script` and `count` step kinds** plus per-step `timeout_secs` and honest `unknown` crash recovery for side-effecting steps.
4. **Four generic gate forms** (`approve`, `pick_one`, `edit_text`, `triage_list`) with strict `422` validation, persisted `decision.json` handoff to downstream steps, and native rendering in `DecisionGateCard.svelte`.
5. **Opt-in `[trigger]` interval scheduler** in `cockpitd` with SQLite `dedupe_key` and watermark persistence for zero-token polling.

Everything remains **100% generic and workbench-focused** — zero external-app concepts or personal workflow presets in the repo.

---

## Deliverables

### 0. Mechanical Refactor: Split `workflow.rs` Into Submodules (Commit 1, Zero Behavior Change)

Split `crates/cockpit-core/src/workflow.rs` into `crates/cockpit-core/src/workflow/`:
- `mod.rs` — public re-exports, error types (`WorkflowError`), `WorkflowEvent`, `WorkflowEventSink`
- `schema.rs` — TOML definition structs (`WorkflowDefinition`, `WorkflowStepDef`, `TriggerDef`, `OutputSpec`), validation, loader
- `skills.rs` — `SKILL.md` discovery & YAML frontmatter parser
- `checks.rs` — workspace auto-detection, `run_shell_check` / `run_script_step`, truncation
- `prompt.rs` — `build_skill_turn_input`, git diff capture, context/artifact injection
- `artifacts.rs` — `$COCKPIT_RUN_DIR` layout, built-in JSON schemas, stdout JSON extraction & validation *(new)*
- `gates.rs` — 4 gate form envelopes, `422` answer validators, `decision.json` writer *(new)*
- `runner.rs` — `PipelineRunner` state machine, auto-fix / `count` loops, crash recovery
- `triggers.rs` — `[trigger]` evaluator, watermark persistence, dedupe guards *(new)*

All existing `cargo test -p cockpit-core` tests must pass unchanged after the split commit.

---

### 1. Migration `004_workflow_primitives.sql` (`migrations/004_workflow_primitives.sql`, `migrations.rs`)

Because `002_workflows.sql` defines table-level `CHECK` constraints on `workflow_runs.status` and `workflow_step_runs.{step_kind, status}` (which SQLite cannot widen with `ALTER TABLE`), migration `004` atomically rebuilds both tables (preserving all existing rows and verifying `PRAGMA foreign_key_check`) to:
- Widen `workflow_runs.status` and `workflow_step_runs.status` to include `'unknown'` alongside `'running' | 'awaiting_decision' | 'completed' | 'aborted' | 'interrupted'` (plus `'failed' | 'skipped'` on step runs).
- Widen `workflow_step_runs.step_kind` to include `'script'` and `'count'` alongside `'skill' | 'gate' | 'check'`.
- Update `active_workflow_runs_per_session` so `WHERE status IN ('running', 'awaiting_decision', 'unknown')` also blocks concurrent turns on the same session until explicitly resumed or aborted.
- Add Slice 3 columns and `trigger_states`:

```sql
-- New columns on workflow_runs:
--   run_dir TEXT
--   trigger_dedupe_key TEXT
--   trigger_payload_json TEXT
--
-- New columns on workflow_step_runs:
--   gate_form TEXT
--   gate_payload_json TEXT
--   gate_answer_json TEXT
--   artifact_dir TEXT
--   side_effecting INTEGER NOT NULL DEFAULT 0

CREATE UNIQUE INDEX IF NOT EXISTS workflow_runs_active_trigger_dedupe
    ON workflow_runs(workflow_id, trigger_dedupe_key)
    WHERE trigger_dedupe_key IS NOT NULL
      AND status IN ('running', 'awaiting_decision', 'unknown');

CREATE TABLE IF NOT EXISTS trigger_states (
    trigger_id TEXT NOT NULL,
    dedupe_key TEXT NOT NULL,
    watermark_json TEXT,
    last_checked_at TEXT NOT NULL,
    last_fired_at TEXT,
    last_run_id TEXT REFERENCES workflow_runs(id) ON DELETE SET NULL,
    last_error TEXT,
    PRIMARY KEY (trigger_id, dedupe_key)
);
```

- Bump `MIGRATIONS` to version `4`.
- Update `has_blocking_workflow_run` so `'unknown'` also blocks concurrent turns on the same session until explicitly resumed or aborted.

---

### 2. Artifact Store (`$COCKPIT_RUN_DIR`) & Stdout-Validated Skill Outputs (`workflow/artifacts.rs`)

#### 2.1 Directory Layout
Every run gets a dedicated directory under Cockpit's data dir:
```text
<data_dir>/runs/<run_id>/
├── trigger.json                     # optional: trigger payload if started by [trigger]
└── steps/
    └── <step_id>/
        ├── attempt-1/               # raw outputs for attempt 1
        │   └── <file>
        └── latest/                  # atomic copy/promotion of the latest successful attempt
            ├── <file>
            └── decision.json        # written when a gate step resolves
```

- Environment variables exported to every `script` and `check` subprocess:
  - `COCKPIT_RUN_ID`, `COCKPIT_STEP_ID`, `COCKPIT_ATTEMPT`
  - `COCKPIT_RUN_DIR` (`<data_dir>/runs/<run_id>`)
  - `COCKPIT_OUT` (`<run_dir>/steps/<step_id>/attempt-<n>`)
  - `COCKPIT_WORKSPACE_ROOT`
  - `COCKPIT_TRIGGER_JSON` (when started by a trigger)
- Serve safe read-only run artifacts (e.g., screenshots for `approve` gates) via `GET /api/runs/{id}/artifacts/{*rel_path}` in `cockpitd`, canonicalizing paths strictly inside `<run_dir>` (rejecting `..` traversal with `400`/`403`).

#### 2.2 Skill `output` Declaration & `read_only` Stdout Validation
A `skill` step may declare an `output` block in TOML:

```toml
[[steps]]
kind = "skill"
id = "validate"
skill = "pr-comments-validate"
sandbox = "read_only"
inputs = ["fetch/threads.json"]
output = { file = "verdicts.json", schema = "triage_items" }
```

**Built-in named schemas** (validated in pure Rust — no external validator daemon):
- `triage_items`: `{ "items": [{ "id": string, "title": string, "body"?: string, "default"?: string, "link"?: string, "meta"?: object }] }` (unique non-empty `id`s)
- `findings`: `{ "items": [{ "id": string, "severity": "CRITICAL"|"MAJOR"|"MINOR"|"NIT", "file"?: string, "line"?: integer, "title": string, "detail"?: string }] }`
- `edit_drafts`: `{ "drafts": [{ "id": string, "title"?: string, "text": string, "link"?: string }] }`
- `pick_options`: `{ "options": [{ "id": string, "label": string, "description"?: string }], "default"?: string }`
- `json_object`: any valid JSON object (escape hatch for custom scripts/checks)
- `markdown`: non-empty Markdown text (writes raw final assistant text to `<file>`)

**How `read_only` skill output works without sandbox holes:**
1. `build_skill_turn_input` appends a deterministic `<cockpit_output_contract>` block describing the required schema and instructing the model to end its response with a single fenced ```` ```json ```` block (or raw JSON). Where an adapter supports native schema enforcement (e.g., `codex exec --output-schema` or `claude --json-schema`), adapters may opt into passing it as defense-in-depth, but Cockpit's own Rust validator is always authoritative.
2. When the turn completes, `extract_and_validate_output(&assistant_text, &output_spec)`:
   - For `markdown`: writes the assistant reply directly to `$COCKPIT_OUT/<file>`.
   - For JSON schemas: attempts direct `serde_json::from_str` on the trimmed reply; if that fails, extracts the **last** ```` ```json ```` (or ```` ``` ````) fenced block; parses and validates against the named schema.
3. On success: atomically writes `<attempt_dir>/<file>` and promotes `<step_id>/latest/<file>`.
4. On failure (missing JSON, invalid JSON, schema mismatch): automatically retries the `skill` step **once** with `StepFeedback::SchemaValidationFailed { file, schema, error }` (reusing the step's binding if available). If the retry also fails, parks at a synthetic escalation gate (`{id}_output_escalation`, form `approve`, `revise_to = id`) displaying the exact validation error and raw assistant excerpt.

**Step `inputs` injection:**
- Any `skill` step can declare `inputs = ["trigger.json", "fetch/threads.json", "triage/decision.json"]` referencing either `<run_dir>/trigger.json` (the trigger payload) or earlier step files under `<run_dir>/steps/<step_id>/latest/<file>`.
- `build_skill_turn_input` injects each referenced file inside `<cockpit_step_input path="...">...</cockpit_step_input>` in `context_delta` (with a configurable byte cap, default 64 KB per input). Missing required inputs fail validation at parse/start time or fail the step cleanly.

---

### 3. New Step Kinds: `script`, `count`, Per-Step `timeout_secs` & `unknown` Recovery

#### 3.1 `kind = "script"`
Runs a deterministic shell command with **no model**:

```toml
[[steps]]
kind = "script"
id = "push-resolve"
title = "Push & post approved replies"
command = "my-push-script --decisions $COCKPIT_RUN_DIR/steps/approve-replies/latest/decision.json"
timeout_secs = 120
side_effecting = true
```

- Fields: `id`, `title`, `command`, `timeout_secs` (default `300`), `side_effecting` (bool, default `false`), `capture_stdout_as` (optional filename to write stdout directly into `$COCKPIT_OUT/<file>`), `output` (optional `{ file, schema }` validated after exit 0), `required_artifacts` (optional `Vec<String>` of relative file paths under `$COCKPIT_OUT` that must exist and be non-empty after exit 0; also supported on `skill` steps).
- Runs in `workspace_root` using the same cross-platform runner and `kill_process_tree` helper as `check`.
- **Exit-0 is not proof of output:** Even when a `script` or `skill` subprocess returns exit code `0` (e.g., CLI harnesses such as `agy` that may exit `0` after a denied tool action), any missing or empty file in `required_artifacts` fails verification cleanly and routes through the step's retry/escalation path.
- On non-zero exit, timeout, missing `required_artifacts`, or output validation failure: parks at an escalation gate (`is_escalation = true`, `revise_to` optional) with exit code and tail-biased output so the user can retry/revise or abort.

#### 3.2 `kind = "count"`
Code-owned loop termination over structured JSON output from an earlier `skill` or `script` step:

```toml
[[steps]]
kind = "count"
id = "review-clean"
title = "Zero CRITICAL/MAJOR/MINOR findings"
source_step = "review"
file = "findings.json"
items_field = "items"
filter = { field = "severity", in = ["CRITICAL", "MAJOR", "MINOR"] }
max_count = 0
max_auto_fix_attempts = 3
fix_step = "fix"
```

- Reads `<run_dir>/steps/<source_step>/latest/<file>`, counts elements in `items_field` matching `filter` (supports `in: Vec<String>` and `equals: Value`; omitted `filter` counts all items).
- Passes when `matched_count <= max_count`.
- When `matched_count > max_count`:
  - Counts failures since the last completed gate (reusing `count_failed_checks_since_last_gate`).
  - If `<= max_auto_fix_attempts`: jumps back to `fix_step` (validated at TOML load time to be an earlier `workspace_write` `skill` step), passing the matched items JSON in `StepFeedback::CountRuleFailed { matched_count, max_count, items_json }`.
  - Once exhausted: creates an escalation gate with `form = "triage_list"` (choices `["fix", "ignore"]`, items populated directly from the remaining matched findings) and parks in `awaiting_decision`.

#### 3.3 Per-Step `timeout_secs` & Honest `unknown` Crash Recovery
- All step kinds accept optional `timeout_secs` (defaults: `skill = 600`, `check = 300`, `script = 300`).
  - On `skill` timeout, `PipelineRunner` cancels the active turn via `TurnExecutor::cancel_turn` and parks at an escalation gate (or marks `interrupted` if `side_effecting = false`).
- On `cockpitd` startup (`recover_interrupted_workflow_runs`):
  - In-flight steps with `side_effecting = 0` recover as `status = 'interrupted'` (safe to resume).
  - In-flight steps with `side_effecting = 1` recover as `status = 'unknown'`, and their parent `workflow_runs.status` becomes `'unknown'`.
- `POST /api/runs/{id}/resume` rejects `status == 'unknown'` with `409 Conflict` (`code: "unknown_step_requires_confirmation"`) unless the caller explicitly sends `{ "confirm_unknown": true }`, ensuring non-idempotent side effects (`git push`, external API posts) are never blindly re-run after a crash.

---

### 4. Four Typed Gate Forms (`workflow/gates.rs`, `cockpitd`, `DecisionGateCard.svelte`)

Every `kind = "gate"` step declares `form` (default `"approve"` for 100% backward compatibility with existing TOML workflows):

```toml
[[steps]]
kind = "gate"
id = "triage"
title = "Triage the comments"
form = "triage_list"
items_from = "validate/verdicts.json"
choices = ["fix", "push_back", "ignore"]
revise_to = "validate"
```

#### 4.1 Gate Envelopes (`GET /api/gates?status=open` & Run Responses)
Extends Slice 2's envelope additively, and attaches `open_gate` consistently via `WorkflowRunDetail` across `GET /api/runs/{id}`, `POST /api/runs`, `POST /api/runs/{id}/gates/{gate_id}` (including `409 Conflict`'s `"run"` payload), `POST /api/runs/{id}/abort`, and `POST /api/runs/{id}/resume` so clients always receive the full typed gate envelope without an extra GET:

| Form | Source schema (`items_from`) | Additional envelope fields |
|---|---|---|
| `approve` | Optional (`markdown` or `json_object` with `links`/`images`) | `summary`, `links?[]`, `images?[{ path, caption, url }]` |
| `pick_one` | `pick_options` | `options: [{ id, label, description? }]`, `default?` |
| `edit_text` | `edit_drafts` (or single `markdown` file) | `drafts: [{ id, title?, text, link? }]` |
| `triage_list` | `triage_items` (or `findings`) | `choices: string[]`, `items: [{ id, title, body?, default?, link? }]` |

**Optional conditional skip (`skip_when`):**
A `gate` step may declare `skip_when = { source = "trigger.json", field = "questions_mode", equals = "auto" }` (where `source` is `"trigger.json"` or `"<step_id>/<file>"`, and `field` is a dot-separated JSON path). When the condition evaluates true at gate entry, Cockpit records the step as `skipped`, auto-writes `<run_dir>/steps/<gate_id>/latest/decision.json` (`auto_skipped: true`, selecting `default` or first option for `pick_one` / `action: "approve"` for `approve`), and advances immediately without waiting for a human click.

#### 4.2 Answer Payloads & `422` Validation (`POST /api/runs/{id}/gates/{gate_id}`)
Every form accepts `action: "approve" | "revise" | "abort"` + `gate_revision` + optional `note`:
- `action == "revise"`: requires non-empty `note` and a configured `revise_to` step (else `422`).
- `action == "abort"`: always allowed; ends the run cleanly.
- `action == "approve"`:
  - `approve`: optional `note`.
  - `pick_one`: requires `choice: string` matching one of `options[].id` (else `422`).
  - `edit_text`: requires `drafts: [{ id, text }]` covering **every** draft `id` in the gate envelope, with no unknown IDs (else `422`).
  - `triage_list`: requires `items: [{ id, choice, note? }]` covering **every** item `id` in the gate envelope with `choice` in `choices[]` (else `422`).

On `200 OK`:
1. Persist validated JSON in `workflow_step_runs.gate_answer_json`.
2. Write `<run_dir>/steps/<gate_id>/latest/decision.json` containing `{ gate_id, form, action, note, choice?, drafts?, items? }`.
3. Resume `PipelineRunner`; downstream `skill` and `script` steps consume `decision.json` directly (never re-interpreted by a model).

#### 4.3 Native Desktop UI (`ui/src/lib/components/DecisionGateCard.svelte`)
Extend `DecisionGateCard.svelte` to render all four forms cleanly in `cockpit-desktop`:
- `approve`: existing card + optional clickable links & inline thumbnail previews via `GET /api/runs/{id}/artifacts/...`.
- `pick_one`: radio option cards (preselecting `default`) + optional note.
- `edit_text`: tabbed or stacked labeled `<textarea>` drafts initialized from `drafts[]`, submitting the edited text byte-for-byte.
- `triage_list`: compact item rows with segmented choice pills (preselected from `item.default`) and a per-row expandable note field.

---

### 5. Interval `[trigger]` Scheduler (`workflow/triggers.rs`, `cockpitd`)

Triggers can be declared either **inline** inside a workflow TOML (`[trigger]` — defaults to launching that workflow, `trigger_id = workflow.id`) or as **standalone routed triggers** in `<workflows_dir>/triggers/*.toml` (for a single unified poller that routes each fired event to a named workflow in `allowed_workflows`, without polluting `GET /api/workflows`):

```toml
[trigger]
kind = "script"
command = "ado-quiet-check --quiet-minutes 20"
every_minutes = 5
timeout_secs = 30
workspace_path = "C:/Users/me/repos/orders-api"   # or workspace_id
provider = "claude"
model = "sonnet"
# Optional allowlist when a trigger event routes to multiple workflows via event.workflow_id:
# allowed_workflows = ["research", "draft-plan"]
max_concurrent_runs = 1                           # optional: defaults to 1 (also bounded by daemon-level cap)
max_runs_per_window = 4                           # optional manual envelope cap (unbounded if omitted)
window_hours = 24                                 # rolling window for max_runs_per_window (default 24)
enabled = true
```

- **Zero-token polling:** `cockpitd` runs a background ticker for loaded triggers (`enabled == true`). On each interval, it executes `command` (no model) with:
  - `COCKPIT_TRIGGER_ID` (and `COCKPIT_WORKFLOW_ID` when inline)
  - `COCKPIT_WORKSPACE_ROOT`
  - `COCKPIT_TRIGGER_STATE_FILE` (path to JSON map of existing `dedupe_key -> watermark_json` for this trigger)
- **Trigger stdout contract (JSON):**
  - No-op: `{"fire": false}` or `{"events": []}` → updates `last_checked_at`, does nothing.
  - Single event: `{"fire": true, "dedupe_key": "pr:1234", "workflow_id"?: "...", "watermark": {...}, "user_goal": "...", "approved_plan_md"?: "...", "payload"?: {...}}`.
  - Multi-event batch: `{"events": [{ "dedupe_key": "...", "workflow_id"?: "...", "watermark": {...}, "user_goal": "...", "payload"?: {...} }]}`.
  - When `event.workflow_id` is provided, Cockpit validates it against `allowed_workflows` (or rejects it if outside the allowlist / unknown workflow); for standalone triggers without a default `workflow_id`, `event.workflow_id` is required.
- **Deduplication, watermarks & manual admission caps:**
  - Before launching a triggered run, `cockpitd` enforces simple deterministic admission caps (avoiding fragile subscription-quota guessing): `max_concurrent_runs` (defaults to `1` active `running` run for the target workflow / daemon unless raised) and optional rolling `max_runs_per_window` over `window_hours` (counted from `workflow_runs.created_at`). If at cap, skip firing cleanly without advancing `watermark_json`.
  - For each event, `cockpitd` checks `workflow_runs_active_trigger_dedupe`. If an active (`running | awaiting_decision | unknown`) run already exists for `(workflow_id, dedupe_key)`, skip firing and leave `watermark_json` untouched.
  - Otherwise, start a Work-mode run via `PipelineRunner::start_run` with `idempotency_key = "trigger:<trigger_id>:<workflow_id>:<dedupe_key>:<sha256(watermark)>"`, write `payload` to `<run_dir>/trigger.json`, and upsert `trigger_states` with the new `watermark_json` and `last_run_id`.
- **Observability & manual poke endpoints (`cockpitd`):**
  - `GET /api/triggers` → list configured triggers (both inline and standalone) with `trigger_id`, `workflow_id`, `allowed_workflows`, `last_checked_at`, `last_fired_at`, `last_error`, and active dedupe keys.
  - `POST /api/triggers/{trigger_id}/tick` → runs one immediate trigger check on demand (handy for debugging and external "Run now" pokes).

---

## Tests & Verification

1. **Mechanical refactor check:**
   - Commit 1 splits `workflow.rs` into `workflow/*.rs`; `cargo test` passes with zero test changes.
2. **Offline `cockpit-core` unit tests (`cargo test -p cockpit-core`):**
   - Migration `v1 → v4` and `v3 → v4` preserve existing runs and create `trigger_states` + `workflow_runs_active_trigger_dedupe`.
   - `extract_and_validate_output`: valid raw JSON, valid fenced ```` ```json ```` block with surrounding prose, missing JSON, invalid severity, duplicate item IDs, 1-retry success, and escalation gate after retry fails.
   - `script` step: env vars (`COCKPIT_OUT`, `COCKPIT_RUN_DIR`), stdout capture, exit-0 vs non-zero escalation, exit-0 with missing/empty `required_artifacts` fails verification cleanly, timeout kill.
   - `count` step: passes at `0`, loops back to `fix_step` with matched items JSON when `> 0`, escalates to `triage_list` gate after `max_auto_fix_attempts`.
   - Crash recovery: `side_effecting = false` recovers as `interrupted`; `side_effecting = true` recovers as `unknown` and rejects `resume` without `confirm_unknown = true`.
   - All 4 gate forms: `422` on missing/unknown `choice`, missing draft ID, missing triage item ID, disallowed triage choice; `200` persists `gate_answer_json` and writes `decision.json`.
   - Trigger evaluator: `{"fire": false}` creates zero sessions/runs; `{"fire": true, "dedupe_key": "pr:1"}` starts 1 run; second tick while active skips cleanly; `max_concurrent_runs` and `max_runs_per_window` block over-cap admission without advancing `watermark_json`; after completion with new watermark starts a new run.
3. **`cockpitd` HTTP integration tests (`cargo test -p cockpitd`):**
   - End-to-end 5-step synthetic "triage → fix → edit-replies → script" workflow using stub `Backend` and local shell scripts: verifies `GET /api/gates?status=open` returns `triage_list` and `edit_text` envelopes, `422` on partial answer, `409` on stale `gate_revision`, `GET /api/runs/{id}/artifacts/...` path-traversal rejection, and `POST /api/triggers/{id}/tick`.
4. **Formatting & UI checks:**
   - `cargo fmt --check`
   - `cargo test`
   - `cd ui && npm run check && npm run build`

---

## Explicit Non-Goals (Out of Scope for Slice 3)

- No per-run `git worktree` management or workspace `env` maps (Slice 4).
- No `hermes` (`POST /v1/runs`) adapter (Slice 4).
- No built-in PR-stacking engine or Azure DevOps/GitHub SDKs in `cockpit-core` (those stay in user scripts invoked by `script` steps).
- No personal workflow presets committed to the repository.
- No external-orchestrator-specific schemas or custom card names anywhere in `cockpit`.
