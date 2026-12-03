use rusqlite::{Connection, Result};

const MIGRATIONS: &[(u32, &str)] = &[
    (1, include_str!("../migrations/001_initial.sql")),
    (2, include_str!("../migrations/002_workflows.sql")),
    (3, include_str!("../migrations/003_daemon_gates.sql")),
];

/// Applies each version atomically. Application storage location is owned by Tauri.
pub fn migrate(connection: &mut Connection) -> Result<()> {
    connection.pragma_update(None, "foreign_keys", true)?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > MIGRATIONS.last().map_or(0, |(version, _)| *version) {
        return Err(rusqlite::Error::InvalidParameterName(format!("unsupported database version {version}")));
    }
    for &(next_version, sql) in MIGRATIONS.iter().filter(|(next, _)| *next > version) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(sql)?;
        transaction.pragma_update(None, "user_version", next_version)?;
        transaction.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_is_idempotent_and_preserves_null_usage() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        migrate(&mut db).unwrap();
        assert_eq!(db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0)).unwrap(), 3);
        assert_eq!(db.pragma_query_value(None, "foreign_keys", |r| r.get::<_, i32>(0)).unwrap(), 1);
        db.execute_batch("INSERT INTO sessions VALUES ('s',NULL,'chat','Title','agy','model','idle','now','now');
            INSERT INTO usage_events(id,session_id,provider_id,model_id,role_kind,mode,usage_source,created_at)
            VALUES('u','s','agy','model','driver','chat','unavailable','now');").unwrap();
        assert_eq!(db.query_row("SELECT input_tokens FROM usage_events", [], |r| r.get::<_, Option<u64>>(0)).unwrap(), None);
        assert!(db.execute("INSERT INTO messages(id,session_id,seq,role,content_md,created_at) VALUES ('m','missing',1,'user','x','now')", []).is_err());
    }
    #[test]
    fn active_binding_uniqueness_allows_invalidated_history() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        db.execute_batch("INSERT INTO sessions VALUES ('s',NULL,'chat','Title','agy','model','idle','now','now');
            INSERT INTO session_bindings VALUES ('a','s','agy','agy_cli','model','remote',0,NULL,'now','now',NULL);").unwrap();
        let insert = "INSERT INTO session_bindings VALUES ('b','s','agy','agy_cli','model','remote2',0,NULL,'now','now',NULL)";
        assert!(db.execute(insert, []).is_err());
        db.execute("UPDATE session_bindings SET invalidated_at='later' WHERE id='a'", []).unwrap();
        db.execute(insert, []).unwrap();
        assert_eq!(db.query_row("SELECT COUNT(*) FROM session_bindings", [], |r| r.get::<_, i32>(0)).unwrap(), 2);
    }

    #[test]
    fn upgrades_v2_database_to_v3_preserving_runs_with_gate_revision_default() {
        let mut db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        db.execute_batch(MIGRATIONS[0].1).unwrap();
        db.execute_batch(MIGRATIONS[1].1).unwrap();
        db.pragma_update(None, "user_version", 2).unwrap();
        db.execute_batch(
            "INSERT INTO workspaces VALUES ('w','demo','/tmp/demo',NULL,'codex','m','now','now');
             INSERT INTO sessions VALUES ('s','w','work','T','codex','m','idle','now','now');
             INSERT INTO workflow_runs VALUES ('r','s','w','wf','WF','{}','sha','goal',NULL,'awaiting_decision',0,'now','now',NULL);
             INSERT INTO workflow_step_runs VALUES ('st','r','s',0,'g','Gate','gate',1,0,'p','awaiting_decision',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,'now',NULL);",
        )
        .unwrap();

        migrate(&mut db).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))
                .unwrap(),
            3
        );
        let rev: i64 = db
            .query_row(
                "SELECT gate_revision FROM workflow_step_runs WHERE id = 'st'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rev, 1);
    }
}
