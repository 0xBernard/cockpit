use super::{new_id, now_iso, CockpitDb};
use rusqlite::{params, OptionalExtension, Result};
use serde_json::{json, Value};

impl CockpitDb {
    pub fn branch(&self, parent: &str, workers: u32, tokens: u32) -> Result<String> {
        let mut db = self.conn.lock().unwrap();
        let tx = db.transaction()?;
        let id = new_id();
        let stamp = now_iso();
        if tx.execute("INSERT INTO sessions(id,workspace_id,mode,title,active_provider,active_model,status,created_at,updated_at)
 SELECT ?2,workspace_id,mode,?4||title,active_provider,active_model,'idle',?3,?3 FROM sessions WHERE id=?1 AND status='idle' AND worktree_path IS NULL",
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
        let mut db = self.conn.lock().unwrap();
        let tx = db.transaction()?;
        let allowed:bool=tx.query_row("SELECT coalesce((SELECT tokens FROM branches WHERE child=?1 AND tokens>0),9223372036854775807)>coalesce(sum(used),0) FROM assignments WHERE driver=?1 AND run=?2",params![id,run],|r|r.get(0))?;
        let changed=tx.execute("INSERT INTO assignments(driver,run,name,payload,status,updated) VALUES(?1,?2,?3,?4,?5,?6)
 ON CONFLICT(driver,run,name) DO UPDATE SET payload=excluded.payload,status=excluded.status,updated=excluded.updated WHERE status='done' OR (?7 AND status NOT IN ('running','stopping'))",
 params![id,run,name,payload,if allowed{"running"}else{"budget"},now_iso(),wake])?;
        tx.commit()?;
        Ok(allowed && changed == 1)
    }
    pub fn end_assignment(
        &self,
        id: &str,
        run: &str,
        name: &str,
        status: &str,
        used: u64,
    ) -> Result<usize> {
        self.conn.lock().unwrap().execute("UPDATE assignments SET status=CASE WHEN status='stopping' THEN 'stopped' ELSE ?4 END,used=used+?5,updated=?6 WHERE driver=?1 AND run=?2 AND name=?3 AND (status='running' OR (status='stopping' AND ?4!='stopping'))",params![id,run,name,status,used,now_iso()])
    }
}
