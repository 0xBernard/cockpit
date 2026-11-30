CREATE TABLE workflow_runs (
 id TEXT PRIMARY KEY,
 session_id TEXT NOT NULL REFERENCES sessions(id),
 workspace_id TEXT NOT NULL REFERENCES workspaces(id),
 workflow_id TEXT NOT NULL,
 workflow_title TEXT NOT NULL,
 definition_json TEXT NOT NULL,
 definition_sha256 TEXT NOT NULL,
 user_goal TEXT NOT NULL,
 approved_plan_md TEXT,
 status TEXT NOT NULL CHECK(status IN ('running','awaiting_decision','completed','aborted','interrupted')),
 current_step_idx INTEGER NOT NULL DEFAULT 0,
 created_at TEXT NOT NULL,
 updated_at TEXT NOT NULL,
 completed_at TEXT
);

CREATE UNIQUE INDEX active_workflow_runs_per_session
 ON workflow_runs(session_id)
 WHERE status IN ('running','awaiting_decision');

CREATE INDEX workflow_runs_session_updated
 ON workflow_runs(session_id, updated_at DESC);

CREATE TABLE workflow_step_runs (
 id TEXT PRIMARY KEY,
 run_id TEXT NOT NULL REFERENCES workflow_runs(id),
 session_id TEXT NOT NULL REFERENCES sessions(id),
 step_idx INTEGER NOT NULL,
 step_id TEXT NOT NULL,
 step_title TEXT NOT NULL,
 step_kind TEXT NOT NULL CHECK(step_kind IN ('skill','gate','check')),
 attempt INTEGER NOT NULL DEFAULT 1,
 is_escalation INTEGER NOT NULL DEFAULT 0 CHECK(is_escalation IN (0,1)),
 revise_to_step_id TEXT,
 status TEXT NOT NULL CHECK(status IN ('running','awaiting_decision','completed','failed','skipped','aborted','interrupted')),
 user_message_id TEXT REFERENCES messages(id),
 assistant_message_id TEXT REFERENCES messages(id),
 provider_session_id TEXT,
 decision TEXT CHECK(decision IS NULL OR decision IN ('approved','revise','aborted')),
 decision_note TEXT,
 check_command TEXT,
 check_exit_code INTEGER,
 check_output TEXT,
 started_at TEXT NOT NULL,
 ended_at TEXT
);

CREATE INDEX workflow_step_runs_run_order
 ON workflow_step_runs(run_id, started_at ASC, id ASC);
