-- The adapter may finish just before cutoff, while worktree provisioning
-- completes later. Fence the actual launch INSERT, before its atomic ACK.
-- Older adapters and in-flight rows without a deadline retain their behavior.
ALTER TABLE trigger_launch_intents ADD COLUMN expires_unix INTEGER;
CREATE TRIGGER reject_expired_trigger_launch BEFORE INSERT ON workflow_runs
WHEN NEW.idempotency_key IS NOT NULL AND EXISTS (
    SELECT 1 FROM trigger_launch_intents
     WHERE idempotency_key=NEW.idempotency_key AND expires_unix <= unixepoch('now')
)
BEGIN
    SELECT RAISE(ABORT,'The trigger admission window has ended');
END;
