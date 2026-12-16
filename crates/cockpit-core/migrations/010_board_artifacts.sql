CREATE TABLE board_artifacts (
    driver_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    card_id TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    agent TEXT,
    provider TEXT,
    model TEXT,
    saved_at TEXT NOT NULL,
    PRIMARY KEY(driver_id, card_id)
);
CREATE TABLE board_acp (
    driver_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE
);
