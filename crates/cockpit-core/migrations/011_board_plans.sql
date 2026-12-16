ALTER TABLE board_artifacts ADD COLUMN version INTEGER NOT NULL DEFAULT 1;
CREATE TABLE board_versions (
    driver_id TEXT NOT NULL,
    card_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    body TEXT NOT NULL,
    agent TEXT,
    provider TEXT,
    model TEXT,
    saved_at TEXT NOT NULL,
    PRIMARY KEY(driver_id, card_id, version),
    FOREIGN KEY(driver_id, card_id) REFERENCES board_artifacts(driver_id, card_id) ON DELETE CASCADE
);
INSERT INTO board_versions SELECT driver_id,card_id,version,body,agent,provider,model,saved_at FROM board_artifacts;
CREATE TRIGGER board_first_version AFTER INSERT ON board_artifacts BEGIN
    INSERT INTO board_versions VALUES (NEW.driver_id,NEW.card_id,NEW.version,NEW.body,NEW.agent,NEW.provider,NEW.model,NEW.saved_at);
END;
CREATE TRIGGER board_next_version AFTER UPDATE OF version ON board_artifacts BEGIN
    INSERT INTO board_versions VALUES (NEW.driver_id,NEW.card_id,NEW.version,NEW.body,NEW.agent,NEW.provider,NEW.model,NEW.saved_at);
END;
CREATE TABLE board_tasks (
    driver_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    task TEXT NOT NULL,
    PRIMARY KEY(driver_id,id)
);
