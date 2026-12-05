ALTER TABLE workspaces ADD COLUMN env_json TEXT NOT NULL DEFAULT '{}';

ALTER TABLE sessions ADD COLUMN worktree_path TEXT;
ALTER TABLE sessions ADD COLUMN worktree_branch TEXT;
ALTER TABLE sessions ADD COLUMN worktree_base_ref TEXT;
ALTER TABLE sessions ADD COLUMN worktree_status TEXT;
ALTER TABLE sessions ADD COLUMN worktree_cleaned_at TEXT;

ALTER TABLE workflow_runs ADD COLUMN worktree_path TEXT;
ALTER TABLE workflow_runs ADD COLUMN worktree_branch TEXT;
ALTER TABLE workflow_runs ADD COLUMN worktree_base_ref TEXT;
ALTER TABLE workflow_runs ADD COLUMN worktree_cleanup TEXT;
ALTER TABLE workflow_runs ADD COLUMN worktree_ttl_hours INTEGER;
ALTER TABLE workflow_runs ADD COLUMN worktree_status TEXT;
ALTER TABLE workflow_runs ADD COLUMN worktree_cleaned_at TEXT;

CREATE INDEX IF NOT EXISTS workflow_runs_worktree_reap
    ON workflow_runs(worktree_status, completed_at)
    WHERE worktree_path IS NOT NULL
      AND worktree_status IN ('active', 'retained_dirty', 'cleanup_failed');
