-- Only measurements belong in the conversation DB. Source-derived cache
-- entries live in the disposable code-index.sqlite3 beside it.
CREATE TABLE code_index_turns (
    message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    context_tokens INTEGER NOT NULL,
    full_file_tokens INTEGER NOT NULL,
    elapsed_ms INTEGER NOT NULL
);
