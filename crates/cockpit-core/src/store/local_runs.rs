//! The daemon is the sole writer. Each checkpoint includes the public result and
//! its private replay information so they cannot disagree after a crash.
use super::CockpitDb;
use crate::plan_run::Journal;
use rusqlite::{params, OptionalExtension};

fn storage(_: impl std::fmt::Display) -> String {
    "Local run journal unavailable".into()
}

fn decode(text: String) -> Result<Journal, String> {
    let mut job: Journal = serde_json::from_str(&text).or_else(|_| {
        // The earlier experimental controller used the same table but had no
        // workflow selection. Preserve results only. Recovery blocks pending
        // rows rather than inferring which workflow should be authorized.
        let mut old: serde_json::Value = serde_json::from_str(&text).map_err(storage)?;
        if old.pointer("/snapshot/request/writer").is_none()
            || !old["run"].is_object()
            || old.pointer("/run/workflow_id").is_some()
        {
            return Err(storage("invalid journal"));
        }
        old["snapshot"] =
            serde_json::to_value(crate::plan_run::Preview::default()).map_err(storage)?;
        old["run"]["workflow_title"] = "Earlier local run".into();
        serde_json::from_value(old).map_err(storage)
    })?;
    // The approved request is authoritative, including for older journals.
    job.run.external_task_id = job.snapshot.request.task_id().map(str::to_owned);
    for item in &mut job.run.items {
        item.normalize_handoff();
    }
    Ok(job)
}

impl CockpitDb {
    /// Cheap invalidation check for a stack list. The journal update and
    /// revision change are part of the same SQLite transaction.
    pub fn local_runs_revision(&self) -> Result<i64, String> {
        self.conn
            .lock()
            .map_err(storage)?
            .query_row("SELECT revision FROM local_runs_revision", [], |r| r.get(0))
            .map_err(storage)
    }

    /// A parked decision keeps its writer reservations, but consumes
    /// no compute. Count missing or not-yet-linked children conservatively.
    pub(crate) fn local_compute_in_use(&self) -> Result<usize, String> {
        self.conn
            .lock()
            .map_err(storage)?
            .query_row(
                "SELECT COUNT(*) FROM local_runs s
             WHERE s.status='running' AND NOT EXISTS (
               SELECT 1 FROM workflow_runs w WHERE w.status='awaiting_decision'
               AND w.id=json_extract(s.journal, '$.run.items[' ||
                   json_extract(s.journal, '$.index') || '].workflow_run_id')
             )",
                [],
                |row| row.get(0),
            )
            .map_err(storage)
    }

    // A decision on a stale workflow card must never restart a stopped stack.
    pub(crate) fn check_stack_gate_owner(
        &self,
        child: &super::WorkflowRunRecord,
    ) -> Result<(), String> {
        let Some(key) = child
            .idempotency_key
            .as_deref()
            .filter(|k| k.starts_with("local-stack:"))
        else {
            return Ok(());
        };
        let parent_id = key.split(':').nth(2).ok_or("Missing stack identifier")?;
        let job = self.local(parent_id)?;
        if job.run.status != "running"
            || !job.in_flight
            || job.requested.as_deref() == Some("stop")
            || job.run.stop_at <= super::now_unix_secs()
            || job.child_key() != key
            || job
                .run
                .items
                .get(job.index)
                .and_then(|item| item.workflow_run_id.as_ref())
                != Some(&child.id)
        {
            return Err("This plan is no longer active. Check its stack before continuing.".into());
        }
        Ok(())
    }

    pub(crate) fn local_by_key(
        &self,
        key: &str,
        fingerprint: &str,
    ) -> Result<Option<Journal>, String> {
        let db = self.conn.lock().map_err(storage)?;
        let row = db
            .query_row(
                "SELECT fingerprint, journal FROM local_runs WHERE request_key=?1",
                [key],
                |r| Ok((r.get::<_, String>(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(storage)?;
        match row {
            Some((stored, _)) if stored != fingerprint => {
                Err("Request key was already used for different work".into())
            }
            Some((_, json)) => decode(json).map(Some),
            None => Ok(None),
        }
    }

    pub(crate) fn insert_local(
        &self,
        job: &Journal,
        key: &str,
        fingerprint: &str,
    ) -> Result<(), String> {
        let json = serde_json::to_string(job).map_err(storage)?;
        self.conn.lock().map_err(storage)?.execute(
            "INSERT INTO local_runs(id,request_key,fingerprint,repository,status,due,journal) VALUES(?,?,?,?,?,?,?)",
            params![job.run.id, key, fingerprint, job.repository, job.run.status, job.run.start_at, json]
        ).map_err(storage)?;
        Ok(())
    }

    pub(crate) fn local(&self, id: &str) -> Result<Journal, String> {
        let json = self
            .conn
            .lock()
            .map_err(storage)?
            .query_row("SELECT journal FROM local_runs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(storage)?
            .ok_or("Local run not found")?;
        decode(json)
    }

    pub(crate) fn local_rows(
        &self,
        due: Option<u64>,
    ) -> Result<(Vec<Journal>, Vec<String>), String> {
        let db = self.conn.lock().map_err(storage)?;
        // A surviving running journal protects its output refs even if its
        // worker is gone. Detached siblings with other targets remain eligible.
        let sql = match due {
            Some(_) => "SELECT id,status,journal FROM local_runs q WHERE status IN ('scheduled','queued') AND due <= ?1
                AND NOT EXISTS (
                    SELECT 1 FROM local_runs r
                    JOIN json_each(r.journal,'$.snapshot.branches') reserved
                    JOIN json_each(q.journal,'$.snapshot.branches') requested
                      ON requested.value = reserved.value COLLATE NOCASE
                    WHERE r.status='running' AND r.repository=q.repository
                )
                ORDER BY due, rowid",
            None => "SELECT id,status,journal FROM local_runs WHERE ?1 IS NULL ORDER BY rowid DESC",
        };
        let mut stmt = db.prepare(sql).map_err(storage)?;
        let mut rows = stmt.query([due]).map_err(storage)?;
        let mut jobs = Vec::new();
        let mut unreadable = Vec::new();
        while let Some(row) = rows.next().map_err(storage)? {
            let id: String = row.get(0).map_err(storage)?;
            let status: String = row.get(1).map_err(storage)?;
            // A completed row has no work to recover. Isolate only a decoding
            // failure, never SQL errors, active work or inconsistent ownership.
            let raw = row.get_ref(2).map_err(storage)?;
            let parsed = raw
                .as_str()
                .map_err(storage)
                .and_then(|s| decode(s.to_owned()));
            match parsed {
                Ok(job) if job.run.id == id && job.run.status == status => jobs.push(job),
                Err(_) if due.is_none() && status == "completed" => unreadable.push(id),
                _ => return Err(storage("invalid journal")),
            }
        }
        Ok((jobs, unreadable))
    }

    pub(crate) fn save_local(&self, job: &Journal) -> Result<(), String> {
        let json = serde_json::to_string(job).map_err(storage)?;
        let n = self
            .conn
            .lock()
            .map_err(storage)?
            .execute(
                "UPDATE local_runs SET status=?1, journal=?2 WHERE id=?3",
                params![job.run.status, json, job.run.id],
            )
            .map_err(storage)?;
        if n != 1 {
            return Err("Local run not found".into());
        }
        Ok(())
    }
}
