//! Reserve checkouts, output branches and shared resources atomically. A single
//! stack owns its children's holds. Only the internal launcher can inherit.
use super::*;
use std::sync::Arc;

pub(crate) struct PendingWriter {
    pub run: String,
    pub workspace: String,
    pub definition: String,
    pub worktree: Option<String>,
    pub key: Option<String>,
}

pub(crate) struct WriterHold {
    db: Arc<CockpitDb>,
    generation: String,
}

impl Drop for WriterHold {
    fn drop(&mut self) {
        if let Ok(conn) = self.db.conn.lock() {
            if conn
                .execute(
                    "DELETE FROM writer_holds WHERE generation=?1",
                    [&self.generation],
                )
                .is_err()
            {
                eprintln!("Writer hold could not be released. Check Cockpit storage.");
            }
        }
    }
}

impl CockpitDb {
    pub(crate) fn reserve_writer(
        self: &Arc<Self>,
        resources: &[String],
        run_id: Option<&str>,
        stack: Option<&str>,
    ) -> SqlResult<Option<WriterHold>> {
        let generation = new_id();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let prior: Option<String> = tx
            .query_row(
                "SELECT owner FROM writer_links WHERE run_id=?1 LIMIT 1",
                [run_id],
                |row| row.get(0),
            )
            .optional()?;
        let owner = prior.unwrap_or_else(|| match stack {
            Some(id) => format!("stack:{id}"),
            None => format!(
                "workflow:{}",
                run_id.expect("standalone writer has a run id")
            ),
        });
        for resource in resources {
            let busy:bool=tx.query_row(
              "SELECT EXISTS(SELECT 1 FROM writer_holds WHERE resource=?1 AND owner<>?2)
                OR EXISTS(SELECT 1 FROM writer_links l JOIN workflow_runs r ON r.id=l.run_id
                  WHERE l.resource=?1 AND l.owner<>?2 AND r.status IN ('running','awaiting_decision','unknown'))",
              params![resource,owner],|row|row.get(0))?;
            if busy {
                return Ok(None);
            }
            tx.execute(
                "INSERT INTO writer_holds(resource,generation,owner) VALUES(?1,?2,?3)",
                params![resource, generation, owner],
            )?;
            if let Some(id) = run_id {
                tx.execute(
                    "INSERT OR IGNORE INTO writer_links(resource,run_id,owner) VALUES(?1,?2,?3)",
                    params![resource, id, owner],
                )?;
            }
        }
        // The parent owns publication even after the child finishes. Keep
        // its checkout held through Git handoff, and persist the parent's
        // branch reservations on the child for parked gates and unknown runs.
        if let Some(run) = run_id.filter(|_| owner.starts_with("stack:")) {
            tx.execute(
                "INSERT OR IGNORE INTO writer_links(resource,run_id,owner)
                 SELECT resource,?1,owner FROM writer_holds WHERE owner=?2 AND resource LIKE 'branch:%'",
                params![run, owner],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO writer_holds(resource,generation,owner)
                 SELECT c.resource,p.generation,c.owner FROM writer_holds c JOIN writer_holds p ON p.owner=c.owner
                 WHERE c.generation=?1 AND c.resource LIKE 'checkout:%' AND p.resource LIKE 'branch:%'",
                [&generation],
            )?;
        }
        tx.commit()?;
        Ok(Some(WriterHold {
            db: self.clone(),
            generation,
        }))
    }
}

impl CockpitDb {
    // Migration and configuration reload: reconstruct exclusions without
    // loading transcripts or issuing any work, even for pre-migration gates.
    pub(crate) fn writer_candidates(&self) -> SqlResult<Vec<PendingWriter>> {
        let conn = self.conn.lock().unwrap();
        let mut query = conn.prepare(
            "SELECT r.id,r.workspace_id,r.definition_json,coalesce(r.worktree_path,s.worktree_path),
                    r.idempotency_key FROM workflow_runs r LEFT JOIN sessions s ON s.id=r.session_id
             WHERE r.status IN ('awaiting_decision','unknown')",
        )?;
        let rows = query.query_map([], |row| {
            Ok(PendingWriter {
                run: row.get(0)?,
                workspace: row.get(1)?,
                definition: row.get(2)?,
                worktree: row.get(3)?,
                key: row.get(4)?,
            })
        })?;
        rows.collect()
    }

    pub(crate) fn restore_writer(&self, run: &str, resources: &[String]) -> SqlResult<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let owner: String = tx.query_row(
            "SELECT coalesce(
                 (SELECT owner FROM writer_links WHERE run_id=?1 LIMIT 1),
                 (SELECT 'stack:'||s.id FROM local_runs s JOIN workflow_runs r ON r.id=?1
                    WHERE r.idempotency_key GLOB 'local-stack:write:'||s.id||':[0-9]*' LIMIT 1),
                 'workflow:'||?1)",
            [run],
            |row| row.get(0),
        )?;
        for resource in resources {
            tx.execute(
                "INSERT OR IGNORE INTO writer_links(resource,run_id,owner) VALUES(?1,?2,?3)",
                params![resource, run, owner],
            )?;
        }
        tx.commit()
    }
}

impl CockpitDb {
    /// A slow ownership check may span another resume, failure or decision.
    /// Acquire the exact observed checkpoint once, including for the same
    /// writer. Never rewind a newer run or consume a new human decision.
    pub(crate) fn claim_workflow_resume(&self, run: &WorkflowRunRecord) -> SqlResult<bool> {
        let db = self.conn.lock().unwrap();
        Ok(db.execute(
            "UPDATE workflow_runs SET status='running', updated_at=?5
             WHERE id=?1 AND revision=?2 AND current_step_idx=?3 AND status=?4
               AND status IN ('interrupted','unknown')
               AND NOT EXISTS (
                 SELECT 1 FROM workflow_runs other WHERE other.id<>?1
                   AND other.session_id=workflow_runs.session_id
                   AND other.status IN ('running','awaiting_decision','unknown')
               )",
            params![
                run.id,
                run.revision,
                run.current_step_idx,
                run.status,
                now_iso()
            ],
        )? == 1)
    }

    /// The failure identity, current run and remaining allowance are checked
    /// in the same write. No read/count race, including on duplicate callbacks.
    pub(crate) fn claim_auto_repair(&self, run: &str, step: &str, limit: u32) -> SqlResult<bool> {
        let db = self.conn.lock().unwrap();
        Ok(db.execute(
            "INSERT INTO workflow_auto_repairs(failed_step,run_id,reserved_at)
             SELECT s.id,s.run_id,?4 FROM workflow_step_runs s
             JOIN workflow_runs r ON r.id=s.run_id
             WHERE s.id=?2 AND s.run_id=?1 AND s.status='failed'
                AND s.is_escalation=0 AND s.step_kind IN ('check','count','skill')
                AND r.status='running'
                AND (SELECT COUNT(*) FROM workflow_auto_repairs WHERE run_id=?1) < ?3
             ON CONFLICT(failed_step) DO NOTHING",
            params![run, step, limit, now_iso()],
        )? == 1)
    }
}
