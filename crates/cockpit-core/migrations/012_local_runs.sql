-- A separate parent record keeps existing workflow definitions and gate history intact.
-- Serialize the request, progress and pending Git intent in one atomic row.
CREATE TABLE local_runs (
    id TEXT PRIMARY KEY,
    request_key TEXT NOT NULL UNIQUE,
    fingerprint TEXT NOT NULL,
    repository TEXT NOT NULL,
    status TEXT NOT NULL,
    due INTEGER NOT NULL,
    journal TEXT NOT NULL
);
CREATE UNIQUE INDEX local_runs_writer ON local_runs(repository) WHERE status = 'running';
CREATE INDEX local_runs_due ON local_runs(status, due);
