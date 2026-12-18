ALTER TABLE board_roles ADD COLUMN workspace_access TEXT NOT NULL DEFAULT 'none' CHECK (workspace_access IN ('none','read_only','workspace_write'));
ALTER TABLE board_roles ADD COLUMN permission_profile TEXT;

CREATE TABLE session_permission_overrides (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    profile_name TEXT,
    overrides_json TEXT NOT NULL DEFAULT '{}',
    updated_at TEXT NOT NULL
);

CREATE TABLE session_continuation_policies (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    enabled INTEGER NOT NULL DEFAULT 0,
    max_iterations INTEGER NOT NULL DEFAULT 5,
    max_duration_secs INTEGER NOT NULL DEFAULT 3600,
    max_tokens INTEGER,
    max_cost_usd REAL,
    max_consecutive_failures INTEGER NOT NULL DEFAULT 2,
    pause_on_human_decision INTEGER NOT NULL DEFAULT 1,
    iterations_used INTEGER NOT NULL DEFAULT 0,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    started_at TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE milestones (
    id TEXT PRIMARY KEY,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
    root_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','completed','paused','cancelled')),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE delegations (
    id TEXT PRIMARY KEY,
    milestone_id TEXT REFERENCES milestones(id) ON DELETE SET NULL,
    parent_session_id TEXT REFERENCES sessions(id) ON DELETE CASCADE,
    parent_delegation_id TEXT REFERENCES delegations(id) ON DELETE CASCADE,
    child_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    kind TEXT NOT NULL CHECK (kind IN ('consultation','swarm','swarm_worker','swarm_verifier','workflow_run')),
    role_name TEXT,
    stage TEXT,
    depth INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL CHECK (status IN ('queued','running','completed','failed','cancelled','timed_out','paused')),
    timeout_kind TEXT,
    timeout_source TEXT,
    partial_output TEXT,
    result_summary TEXT,
    error_message TEXT,
    continuation_claimed INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    completed_at TEXT
);
CREATE INDEX delegations_parent_session_idx ON delegations(parent_session_id);
CREATE INDEX delegations_parent_delegation_idx ON delegations(parent_delegation_id);
CREATE INDEX delegations_milestone_idx ON delegations(milestone_id);
CREATE INDEX delegations_status_idx ON delegations(status);

CREATE TABLE milestone_usage_entries (
    id TEXT PRIMARY KEY,
    milestone_id TEXT NOT NULL REFERENCES milestones(id) ON DELETE CASCADE,
    delegation_id TEXT REFERENCES delegations(id) ON DELETE SET NULL,
    parent_delegation_id TEXT REFERENCES delegations(id) ON DELETE SET NULL,
    session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    message_id TEXT,
    provider_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    role_name TEXT NOT NULL,
    stage TEXT NOT NULL,
    attempt_status TEXT NOT NULL CHECK (attempt_status IN ('completed','failed','cancelled','timed_out')),
    is_retry INTEGER NOT NULL DEFAULT 0,
    billing_mode TEXT NOT NULL CHECK (billing_mode IN ('measured_payg','subscription','local','unavailable')),
    usage_available INTEGER NOT NULL DEFAULT 0,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cache_read_tokens INTEGER,
    cache_write_tokens INTEGER,
    reasoning_tokens INTEGER,
    estimated_cost_usd REAL,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE INDEX milestone_usage_milestone_idx ON milestone_usage_entries(milestone_id);
CREATE INDEX milestone_usage_delegation_idx ON milestone_usage_entries(delegation_id);
CREATE INDEX milestone_usage_provider_idx ON milestone_usage_entries(provider_id);
CREATE INDEX milestone_usage_role_idx ON milestone_usage_entries(role_name);
CREATE INDEX milestone_usage_stage_idx ON milestone_usage_entries(stage);

CREATE TABLE milestone_budgets (
    milestone_id TEXT PRIMARY KEY REFERENCES milestones(id) ON DELETE CASCADE,
    inherited_from_milestone_id TEXT REFERENCES milestones(id) ON DELETE SET NULL,
    max_tokens INTEGER,
    max_cost_usd REAL,
    max_elapsed_secs INTEGER,
    warning_threshold_pct INTEGER NOT NULL DEFAULT 80,
    stop_threshold_pct INTEGER NOT NULL DEFAULT 100,
    unavailable_telemetry_policy TEXT NOT NULL DEFAULT 'allow_with_warning' CHECK (unavailable_telemetry_policy IN ('allow_with_warning','estimate_conservative','block')),
    warning_emitted INTEGER NOT NULL DEFAULT 0,
    exhausted INTEGER NOT NULL DEFAULT 0,
    started_at TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE budget_reservations (
    id TEXT PRIMARY KEY,
    milestone_id TEXT NOT NULL REFERENCES milestones(id) ON DELETE CASCADE,
    delegation_id TEXT REFERENCES delegations(id) ON DELETE SET NULL,
    label TEXT NOT NULL,
    reserved_tokens INTEGER NOT NULL DEFAULT 0,
    reserved_cost_usd REAL NOT NULL DEFAULT 0.0,
    actual_tokens INTEGER,
    actual_cost_usd REAL,
    status TEXT NOT NULL CHECK (status IN ('reserved','settled','released')),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE budget_extensions (
    id TEXT PRIMARY KEY,
    milestone_id TEXT NOT NULL REFERENCES milestones(id) ON DELETE CASCADE,
    requested_add_tokens INTEGER,
    requested_add_cost_usd REAL,
    requested_add_elapsed_secs INTEGER,
    status TEXT NOT NULL CHECK (status IN ('pending','approved','denied')),
    reason TEXT,
    decided_at TEXT,
    created_at TEXT NOT NULL
);
