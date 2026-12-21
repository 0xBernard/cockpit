use super::CockpitDb;
use rusqlite::params_from_iter;
use serde::{Deserialize, Serialize};

/// A projection of the run table. Keep prompts, step outputs, paths and the
/// rest of the trigger payload behind the authenticated single-run endpoint.
#[derive(Clone, Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub session_id: String,
    pub workspace_id: String,
    pub workflow_id: String,
    pub workflow_title: String,
    pub status: String,
    pub current_step_idx: usize,
    pub current_step_id: Option<String>,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub trigger_dedupe_key: Option<String>,
    pub attempt_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RunSummaryPage {
    pub runs: Vec<RunSummary>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSummaryQuery {
    pub active: Option<bool>,
    pub workspace_id: Option<String>,
    pub workflow_id: Option<String>,
    pub dedupe_key: Option<String>,
    pub attempt_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug)]
pub enum RunSummaryError {
    Invalid(&'static str),
    Ambiguous,
    Storage(rusqlite::Error),
}

impl From<rusqlite::Error> for RunSummaryError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Storage(e)
    }
}

impl CockpitDb {
    pub fn run_summaries(
        &self,
        query: &RunSummaryQuery,
    ) -> Result<RunSummaryPage, RunSummaryError> {
        use RunSummaryError::Invalid;
        let exact = query.attempt_id.is_some() || query.idempotency_key.is_some();
        if query.attempt_id.is_some() && query.dedupe_key.is_none() {
            return Err(Invalid("attempt_id requires dedupe_key"));
        }
        // Never let filters or a page boundary hide a second matching run.
        if (exact
            && (query.active.is_some()
                || query.workspace_id.is_some()
                || query.workflow_id.is_some()
                || query.cursor.is_some()
                || query.limit.is_some()))
            || (query.idempotency_key.is_some() && query.dedupe_key.is_some())
        {
            return Err(Invalid(
                "Exact lookups cannot be combined with other filters or pagination",
            ));
        }
        let limit = if exact { 1 } else { query.limit.unwrap_or(50) };
        if !(1..=100).contains(&limit) {
            return Err(Invalid("limit must be between 1 and 100"));
        }
        let mut sql = String::from(
            "SELECT id, session_id, workspace_id, workflow_id, workflow_title, status,
                    current_step_idx, revision, created_at, updated_at, completed_at,
                    trigger_dedupe_key,
                    CASE WHEN json_valid(trigger_payload_json) THEN
                        CASE WHEN json_type(trigger_payload_json, '$.run_id') = 'text'
                        THEN json_extract(trigger_payload_json, '$.run_id') END
                    END AS attempt_id,
                    (SELECT step_id FROM workflow_step_runs
                     WHERE run_id = r.id AND step_idx = r.current_step_idx
                     ORDER BY started_at DESC, id DESC LIMIT 1)
             FROM workflow_runs AS r WHERE 1",
        );
        let mut args = Vec::new();
        for (column, value) in [
            ("workspace_id", &query.workspace_id),
            ("workflow_id", &query.workflow_id),
            ("trigger_dedupe_key", &query.dedupe_key),
            ("attempt_id", &query.attempt_id),
            ("idempotency_key", &query.idempotency_key),
        ] {
            if let Some(value) = value {
                if value.trim().is_empty() {
                    return Err(Invalid("Empty filter"));
                }
                sql.push_str(&format!(" AND {column} = ?"));
                args.push(value.clone());
            }
        }
        if query.active == Some(true) {
            sql.push_str(" AND status IN ('running','awaiting_decision','interrupted','unknown')");
        }
        if let Some(cursor) = &query.cursor {
            let parts: Vec<_> = cursor.splitn(3, '|').collect();
            if parts.len() != 3 || parts.iter().any(|v| v.is_empty()) {
                return Err(Invalid("Invalid cursor"));
            }
            sql.push_str(" AND (updated_at, created_at, id) < (?, ?, ?)");
            args.extend(parts.into_iter().map(String::from));
        }
        sql.push_str(" ORDER BY updated_at DESC, created_at DESC, id DESC LIMIT ?");
        args.push((limit + 1).to_string());
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut runs = stmt
            .query_map(params_from_iter(args), |row| {
                Ok(RunSummary {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    workspace_id: row.get(2)?,
                    workflow_id: row.get(3)?,
                    workflow_title: row.get(4)?,
                    status: row.get(5)?,
                    current_step_idx: row.get(6)?,
                    revision: row.get(7)?,
                    created_at: row.get(8)?,
                    updated_at: row.get(9)?,
                    completed_at: row.get(10)?,
                    trigger_dedupe_key: row.get(11)?,
                    attempt_id: row.get(12)?,
                    current_step_id: row.get(13)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let next_cursor = if runs.len() > limit {
            if exact {
                return Err(RunSummaryError::Ambiguous);
            }
            runs.pop();
            let last = &runs[limit - 1];
            Some(format!(
                "{}|{}|{}",
                last.updated_at, last.created_at, last.id
            ))
        } else {
            None
        };
        Ok(RunSummaryPage { runs, next_cursor })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_history_uses_small_stable_pages_and_exact_attempts() {
        let db = CockpitDb::open_in_memory().unwrap();
        db.exec_batch_for_test(r#"
            INSERT INTO workspaces(id,name,root_path,created_at) VALUES('w','test','/secret','t');
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<1000)
            INSERT INTO sessions(id,workspace_id,mode,title,status,created_at,updated_at)
                SELECT printf('%04d',i),'w','work','private goal','idle','t','t' FROM n;
            INSERT INTO workflow_runs(id,session_id,workspace_id,workflow_id,workflow_title,
                definition_json,definition_sha256,user_goal,status,created_at,updated_at,
                trigger_dedupe_key,trigger_payload_json,idempotency_key)
                SELECT id,id,'w','build','Build',printf('%4096s','private definition'),'hash',
                title,CASE WHEN id<='0200' THEN 'running' ELSE 'completed' END,'t','t',
                CASE WHEN id>'0200' THEN 'example:item' END,
                CASE WHEN id='0999' THEN 'malformed' ELSE json_object('run_id',id,'secret','private') END,
                'idem:'||id FROM sessions;
            WITH RECURSIVE steps(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM steps WHERE i<7)
            INSERT INTO workflow_step_runs(id,run_id,session_id,step_idx,step_id,step_title,
                step_kind,status,check_output,started_at)
                SELECT id||':'||i,id,id,i,'stage-'||i,'test','check','completed',
                    printf('%1024s','private check'),'t' FROM workflow_runs CROSS JOIN steps;
        "#).unwrap();
        let mut q = RunSummaryQuery {
            active: Some(true),
            limit: Some(100),
            ..Default::default()
        };
        let first = db.run_summaries(&q).unwrap();
        let json = serde_json::to_string(&first).unwrap();
        assert!(json.len() < 128 * 1024 && !json.contains("private"));
        assert_eq!(first.runs.len(), 100);
        assert_eq!(first.runs[0].current_step_id.as_deref(), Some("stage-0"));
        assert_eq!(first.runs[0].id, "0200");
        q.cursor = first.next_cursor;
        let second = db.run_summaries(&q).unwrap();
        assert_eq!(second.runs[0].id, "0100");
        assert!(second.next_cursor.is_none());
        let lookup = RunSummaryQuery {
            idempotency_key: Some("idem:0999".into()),
            ..Default::default()
        };
        let row = db.run_summaries(&lookup).unwrap().runs.remove(0);
        assert_eq!(row.id, "0999");
        assert!(row.attempt_id.is_none());
        let mut q = RunSummaryQuery {
            dedupe_key: Some("example:item".into()),
            attempt_id: Some("0998".into()),
            ..Default::default()
        };
        assert_eq!(db.run_summaries(&q).unwrap().runs[0].id, "0998");
        db.exec_batch_for_test(
            r#"UPDATE workflow_runs SET trigger_payload_json='{"run_id":"0998"}' WHERE id='0999'"#,
        )
        .unwrap();
        assert!(matches!(
            db.run_summaries(&q),
            Err(RunSummaryError::Ambiguous)
        ));
        q.limit = Some(1);
        assert!(matches!(
            db.run_summaries(&q),
            Err(RunSummaryError::Invalid(_))
        ));
    }
}
