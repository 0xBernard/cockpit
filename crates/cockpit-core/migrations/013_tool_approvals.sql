CREATE TABLE tool_approvals (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    action_hash TEXT NOT NULL,
    PRIMARY KEY (session_id, action_hash)
);
