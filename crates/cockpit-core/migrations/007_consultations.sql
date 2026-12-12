-- Keep successful turns only. A failed replacement cannot displace the last working thread.
CREATE TABLE consultation_turns (
 id INTEGER PRIMARY KEY,
 thread_key TEXT NOT NULL,
 profile TEXT NOT NULL,
 driver_id TEXT REFERENCES sessions(id) ON DELETE CASCADE,
 session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
 message_id TEXT NOT NULL UNIQUE REFERENCES messages(id) ON DELETE CASCADE,
 finished_at INTEGER NOT NULL,
 current INTEGER NOT NULL DEFAULT 1,
 resumed INTEGER NOT NULL,
 idle_secs INTEGER,
 context_tokens INTEGER NOT NULL,
 cache_read INTEGER,
 first_text_ms INTEGER,
 decision_json TEXT NOT NULL
);
CREATE UNIQUE INDEX consultation_thread ON consultation_turns(thread_key) WHERE current=1;
CREATE INDEX consultation_session ON consultation_turns(session_id);
CREATE INDEX consultation_driver ON consultation_turns(driver_id);
CREATE INDEX consultation_history ON consultation_turns(profile, resumed, id DESC);
