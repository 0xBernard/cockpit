CREATE TABLE workspaces (
 id TEXT PRIMARY KEY, name TEXT NOT NULL, root_path TEXT NOT NULL UNIQUE,
 memory_rel_path TEXT, default_provider TEXT, default_model TEXT,
 created_at TEXT NOT NULL, last_opened_at TEXT
);
CREATE TABLE sessions (
 id TEXT PRIMARY KEY, workspace_id TEXT REFERENCES workspaces(id),
 mode TEXT NOT NULL CHECK(mode IN ('chat','work')), title TEXT NOT NULL,
 active_provider TEXT, active_model TEXT, status TEXT NOT NULL,
 created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE session_bindings (
 id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id),
 provider_id TEXT NOT NULL, transport_kind TEXT NOT NULL, model_id TEXT NOT NULL,
 provider_session_id TEXT NOT NULL, last_synced_msg_seq INTEGER NOT NULL DEFAULT 0,
 memory_sha256 TEXT, created_at TEXT NOT NULL, last_used_at TEXT NOT NULL, invalidated_at TEXT
);
CREATE UNIQUE INDEX active_session_bindings ON session_bindings(session_id, provider_id, transport_kind, model_id)
 WHERE invalidated_at IS NULL;
CREATE TABLE messages (
 id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id), seq INTEGER NOT NULL,
 role TEXT NOT NULL CHECK(role IN ('user','assistant','handoff')), provider_id TEXT, model_id TEXT,
 content_md TEXT NOT NULL, reasoning_md TEXT, attachments_json TEXT NOT NULL DEFAULT '[]',
 stop_reason TEXT, created_at TEXT NOT NULL, UNIQUE(session_id, seq)
);
CREATE TABLE tool_invocations (
 id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id),
 message_id TEXT NOT NULL REFERENCES messages(id), parent_invocation_id TEXT REFERENCES tool_invocations(id),
 call_id TEXT NOT NULL, tool_name TEXT NOT NULL, is_subagent INTEGER NOT NULL CHECK(is_subagent IN (0,1)),
 target_provider TEXT, target_model TEXT, target_provider_session_id TEXT,
 args_json TEXT NOT NULL, result_text TEXT, is_error INTEGER NOT NULL DEFAULT 0 CHECK(is_error IN (0,1)),
 started_at TEXT NOT NULL, ended_at TEXT, duration_ms INTEGER
);
CREATE INDEX tool_invocations_session_message ON tool_invocations(session_id, message_id);
CREATE TABLE usage_events (
 id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id), message_id TEXT REFERENCES messages(id),
 tool_invocation_id TEXT REFERENCES tool_invocations(id), workspace_id TEXT REFERENCES workspaces(id),
 provider_id TEXT NOT NULL, model_id TEXT NOT NULL, role_kind TEXT NOT NULL CHECK(role_kind IN ('driver','subagent')),
 mode TEXT NOT NULL CHECK(mode IN ('chat','work')), input_tokens INTEGER, output_tokens INTEGER,
 cache_read_tokens INTEGER, cache_write_tokens INTEGER, reasoning_tokens INTEGER, latency_ms INTEGER,
 usage_source TEXT NOT NULL CHECK(usage_source IN ('exact','estimated','unavailable')), raw_usage_json TEXT,
 created_at TEXT NOT NULL
);
CREATE INDEX usage_events_created_provider_model ON usage_events(created_at, provider_id, model_id);
