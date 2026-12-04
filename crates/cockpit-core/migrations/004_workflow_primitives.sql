CREATE TABLE workflow_runs_new (
 id TEXT PRIMARY KEY,
 session_id TEXT NOT NULL REFERENCES sessions(id),
 workspace_id TEXT NOT NULL REFERENCES workspaces(id),
 workflow_id TEXT NOT NULL,
 workflow_title TEXT NOT NULL,
 definition_json TEXT NOT NULL,
 definition_sha256 TEXT NOT NULL,
 user_goal TEXT NOT NULL,
 approved_plan_md TEXT,
 status TEXT NOT NULL CHECK(status IN ('running','awaiting_decision','completed','aborted','interrupted','unknown')),
 current_step_idx INTEGER NOT NULL DEFAULT 0,
 created_at TEXT NOT NULL,
 updated_at TEXT NOT NULL,
 completed_at TEXT,
 idempotency_key TEXT,
 reasoning_effort TEXT,
 run_dir TEXT,
 trigger_dedupe_key TEXT,
 trigger_payload_json TEXT
);

INSERT INTO workflow_runs_new (
 id, session_id, workspace_id, workflow_id, workflow_title,
 definition_json, definition_sha256, user_goal, approved_plan_md,
 status, current_step_idx, created_at, updated_at, completed_at,
 idempotency_key, reasoning_effort,
 run_dir, trigger_dedupe_key, trigger_payload_json
)
SELECT
 id, session_id, workspace_id, workflow_id, workflow_title,
 definition_json, definition_sha256, user_goal, approved_plan_md,
 status, current_step_idx, created_at, updated_at, completed_at,
 idempotency_key, reasoning_effort,
 NULL, NULL, NULL
FROM workflow_runs;

CREATE TABLE workflow_step_runs_new (
 id TEXT PRIMARY KEY,
 run_id TEXT NOT NULL REFERENCES workflow_runs(id),
 session_id TEXT NOT NULL REFERENCES sessions(id),
 step_idx INTEGER NOT NULL,
 step_id TEXT NOT NULL,
 step_title TEXT NOT NULL,
 step_kind TEXT NOT NULL CHECK(step_kind IN ('skill','gate','check','script','count')),
 attempt INTEGER NOT NULL DEFAULT 1,
 is_escalation INTEGER NOT NULL DEFAULT 0 CHECK(is_escalation IN (0,1)),
 revise_to_step_id TEXT,
 status TEXT NOT NULL CHECK(status IN ('running','awaiting_decision','completed','failed','skipped','aborted','interrupted','unknown')),
 user_message_id TEXT REFERENCES messages(id),
 assistant_message_id TEXT REFERENCES messages(id),
 provider_session_id TEXT,
 decision TEXT CHECK(decision IS NULL OR decision IN ('approved','revise','aborted')),
 decision_note TEXT,
 check_command TEXT,
 check_exit_code INTEGER,
 check_output TEXT,
 started_at TEXT NOT NULL,
 ended_at TEXT,
 gate_revision INTEGER NOT NULL DEFAULT 1,
 gate_form TEXT,
 gate_payload_json TEXT,
 gate_answer_json TEXT,
 artifact_dir TEXT,
 side_effecting INTEGER NOT NULL DEFAULT 0 CHECK(side_effecting IN (0,1))
);

INSERT INTO workflow_step_runs_new (
 id, run_id, session_id, step_idx, step_id, step_title, step_kind,
 attempt, is_escalation, revise_to_step_id, status,
 user_message_id, assistant_message_id, provider_session_id,
 decision, decision_note, check_command, check_exit_code, check_output,
 started_at, ended_at, gate_revision,
 gate_form, gate_payload_json, gate_answer_json, artifact_dir, side_effecting
)
SELECT
 id, run_id, session_id, step_idx, step_id, step_title, step_kind,
 attempt, is_escalation, revise_to_step_id, status,
 user_message_id, assistant_message_id, provider_session_id,
 decision, decision_note, check_command, check_exit_code, check_output,
 started_at, ended_at, gate_revision,
 NULL, NULL, NULL, NULL, 0
FROM workflow_step_runs;

DROP TABLE workflow_step_runs;
DROP TABLE workflow_runs;

ALTER TABLE workflow_runs_new RENAME TO workflow_runs;
ALTER TABLE workflow_step_runs_new RENAME TO workflow_step_runs;

CREATE UNIQUE INDEX active_workflow_runs_per_session
 ON workflow_runs(session_id)
 WHERE status IN ('running','awaiting_decision','unknown');

CREATE INDEX workflow_runs_session_updated
 ON workflow_runs(session_id, updated_at DESC);

CREATE UNIQUE INDEX workflow_runs_idempotency_key
 ON workflow_runs(idempotency_key)
 WHERE idempotency_key IS NOT NULL;

CREATE UNIQUE INDEX workflow_runs_active_trigger_dedupe
 ON workflow_runs(workflow_id, trigger_dedupe_key)
 WHERE trigger_dedupe_key IS NOT NULL
   AND status IN ('running','awaiting_decision','unknown');

CREATE INDEX workflow_step_runs_run_order
 ON workflow_step_runs(run_id, started_at ASC, id ASC);

CREATE TABLE trigger_states (
 trigger_id TEXT NOT NULL,
 dedupe_key TEXT NOT NULL,
 watermark_json TEXT,
 last_checked_at TEXT NOT NULL,
 last_fired_at TEXT,
 last_run_id TEXT REFERENCES workflow_runs(id) ON DELETE SET NULL,
 last_error TEXT,
 PRIMARY KEY (trigger_id, dedupe_key)
);
