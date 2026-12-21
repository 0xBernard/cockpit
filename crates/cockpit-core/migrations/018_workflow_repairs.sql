-- Reserve before looping back. Distinct failures share one allowance for
-- the lifetime of a workflow, even across a restart or manual decision.
CREATE TABLE workflow_auto_repairs (
    failed_step TEXT PRIMARY KEY REFERENCES workflow_step_runs(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    reserved_at TEXT NOT NULL
);
CREATE INDEX workflow_repair_count ON workflow_auto_repairs(run_id);

-- Older runs did not persist this decision. An already repeated failed step
-- is charged conservatively so an upgrade cannot grant another automatic loop.
INSERT INTO workflow_auto_repairs(failed_step,run_id,reserved_at)
SELECT s.id,s.run_id,CURRENT_TIMESTAMP FROM workflow_step_runs s
WHERE s.status='failed' AND s.step_kind IN ('check','count','skill')
AND s.is_escalation=0 AND EXISTS(
    SELECT 1 FROM workflow_step_runs next WHERE next.run_id=s.run_id
    AND next.step_idx=s.step_idx AND next.attempt>s.attempt AND next.is_escalation=0
);
