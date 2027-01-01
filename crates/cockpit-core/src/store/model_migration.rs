//! Editable defaults can move to Codex. Provider session IDs, frozen definitions,
//! approvals and history belong to their original providers and must never move.
use super::{now_iso, CockpitDb};
use crate::{config::Config, model_policy};
use rusqlite::{params, Result};
use serde_json::Value;

pub(super) fn validate_choice(provider: Option<&str>, model: Option<&str>) -> Result<()> {
    model_policy::validate_selection(provider.unwrap_or_default(), model.unwrap_or_default())
        .map_err(|_| rusqlite::Error::InvalidQuery)
}

fn retired_binding(row: &rusqlite::Row<'_>) -> Result<bool> {
    Ok(
        model_policy::retired_provider(&row.get::<_, String>("provider_id")?)
            || model_policy::retired_provider(&row.get::<_, String>("transport_kind")?)
            || model_policy::retired_model(&row.get::<_, String>("model_id")?),
    )
}

impl CockpitDb {
    /// Check even invalidated rows. A caller supplying an opaque ID directly
    /// must not be able to reattach a retired session under another model.
    pub fn validate_provider_session(&self, remote_id: &str) -> std::result::Result<(), String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT provider_id, transport_kind, model_id FROM session_bindings WHERE provider_session_id=?1
             UNION ALL
             SELECT COALESCE(m.provider_id,''), '', COALESCE(m.model_id,'')
             FROM workflow_step_runs AS s JOIN messages AS m ON m.id=s.assistant_message_id
             WHERE s.provider_session_id=?1
             UNION ALL
             SELECT COALESCE(target_provider,''), '', COALESCE(target_model,'') FROM tool_invocations
             WHERE target_provider_session_id=?1"
        ).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([remote_id], retired_binding)
            .map_err(|e| e.to_string())?;
        for row in rows {
            if row.map_err(|e| e.to_string())? {
                return Err("model_policy: session belongs to a retired provider or model. Start a fresh session.".into());
            }
        }
        Ok(())
    }

    /// Run under the daemon's startup lock. If Codex is unavailable, leave
    /// the rejected choice visible and blocked until it can be repaired.
    pub fn retire_legacy_routes(&self, config: &Config) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut count = 0;
        let now = now_iso();
        {
            let mut stmt = tx.prepare(
                "SELECT id, provider_id, transport_kind, model_id
                FROM session_bindings WHERE invalidated_at IS NULL",
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, retired_binding(r)?)))?
                .collect::<Result<Vec<_>>>()?;
            for (id, retired) in rows {
                if retired {
                    count += tx.execute("UPDATE session_bindings SET invalidated_at = ?1 WHERE id = ?2 AND invalidated_at IS NULL", params![now,id])?;
                }
            }
        }
        let replacement = config
            .providers
            .get("codex")
            .filter(|p| p.enabled && model_policy::validate_provider("codex", p).is_ok())
            .and_then(|p| p.tiers.resolve("medium"));
        if let Some(model) = replacement {
            // Only constant schema names are interpolated here.
            for (table, provider_col, model_col) in [
                ("workspaces", "default_provider", "default_model"),
                ("sessions", "active_provider", "active_model"),
                ("board_roles", "provider", "model"),
            ] {
                let mut stmt = tx.prepare(&format!(
                    "SELECT rowid, {provider_col}, {model_col} FROM {table}"
                ))?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, Option<String>>(2)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>>>()?;
                for (id, provider, old_model) in rows {
                    if validate_choice(provider.as_deref(), old_model.as_deref()).is_err() {
                        count += tx.execute(&format!("UPDATE {table} SET {provider_col}='codex', {model_col}=?1 WHERE rowid=?2"),params![model,id])?;
                    }
                }
            }
            let mut stmt = tx.prepare("SELECT name, roles FROM team_presets")?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<Result<Vec<_>>>()?;
            for (name, json) in rows {
                let Ok(mut roles) = serde_json::from_str::<Vec<Value>>(&json) else {
                    continue;
                };
                let mut changed = false;
                for role in &mut roles {
                    if validate_choice(role["provider"].as_str(), role["model"].as_str()).is_err() {
                        role["provider"] = "codex".into();
                        role["model"] = model.into();
                        changed = true;
                    }
                }
                if changed {
                    count += tx.execute(
                        "UPDATE team_presets SET roles=?1 WHERE name=?2",
                        params![Value::Array(roles).to_string(), name],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mode;

    #[test]
    fn migration_is_idempotent_and_never_reassigns_remote_ids() {
        let db = CockpitDb::open_in_memory().unwrap();
        db.upsert_workspace("project", "/project", None, None)
            .unwrap();
        db.create_session_with_id(Some("s"), None, Mode::Chat, "legacy", None, None)
            .unwrap();
        db.exec_batch_for_test(r#"
            UPDATE workspaces SET default_provider='claude-work';
            UPDATE sessions SET active_provider='gemini',active_model='claude-opus-5-5';
            INSERT INTO board_roles(driver_id,name,provider,model,instructions) VALUES('s','review','opencode','go/sonnet','preserve me');
            INSERT INTO team_presets VALUES('team','[{"name":"review","provider":"anthropic","model":"haiku","instructions":"preserve me"}]');
            INSERT INTO session_bindings (id,session_id,provider_id,transport_kind,model_id,provider_session_id,created_at,last_used_at)
                VALUES ('a','s','custom','claude_cli','old','remote1','',''),
                       ('b','s','gemini','agy_acp','claude-sonnet-5-5','remote2','',''),
                       ('c','s','gemini','agy_acp','gemini-4','remote3','','');
        "#).unwrap();
        let mut config = Config::default_providers();
        let codex = config.providers.get_mut("codex").unwrap();
        codex.tiers.medium = Some("host-model".into());
        codex.enabled = false;
        assert_eq!(db.retire_legacy_routes(&config).unwrap(), 2);
        config.providers.get_mut("codex").unwrap().enabled = true;
        assert_eq!(db.retire_legacy_routes(&config).unwrap(), 4);
        assert_eq!(db.retire_legacy_routes(&config).unwrap(), 0);
        assert!(db.validate_provider_session("remote1").is_err());
        assert!(db.validate_provider_session("remote2").is_err());
        db.validate_provider_session("remote3").unwrap();
        assert!(db
            .upsert_session_binding("s", "codex", "codex_cli", "host-model", "remote1", 0)
            .is_err());
        let conn = db.conn.lock().unwrap();
        for query in [
            "SELECT active_provider='codex' AND active_model='host-model' FROM sessions",
            "SELECT default_provider='codex' AND default_model='host-model' FROM workspaces",
            "SELECT provider='codex' AND model='host-model' AND instructions='preserve me' FROM board_roles",
            "SELECT json_extract(roles,'$[0].model')='host-model' AND json_extract(roles,'$[0].instructions')='preserve me' FROM team_presets",
            "SELECT COUNT(*)=2 FROM session_bindings WHERE invalidated_at IS NOT NULL AND provider_id!='codex'",
        ] {
            assert!(conn.query_row(query,[],|r|r.get::<_,bool>(0)).unwrap(),"{query}");
        }
    }
}
