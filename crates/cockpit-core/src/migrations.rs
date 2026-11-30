use rusqlite::{Connection, Result};

const MIGRATIONS: &[(u32, &str)] = &[
    (1, include_str!("../migrations/001_initial.sql")),
    (2, include_str!("../migrations/002_workflows.sql")),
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
        assert_eq!(db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0)).unwrap(), 2);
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
}
