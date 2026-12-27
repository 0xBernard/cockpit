use super::{new_id, now_iso, CockpitDb};
use crate::budget::{
    release_budget_reservation_tx, reserve_budget_capacity_tx, settle_budget_reservation_tx,
    BudgetReservationOutcome,
};
use rusqlite::{params, OptionalExtension, Result};
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq)]
pub struct AssignmentBeginOutcome {
    pub allowed: bool,
    pub reservation_id: Option<String>,
    pub warning: Option<String>,
    pub blocked_reason: Option<String>,
}

fn extract_milestone_id(payload: &str) -> Option<String> {
    let val: Value = serde_json::from_str(payload).ok()?;
    val.get("milestone_id")
        .and_then(|v| v.as_str())
        .or_else(|| val.pointer("/worker/milestone_id").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn assignment_reservation_label(driver: &str, run: &str, name: &str) -> String {
    format!("assignment:{driver}:{run}:{name}")
}

impl CockpitDb {
    pub(crate) fn with_conn<T>(
        &self,
        f: impl FnOnce(&mut rusqlite::Connection) -> Result<T>,
    ) -> Result<T> {
        let mut conn = self.conn.lock().unwrap();
        f(&mut conn)
    }

    pub fn branch(&self, parent: &str, workers: u32, tokens: u32) -> Result<String> {
        let mut db = self.conn.lock().unwrap();
        let tx = db.transaction()?;
        let id = new_id();
        let stamp = now_iso();
        if tx.execute("INSERT INTO sessions(id,workspace_id,mode,title,active_provider,active_model,reasoning_effort,status,created_at,updated_at)
 SELECT ?2,workspace_id,mode,?4||title,active_provider,active_model,reasoning_effort,'idle',?3,?3 FROM sessions WHERE id=?1 AND status='idle' AND worktree_path IS NULL",
 params![parent,id,stamp,if tokens>0{"Swarm · "}else{"Branch · "}])?!=1{return Err(rusqlite::Error::QueryReturnedNoRows)}
        tx.execute("INSERT INTO messages(id,session_id,seq,role,provider_id,model_id,content_md,stop_reason,created_at)
 SELECT lower(hex(randomblob(16))),?2,seq,role,provider_id,model_id,content_md,stop_reason,created_at FROM messages WHERE session_id=?1",params![parent,id])?;
        tx.execute("INSERT INTO board_roles(driver_id,name,provider,model,instructions) SELECT ?2,name,provider,model,instructions FROM board_roles WHERE driver_id=?1",params![parent,id])?;
        tx.execute("INSERT INTO recall_settings SELECT ?2,enabled,advisers FROM recall_settings WHERE session_id=?1",params![parent,id])?;
        tx.execute(
            "INSERT INTO branches VALUES(?1,?2,?3,?4)",
            params![id, parent, workers, tokens],
        )?;
        tx.commit()?;
        Ok(id)
    }
    pub fn limits(&self, id: &str) -> Result<(usize, u64)> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT workers,tokens FROM branches WHERE child=?1 AND tokens>0",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((16, 0)))
    }
    pub fn team_preset(&self, id: &str, name: &str, save: bool) -> Result<()> {
        if save {
            let roles =
                serde_json::to_string(&self.roles(id).map_err(|_| rusqlite::Error::InvalidQuery)?)
                    .unwrap();
            return self
                .conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO team_presets VALUES(?1,?2)",
                    params![name, roles],
                )
                .map(|_| ());
        }
        let mut db = self.conn.lock().unwrap();
        let tx = db.transaction()?;
        let roles: String = tx.query_row(
            "SELECT roles FROM team_presets WHERE name=?1",
            [name],
            |r| r.get(0),
        )?;
        tx.execute("DELETE FROM board_roles WHERE driver_id=?1", [id])?;
        tx.execute("INSERT INTO board_roles(driver_id,name,provider,model,instructions) SELECT ?1,value->>'name',value->>'provider',value->>'model',value->>'instructions' FROM json_each(?2)",params![id,roles])?;
        tx.commit()
    }
    pub fn progress(&self, id: &str) -> Result<Value> {
        let db = self.conn.lock().unwrap();
        let rows = |sql: &str| -> Result<Vec<Value>> {
            let mut query = db.prepare(sql)?;
            let rows = query.query_map([id], |r| {
                Ok(serde_json::from_str(&r.get::<_, String>(0)?).unwrap_or(Value::Null))
            })?;
            rows.collect()
        };
        Ok(json!({
        "branches":rows("SELECT json_object('id',id,'title',title,'status',status) FROM sessions WHERE id IN (SELECT child FROM branches WHERE parent=?1 UNION SELECT parent FROM branches WHERE child=?1) ORDER BY updated_at DESC")?,
        "presets":rows("SELECT json_quote(name) FROM team_presets WHERE ?1 IS NOT NULL ORDER BY name")?,
        "tasks":rows("SELECT json_object('run',run,'name',name,'status',status,'task',substr(json_extract(payload,'$.job.task'),1,500),'model',payload->>'model','used',used,'total',sum(used) OVER (PARTITION BY run),'provider',payload->>'provider','updated',updated,'limit',coalesce((SELECT tokens FROM branches WHERE child=driver),0)) FROM assignments WHERE driver=?1 ORDER BY updated DESC LIMIT 100")?,
        "changes":rows("SELECT json_object('id',id,'branch',args_json->>'branch') FROM tool_invocations WHERE session_id=?1 AND tool_name LIKE 'swarm/@%' AND args_json->>'branch' IS NOT NULL GROUP BY args_json->>'branch' ORDER BY max(started_at) DESC LIMIT 100")?
        }))
    }
    pub fn checkout(&self, id: &str, call: &str) -> Result<Value> {
        self.conn.lock().unwrap().query_row("SELECT args_json FROM tool_invocations WHERE session_id=?1 AND id=?2 AND tool_name LIKE 'swarm/@%'",params![id,call],|r|Ok(serde_json::from_str(&r.get::<_,String>(0)?).unwrap_or(Value::Null)))
    }
    pub fn recover_assignments(&self) -> Result<usize> {
        self.conn.lock().unwrap().execute(
            "UPDATE assignments SET status='interrupted' WHERE status IN ('running','stopping')",
            [],
        )
    }
    pub fn assignment(&self, id: &str, run: &str, name: &str) -> Result<(String, String)> {
        self.conn.lock().unwrap().query_row(
            "SELECT status,payload FROM assignments WHERE driver=?1 AND run=?2 AND name=?3",
            params![id, run, name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }
    pub fn begin_assignment(
        &self,
        id: &str,
        run: &str,
        name: &str,
        payload: &str,
        wake: bool,
    ) -> Result<bool> {
        let milestone_id = extract_milestone_id(payload);
        Ok(self
            .begin_assignment_with_budget(
                id,
                run,
                name,
                payload,
                wake,
                milestone_id.as_deref(),
                None,
                0,
                0.0,
            )?
            .allowed)
    }

    pub fn begin_assignment_with_budget(
        &self,
        id: &str,
        run: &str,
        name: &str,
        payload: &str,
        wake: bool,
        milestone_id: Option<&str>,
        delegation_id: Option<&str>,
        estimated_tokens: u64,
        estimated_cost_usd: f64,
    ) -> Result<AssignmentBeginOutcome> {
        let mut db = self.conn.lock().unwrap();
        let tx = db.transaction()?;
        let now = now_iso();
        let branch_allowed: bool = tx.query_row(
            "SELECT coalesce((SELECT tokens FROM branches WHERE child=?1 AND tokens>0),9223372036854775807)>coalesce(sum(used),0) FROM assignments WHERE driver=?1 AND run=?2",
            params![id, run],
            |r| r.get(0),
        )?;
        let changed = tx.execute(
            "INSERT INTO assignments(driver,run,name,payload,status,updated) VALUES(?1,?2,?3,?4,?5,?6)
 ON CONFLICT(driver,run,name) DO UPDATE SET payload=excluded.payload,status=excluded.status,updated=excluded.updated WHERE status='done' OR (?7 AND status NOT IN ('running','stopping'))",
            params![
                id,
                run,
                name,
                payload,
                if branch_allowed { "running" } else { "budget" },
                now,
                wake
            ],
        )?;
        if !branch_allowed {
            tx.commit()?;
            return Ok(AssignmentBeginOutcome {
                allowed: false,
                reservation_id: None,
                warning: None,
                blocked_reason: Some("Branch token budget exhausted".into()),
            });
        }
        if changed != 1 {
            tx.commit()?;
            return Ok(AssignmentBeginOutcome {
                allowed: false,
                reservation_id: None,
                warning: None,
                blocked_reason: None,
            });
        }

        if let Some(mid) = milestone_id {
            let label = assignment_reservation_label(id, run, name);
            match reserve_budget_capacity_tx(
                &tx,
                mid,
                delegation_id,
                &label,
                estimated_tokens,
                estimated_cost_usd,
            )? {
                BudgetReservationOutcome::Allowed {
                    reservation_id,
                    warning,
                    ..
                } => {
                    tx.commit()?;
                    return Ok(AssignmentBeginOutcome {
                        allowed: true,
                        reservation_id: Some(reservation_id),
                        warning,
                        blocked_reason: None,
                    });
                }
                BudgetReservationOutcome::Blocked { reason } => {
                    tx.execute(
                        "UPDATE assignments SET status='budget', updated=?4 WHERE driver=?1 AND run=?2 AND name=?3",
                        params![id, run, name, now_iso()],
                    )?;
                    tx.commit()?;
                    return Ok(AssignmentBeginOutcome {
                        allowed: false,
                        reservation_id: None,
                        warning: None,
                        blocked_reason: Some(reason),
                    });
                }
            }
        }

        tx.commit()?;
        Ok(AssignmentBeginOutcome {
            allowed: true,
            reservation_id: None,
            warning: None,
            blocked_reason: None,
        })
    }

    pub fn end_assignment(
        &self,
        id: &str,
        run: &str,
        name: &str,
        status: &str,
        used: u64,
    ) -> Result<usize> {
        self.end_assignment_with_budget(id, run, name, status, used, None, None, used > 0)
    }

    pub fn end_assignment_with_budget(
        &self,
        id: &str,
        run: &str,
        name: &str,
        status: &str,
        used: u64,
        reservation_id: Option<&str>,
        actual_cost_usd: Option<f64>,
        usage_available: bool,
    ) -> Result<usize> {
        self.end_assignment_with_evidence(
            id, run, name, status, used, reservation_id, actual_cost_usd, usage_available, None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn end_assignment_with_evidence(
        &self,
        id: &str,
        run: &str,
        name: &str,
        status: &str,
        used: u64,
        reservation_id: Option<&str>,
        actual_cost_usd: Option<f64>,
        usage_available: bool,
        evidence: Option<&super::AssignmentEvidence>,
    ) -> Result<usize> {
        let mut db = self.conn.lock().unwrap();
        let tx = db.transaction()?;
        let updated = tx.execute(
            "UPDATE assignments SET status=CASE WHEN status='stopping' THEN 'stopped' ELSE ?4 END,used=used+?5,updated=?6 WHERE driver=?1 AND run=?2 AND name=?3 AND (status='running' OR (status='stopping' AND ?4!='stopping'))",
            params![id, run, name, status, used, now_iso()],
        )?;
        if updated > 0 && status != "stopping" {
            // Store counts alongside this exact attempt. The existing wake
            // path replaces the saved call and clears any prior evidence.
            if let Some(evidence) = evidence {
                tx.execute(
                    "UPDATE assignments SET payload=json_set(payload,'$.evidence_v1',json(?4))
                     WHERE driver=?1 AND run=?2 AND name=?3 AND status='done'",
                    params![id, run, name, json!(evidence).to_string()],
                )?;
            }
            let release_only = matches!(status, "stopped" | "interrupted") && used == 0;
            if let Some(res_id) = reservation_id {
                if release_only {
                    release_budget_reservation_tx(&tx, res_id)?;
                } else {
                    settle_budget_reservation_tx(
                        &tx,
                        res_id,
                        Some(used),
                        actual_cost_usd,
                        usage_available,
                    )?;
                }
            } else {
                let label = assignment_reservation_label(id, run, name);
                let mut stmt = tx.prepare(
                    "SELECT id FROM budget_reservations WHERE label = ?1 AND status = 'reserved'",
                )?;
                let ids: Vec<String> = stmt
                    .query_map(params![label], |r| r.get(0))?
                    .collect::<Result<Vec<_>>>()?;
                drop(stmt);
                for res_id in ids {
                    if release_only {
                        release_budget_reservation_tx(&tx, &res_id)?;
                    } else {
                        settle_budget_reservation_tx(
                            &tx,
                            &res_id,
                            Some(used),
                            actual_cost_usd,
                            usage_available,
                        )?;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        budget::{MilestoneBudgetInput, UnavailableTelemetryPolicy},
        Mode,
    };

    #[test]
    fn assignment_budget_integration_reserves_settles_and_blocks_on_exhaustion() {
        let db = CockpitDb::open_in_memory().unwrap();
        let sess = db
            .create_session(None, Mode::Work, "Collab", Some("codex"), Some("gpt-5"))
            .unwrap();
        let ms = db
            .create_milestone(None, Some(&sess.id), "Collab budget")
            .unwrap();
        db.set_milestone_budget(
            &ms.id,
            MilestoneBudgetInput {
                max_tokens: Some(1000),
                max_cost_usd: Some(1.0),
                max_elapsed_secs: None,
                warning_threshold_pct: 80,
                stop_threshold_pct: 100,
                unavailable_telemetry_policy: UnavailableTelemetryPolicy::AllowWithWarning,
            },
        )
        .unwrap();

        let first = db
            .begin_assignment_with_budget(
                &sess.id,
                "run-1",
                "worker-a",
                "{}",
                false,
                Some(&ms.id),
                None,
                700,
                0.50,
            )
            .unwrap();
        assert!(first.allowed);
        let res_id = first.reservation_id.expect("reservation created");

        // Second concurrent assignment requesting 400 tokens would exceed 1000 -> blocked and marked 'budget'.
        let second = db
            .begin_assignment_with_budget(
                &sess.id,
                "run-1",
                "worker-b",
                "{}",
                false,
                Some(&ms.id),
                None,
                400,
                0.20,
            )
            .unwrap();
        assert!(!second.allowed);
        assert!(second.blocked_reason.is_some());
        assert_eq!(db.assignment(&sess.id, "run-1", "worker-b").unwrap().0, "budget");

        // Settle first assignment and verify reservation is no longer active.
        assert_eq!(
            db.end_assignment_with_budget(
                &sess.id,
                "run-1",
                "worker-a",
                "done",
                500,
                Some(&res_id),
                Some(0.35),
                true,
            )
            .unwrap(),
            1
        );
        let summary = db.get_milestone_budget(&ms.id).unwrap().unwrap();
        assert_eq!(summary.active_reserved_tokens, 0);
    }
}
