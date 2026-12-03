ALTER TABLE workflow_step_runs ADD COLUMN gate_revision INTEGER NOT NULL DEFAULT 1;
ALTER TABLE workflow_runs ADD COLUMN idempotency_key TEXT;
ALTER TABLE workflow_runs ADD COLUMN reasoning_effort TEXT;

CREATE UNIQUE INDEX IF NOT EXISTS workflow_runs_idempotency_key
 ON workflow_runs(idempotency_key)
 WHERE idempotency_key IS NOT NULL;
