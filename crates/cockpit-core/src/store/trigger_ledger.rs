use super::*;

impl CockpitDb {
    pub(crate) fn has_open_workflow(&self) -> SqlResult<bool> {
        self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM workflow_runs
             WHERE status IN ('running', 'awaiting_decision', 'unknown'))",
            [],
            |row| row.get(0),
        )
    }

    pub(crate) fn record_poll(
        &self,
        id: &str,
        digest: &str,
        at: &str,
        upstream: bool,
        json: &str,
    ) -> SqlResult<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO trigger_polls(trigger_id, trigger_sha256, checked_at, last_upstream_at, poll_json)
             VALUES (?1,?2,?3,?4,?5) ON CONFLICT(trigger_id) DO UPDATE SET
             last_upstream_at=CASE WHEN excluded.trigger_sha256=trigger_polls.trigger_sha256
               THEN coalesce(excluded.last_upstream_at,trigger_polls.last_upstream_at)
               ELSE excluded.last_upstream_at END,
             checked_at=excluded.checked_at,trigger_sha256=excluded.trigger_sha256,poll_json=excluded.poll_json",
            params![id,digest,at,upstream.then_some(at),json])?;
        Ok(())
    }

    pub(crate) fn last_poll(
        &self,
        id: &str,
        digest: &str,
    ) -> SqlResult<Option<(String, Option<String>, String)>> {
        self.conn.lock().unwrap().query_row(
            "SELECT checked_at,last_upstream_at,poll_json FROM trigger_polls WHERE trigger_id=?1 AND trigger_sha256=?2",
            [id,digest], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()
    }

    pub(crate) fn pending_handbacks(&self, id: &str) -> SqlResult<usize> {
        self.conn.lock().unwrap().query_row(
            "SELECT count(*) FROM trigger_handbacks WHERE trigger_id=?1 AND confirmed_at IS NULL",
            [id],
            |row| row.get(0),
        )
    }

    // Keep keys private. The adapter can answer a double-hash challenge
    // only with a receipt derived from its own original event identity.
    pub(crate) fn pending_handback_keys(&self, id: &str) -> SqlResult<BTreeMap<String, String>> {
        let conn = self.conn.lock().unwrap();
        let mut query = conn.prepare(
            "SELECT idempotency_key FROM trigger_handbacks WHERE trigger_id=?1 AND confirmed_at IS NULL",
        )?;
        let rows = query.query_map([id], |row| {
            let key: String = row.get(0)?;
            Ok((sha256_hex(key.as_bytes()), key))
        })?;
        rows.collect()
    }

    pub(crate) fn handback_confirmed(&self, key: &str) -> SqlResult<Option<bool>> {
        self.conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT confirmed_at IS NOT NULL FROM trigger_handbacks WHERE idempotency_key=?1",
                [key],
                |row| row.get(0),
            )
            .optional()
    }

    pub(crate) fn begin_handback(&self, id: &str, key: &str) -> SqlResult<bool> {
        Ok(self.conn.lock().unwrap().execute(
            "INSERT INTO trigger_handbacks(trigger_id,idempotency_key,created_at)
             SELECT ?1,?2,?3 WHERE NOT EXISTS(SELECT 1 FROM workflow_runs WHERE idempotency_key=?2)
             ON CONFLICT(idempotency_key) DO NOTHING",
            params![id, key, now_iso()],
        )? == 1)
    }

    pub(crate) fn confirm_handback(&self, key: &str) -> SqlResult<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE trigger_handbacks SET confirmed_at=?1 WHERE idempotency_key=?2 AND confirmed_at IS NULL",
            params![now_iso(), key],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn stage_trigger_launch(
        &self,
        key: &str,
        trigger: &str,
        workflow: &str,
        dedupe: &str,
        watermark: &str,
    ) -> SqlResult<()> {
        self.stage_trigger_launch_until(key, trigger, workflow, dedupe, watermark, None)
    }

    pub(crate) fn stage_trigger_launch_until(
        &self,
        key: &str,
        trigger: &str,
        workflow: &str,
        dedupe: &str,
        watermark: &str,
        expires_unix: Option<u64>,
    ) -> SqlResult<()> {
        // Replaying a staged attempt can shorten its deadline, never extend or erase it.
        self.conn.lock().unwrap().execute(
            "INSERT INTO trigger_launch_intents(idempotency_key,trigger_id,workflow_id,dedupe_key,watermark_json,expires_unix)
             VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(idempotency_key) DO UPDATE SET expires_unix=excluded.expires_unix
             WHERE expires_unix IS NULL OR excluded.expires_unix < expires_unix",
            params![key,trigger,workflow,dedupe,watermark,expires_unix])?;
        Ok(())
    }

    pub(crate) fn acknowledge_launch(
        &self,
        id: &str,
        dedupe: &str,
        watermark: &str,
        run: &str,
    ) -> SqlResult<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO trigger_launch_acks(trigger_id,dedupe_key,watermark_json,run_id) VALUES(?1,?2,?3,?4)
             ON CONFLICT(trigger_id,dedupe_key) DO UPDATE SET watermark_json=excluded.watermark_json,run_id=excluded.run_id
             WHERE (SELECT rowid FROM workflow_runs WHERE id=excluded.run_id) >=
                   (SELECT rowid FROM workflow_runs WHERE id=trigger_launch_acks.run_id)",
            params![id,dedupe,watermark,run])?;
        Ok(())
    }

    pub(crate) fn trigger_acks(&self, id: &str) -> SqlResult<BTreeMap<String, serde_json::Value>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT dedupe_key,watermark_json FROM trigger_launch_acks WHERE trigger_id=?1",
        )?;
        let rows = stmt.query_map([id], |row| {
            Ok((
                row.get(0)?,
                serde_json::from_str(&row.get::<_, String>(1)?).unwrap_or_default(),
            ))
        })?;
        rows.collect()
    }

    pub(crate) fn active_trigger_keys(&self, id: &str) -> SqlResult<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt=conn.prepare("SELECT DISTINCT trigger_dedupe_key FROM workflow_runs WHERE trigger_dedupe_key IS NOT NULL
            AND status IN ('running','awaiting_decision','unknown','interrupted')
            AND substr(idempotency_key,1,length(?1))=?1 ORDER BY trigger_dedupe_key")?;
        let rows = stmt.query_map([format!("trigger:{id}:")], |row| row.get(0))?;
        rows.collect()
    }
}

impl CockpitDb {
    pub(crate) fn parked_claims(&self) -> SqlResult<Vec<(String, String, bool)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT r.id, r.trigger_payload_json, s.is_escalation
             FROM workflow_runs r JOIN workflow_step_runs s ON r.id=s.run_id
             WHERE r.status='awaiting_decision' AND r.trigger_dedupe_key IS NOT NULL
               AND r.trigger_payload_json IS NOT NULL AND s.status='awaiting_decision'
               AND s.step_kind='gate' AND s.step_idx=r.current_step_idx",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect()
    }
}
