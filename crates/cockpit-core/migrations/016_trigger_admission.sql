CREATE INDEX IF NOT EXISTS workflow_runs_summary_order ON workflow_runs(updated_at DESC,created_at DESC,id DESC);
CREATE INDEX IF NOT EXISTS workflow_runs_trigger_lookup ON workflow_runs(trigger_dedupe_key,updated_at DESC);

-- One redacted observation per trigger. Contact timestamps do not cross config changes.
CREATE TABLE trigger_polls (
    trigger_id TEXT PRIMARY KEY,
    trigger_sha256 TEXT NOT NULL,
    checked_at TEXT NOT NULL,
    last_upstream_at TEXT,
    poll_json TEXT NOT NULL
);

-- A pending return may have reached the adapter. Never retry or admit it blindly.
CREATE TABLE trigger_handbacks (
    idempotency_key TEXT PRIMARY KEY,
    trigger_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    confirmed_at TEXT
);
CREATE INDEX trigger_handbacks_pending ON trigger_handbacks(trigger_id) WHERE confirmed_at IS NULL;

CREATE TABLE trigger_launch_acks (
    trigger_id TEXT NOT NULL,
    dedupe_key TEXT NOT NULL,
    watermark_json TEXT NOT NULL,
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    PRIMARY KEY(trigger_id,dedupe_key)
);

ALTER TABLE workflow_runs ADD COLUMN revision INTEGER NOT NULL DEFAULT 1;
CREATE TRIGGER workflow_runs_revision AFTER UPDATE ON workflow_runs WHEN NEW.revision=OLD.revision
BEGIN
    UPDATE workflow_runs SET revision=revision+1 WHERE id=NEW.id;
END;
CREATE TRIGGER workflow_steps_insert_revision AFTER INSERT ON workflow_step_runs
BEGIN
    UPDATE workflow_runs SET revision=revision+1 WHERE id=NEW.run_id;
END;
CREATE TRIGGER workflow_steps_update_revision AFTER UPDATE ON workflow_step_runs
BEGIN
    UPDATE workflow_runs SET revision=revision+1 WHERE id=NEW.run_id;
END;

-- Short-lived process holds cover provisioning, cancellation, worktree cleanup and
-- stack publication. Persistent links fence parked/uncertain runs after restart.
CREATE TABLE writer_holds (
    generation TEXT NOT NULL,
    resource TEXT NOT NULL,
    owner TEXT NOT NULL,
    PRIMARY KEY(resource,generation)
);
CREATE TABLE writer_links (
    resource TEXT NOT NULL,
    run_id TEXT NOT NULL,
    owner TEXT NOT NULL,
    PRIMARY KEY(resource,run_id)
);
CREATE INDEX writer_links_by_run ON writer_links(run_id);

CREATE TRIGGER reject_returned_attempt BEFORE INSERT ON workflow_runs
WHEN NEW.idempotency_key IS NOT NULL AND EXISTS (
    SELECT 1 FROM trigger_handbacks WHERE idempotency_key=NEW.idempotency_key
)
BEGIN
    SELECT RAISE(ABORT,'This claim is already being returned');
END;

CREATE TABLE local_runs_revision (revision INTEGER NOT NULL);
INSERT INTO local_runs_revision VALUES(1);
CREATE TRIGGER local_runs_insert_revision AFTER INSERT ON local_runs
BEGIN
    UPDATE local_runs_revision SET revision=revision+1;
END;
CREATE TRIGGER local_runs_update_revision AFTER UPDATE ON local_runs
BEGIN
    UPDATE local_runs_revision SET revision=revision+1;
END;
CREATE TRIGGER local_runs_delete_revision AFTER DELETE ON local_runs
BEGIN
    UPDATE local_runs_revision SET revision=revision+1;
END;

CREATE INDEX workflow_runs_active_order ON workflow_runs(updated_at DESC,created_at DESC,id DESC)
    WHERE status IN ('running','awaiting_decision','interrupted','unknown');

-- Staging alone does not acknowledge an attempt. The exact workflow INSERT
-- atomically accepts it before the first step or lease renewal can run.
CREATE TABLE trigger_launch_intents (
    idempotency_key TEXT PRIMARY KEY,
    trigger_id TEXT NOT NULL,
    workflow_id TEXT NOT NULL,
    dedupe_key TEXT NOT NULL,
    watermark_json TEXT NOT NULL
);
CREATE TRIGGER acknowledge_trigger_launch AFTER INSERT ON workflow_runs
WHEN NEW.trigger_dedupe_key IS NOT NULL AND NEW.idempotency_key IS NOT NULL
BEGIN
    INSERT INTO trigger_launch_acks(trigger_id,dedupe_key,watermark_json,run_id)
      SELECT trigger_id,dedupe_key,watermark_json,NEW.id FROM trigger_launch_intents
       WHERE idempotency_key=NEW.idempotency_key
         AND dedupe_key=NEW.trigger_dedupe_key AND workflow_id=NEW.workflow_id
      ON CONFLICT(trigger_id,dedupe_key) DO UPDATE SET watermark_json=excluded.watermark_json,run_id=excluded.run_id;
    DELETE FROM trigger_launch_intents WHERE idempotency_key=NEW.idempotency_key;
END;
CREATE TRIGGER discard_returned_intent AFTER INSERT ON trigger_handbacks
BEGIN
    DELETE FROM trigger_launch_intents WHERE idempotency_key=NEW.idempotency_key;
END;
