use rusqlite::{Connection, Result};

const MIGRATIONS: &[(u32, &str)] = &[
    (1, include_str!("../migrations/001_initial.sql")),
    (2, include_str!("../migrations/002_workflows.sql")),
    (3, include_str!("../migrations/003_daemon_gates.sql")),
    (4, include_str!("../migrations/004_workflow_primitives.sql")),
    (
        5,
        include_str!("../migrations/005_worktrees_and_workspace_env.sql"),
    ),
    (6, include_str!("../migrations/006_message_usage.sql")),
    (7, include_str!("../migrations/007_consultations.sql")),
    (8, include_str!("../migrations/008_knowledge.sql")),
    (9, include_str!("../migrations/009_collaboration.sql")),
    (10, include_str!("../migrations/010_board_artifacts.sql")),
    (11, include_str!("../migrations/011_board_plans.sql")),
    (12, include_str!("../migrations/012_local_runs.sql")),
    (13, include_str!("../migrations/013_tool_approvals.sql")),
    (
        14,
        include_str!("../migrations/014_orchestration_enhancements.sql"),
    ),
    (
        15,
        include_str!("../migrations/015_effort_and_tool_limits.sql"),
    ),
    (16, include_str!("../migrations/016_code_index.sql")),
    (17, include_str!("../migrations/017_trigger_admission.sql")),
    (18, include_str!("../migrations/018_workflow_repairs.sql")),
    (19, include_str!("../migrations/019_trigger_deadline.sql")),
    (20, include_str!("../migrations/020_parallel_worktrees.sql")),
];

/// Applies the full upgrade atomically. Application storage location is owned by Tauri / cockpitd.
pub fn migrate(connection: &mut Connection) -> Result<()> {
    connection.pragma_update(None, "journal_mode", "WAL")?;
    let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let latest = MIGRATIONS.last().map_or(0, |(v, _)| *v);
    if version > latest {
        return Err(rusqlite::Error::InvalidParameterName(format!(
            "unsupported database version {version}"
        )));
    }
    if version < latest {
        // Temporarily disable FK enforcement outside the transaction so table-rebuild migrations
        // (e.g. widening CHECK constraints in 004) follow SQLite's documented rebuild procedure,
        // then re-enable and run `PRAGMA foreign_key_check` immediately after.
        connection.pragma_update(None, "foreign_keys", false)?;
        let apply_result: Result<()> = (|| {
            // Builds from the early admission pilot used v14 for admission. Upstream
            // v14 introduced orchestration instead. Upgrade both in one commit,
            // never leaving a database with a misleading intermediate version.
            let tx =
                connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
            if current != version {
                return Err(rusqlite::Error::InvalidParameterName(
                    "database changed while opening".into(),
                ));
            }
            let table = |name: &str| {
                tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                    [name],
                    |r| r.get::<_, bool>(0),
                )
            };
            let pilot = matches!(version, 14 | 15) && table("trigger_polls")?;
            // Pre-release workflow builds numbered admission through parallel
            // worktrees 16–19, without the released code-index migration.
            let preview = (16..=19).contains(&version) && !table("code_index_turns")?;
            if pilot || preview {
                let complete:bool=tx.query_row("SELECT
                    (SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN
                    ('trigger_polls','trigger_handbacks','trigger_launch_acks','writer_holds',
                    'writer_links','local_runs_revision','trigger_launch_intents'))=7
                    AND (SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name IN
                    ('acknowledge_trigger_launch','reject_returned_attempt','discard_returned_intent',
                    'workflow_runs_revision','workflow_steps_insert_revision','workflow_steps_update_revision',
                    'local_runs_insert_revision','local_runs_update_revision','local_runs_delete_revision'))=9
                    AND EXISTS(SELECT 1 FROM pragma_table_info('workflow_runs') WHERE name='revision')",
                    [],|r|r.get(0))?;
                if !complete || table("milestones")? != preview {
                    return Err(rusqlite::Error::InvalidParameterName(
                        "ambiguous workflow admission schema".into(),
                    ));
                }
            }
            let through = if preview { version + 1 } else { version };
            for &(next, sql) in MIGRATIONS {
                let missing = (pilot && next == 14) || (preview && next == 16);
                if missing || (next > through && !(pilot && next == 17)) {
                    tx.execute_batch(sql)?;
                }
            }
            if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
                return Err(rusqlite::Error::InvalidParameterName(
                    "foreign key check failed during migration".into(),
                ));
            }
            tx.pragma_update(None, "user_version", latest)?;
            tx.commit()
        })();
        connection.pragma_update(None, "foreign_keys", true)?;
        apply_result?;
    } else {
        connection.pragma_update(None, "foreign_keys", true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_archives_existing_artifacts_with_their_author() {
        let mut db = Connection::open_in_memory().unwrap();
        for (_, sql) in MIGRATIONS.iter().take(10) {
            db.execute_batch(sql).unwrap();
        }
        db.execute_batch("INSERT INTO sessions(id,mode,title,status,created_at,updated_at) VALUES('driver','work','test','idle','now','now')").unwrap();
        db.execute_batch("INSERT INTO board_artifacts VALUES ('driver','a','Notes','original','writer',NULL,NULL,'today'); PRAGMA user_version=10;").unwrap();
        migrate(&mut db).unwrap();
        let original: (String,String) = db.query_row("SELECT body, agent FROM board_versions WHERE driver_id='driver' AND card_id='a' AND version=1", [], |r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(original, ("original".into(), "writer".into()));
    }
    #[test]
    fn migration_is_idempotent_and_preserves_null_usage() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        migrate(&mut db).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))
                .unwrap(),
            MIGRATIONS.last().unwrap().0 as i32
        );
        assert_eq!(
            db.pragma_query_value(None, "foreign_keys", |r| r.get::<_, i32>(0))
                .unwrap(),
            1
        );
        db.execute_batch("INSERT INTO sessions(id,workspace_id,mode,title,active_provider,active_model,status,created_at,updated_at) VALUES ('s',NULL,'chat','Title','agy','model','idle','now','now');
            INSERT INTO usage_events(id,session_id,provider_id,model_id,role_kind,mode,usage_source,created_at)
            VALUES('u','s','agy','model','driver','chat','unavailable','now');").unwrap();
        assert_eq!(
            db.query_row("SELECT input_tokens FROM usage_events", [], |r| r
                .get::<_, Option<u64>>(0))
                .unwrap(),
            None
        );
        assert!(db.execute("INSERT INTO messages(id,session_id,seq,role,content_md,created_at) VALUES ('m','missing',1,'user','x','now')", []).is_err());
    }
    #[test]
    fn active_binding_uniqueness_allows_invalidated_history() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        db.execute_batch("INSERT INTO sessions(id,workspace_id,mode,title,active_provider,active_model,status,created_at,updated_at) VALUES ('s',NULL,'chat','Title','agy','model','idle','now','now');
            INSERT INTO session_bindings VALUES ('a','s','agy','agy_cli','model','remote',0,NULL,'now','now',NULL);").unwrap();
        let insert = "INSERT INTO session_bindings VALUES ('b','s','agy','agy_cli','model','remote2',0,NULL,'now','now',NULL)";
        assert!(db.execute(insert, []).is_err());
        db.execute(
            "UPDATE session_bindings SET invalidated_at='later' WHERE id='a'",
            [],
        )
        .unwrap();
        db.execute(insert, []).unwrap();
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM session_bindings", [], |r| r
                .get::<_, i32>(0))
                .unwrap(),
            2
        );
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
            MIGRATIONS.last().unwrap().0 as i32
        );
        let rev: i64 = db
            .query_row(
                "SELECT gate_revision FROM workflow_step_runs WHERE id = 'st'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rev, 1);

        // Verify widened CHECK constraints accept `unknown` status and `script`/`count` kinds.
        db.execute(
            "INSERT INTO workflow_step_runs (
                id, run_id, session_id, step_idx, step_id, step_title, step_kind,
                attempt, is_escalation, status, started_at, side_effecting
             ) VALUES ('st2','r','s',1,'push','Push','script',1,0,'unknown','now',1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO trigger_states (trigger_id, dedupe_key, watermark_json, last_checked_at, last_run_id)
             VALUES ('wf','pr:1','{\"c\":1}','now','r')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn upgrades_v3_database_to_v4_preserving_runs_and_enforcing_trigger_dedupe() {
        let mut db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        db.execute_batch(MIGRATIONS[0].1).unwrap();
        db.execute_batch(MIGRATIONS[1].1).unwrap();
        db.execute_batch(MIGRATIONS[2].1).unwrap();
        db.pragma_update(None, "user_version", 3).unwrap();
        db.execute_batch(
            "INSERT INTO workspaces VALUES ('w','demo','/tmp/demo',NULL,'codex','m','now','now');
             INSERT INTO sessions VALUES ('s1','w','work','T1','codex','m','idle','now','now');
             INSERT INTO sessions VALUES ('s2','w','work','T2','codex','m','idle','now','now');
             INSERT INTO workflow_runs VALUES ('r1','s1','w','wf','WF','{}','sha','goal','plan','completed',1,'now','now','now','idem-1','high');
             INSERT INTO workflow_step_runs VALUES ('st1','r1','s1',0,'p','Plan','skill',1,0,NULL,'completed',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,'now','now',2);",
        )
        .unwrap();

        migrate(&mut db).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))
                .unwrap(),
            MIGRATIONS.last().unwrap().0 as i32
        );

        let (idem, effort): (Option<String>, Option<String>) = db
            .query_row(
                "SELECT idempotency_key, reasoning_effort FROM workflow_runs WHERE id = 'r1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(idem.as_deref(), Some("idem-1"));
        assert_eq!(effort.as_deref(), Some("high"));

        // Active trigger dedupe index blocks a second active run for the same (workflow_id, trigger_dedupe_key).
        db.execute(
            "INSERT INTO workflow_runs (
                id, session_id, workspace_id, workflow_id, workflow_title,
                definition_json, definition_sha256, user_goal, status, current_step_idx,
                created_at, updated_at, trigger_dedupe_key
             ) VALUES ('r2','s1','w','wf','WF','{}','sha','g','unknown',0,'now','now','pr:99')",
            [],
        )
        .unwrap();
        assert!(db
            .execute(
                "INSERT INTO workflow_runs (
                    id, session_id, workspace_id, workflow_id, workflow_title,
                    definition_json, definition_sha256, user_goal, status, current_step_idx,
                    created_at, updated_at, trigger_dedupe_key
                 ) VALUES ('r3','s2','w','wf','WF','{}','sha','g','running',0,'now','now','pr:99')",
                [],
            )
            .is_err());
    }

    #[test]
    fn upgrades_v4_database_to_v5_adding_worktree_and_env_columns() {
        let mut db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        for &(v, sql) in &MIGRATIONS[..4] {
            db.execute_batch(sql).unwrap();
            db.pragma_update(None, "user_version", v).unwrap();
        }
        db.execute_batch(
            "INSERT INTO workspaces VALUES ('w','demo','/tmp/demo',NULL,'codex','m','now','now');
             INSERT INTO sessions VALUES ('s1','w','work','T1','codex','m','idle','now','now');
             INSERT INTO workflow_runs (
                id, session_id, workspace_id, workflow_id, workflow_title,
                definition_json, definition_sha256, user_goal, status, current_step_idx,
                created_at, updated_at
             ) VALUES ('r1','s1','w','wf','WF','{}','sha','goal','completed',1,'now','now');",
        )
        .unwrap();

        migrate(&mut db).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))
                .unwrap(),
            MIGRATIONS.last().unwrap().0 as i32
        );

        let env_json: String = db
            .query_row("SELECT env_json FROM workspaces WHERE id = 'w'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(env_json, "{}");

        let (s_wt, r_wt): (Option<String>, Option<String>) = db
            .query_row(
                "SELECT s.worktree_path, r.worktree_path
                 FROM sessions s JOIN workflow_runs r ON r.session_id = s.id
                 WHERE s.id = 's1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(s_wt, None);
        assert_eq!(r_wt, None);

        db.execute(
            "UPDATE workflow_runs
             SET worktree_path = '/tmp/wt', worktree_branch = 'cockpit/run/wf/1',
                 worktree_base_ref = 'HEAD', worktree_cleanup = 'ttl',
                 worktree_ttl_hours = 24, worktree_status = 'active'
             WHERE id = 'r1'",
            [],
        )
        .unwrap();
    }

    #[test]
    fn upgrades_v13_database_to_v14_and_is_idempotent() {
        let mut db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        for &(v, sql) in &MIGRATIONS[..13] {
            db.execute_batch(sql).unwrap();
            db.pragma_update(None, "user_version", v).unwrap();
        }
        db.execute_batch(
            "INSERT INTO workspaces VALUES ('w','demo','/tmp/demo',NULL,'codex','m','now','now','{}');
             INSERT INTO sessions(id,workspace_id,mode,title,active_provider,active_model,status,created_at,updated_at)
             VALUES ('s1','w','work','T1','codex','m','idle','now','now');
             INSERT INTO board_roles(driver_id,name,provider,model,instructions)
             VALUES ('s1','reviewer','codex','m','Review carefully');",
        )
        .unwrap();

        migrate(&mut db).unwrap();
        // Idempotent second call must succeed cleanly.
        migrate(&mut db).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))
                .unwrap(),
            MIGRATIONS.last().unwrap().0 as i32
        );

        let (wa, pp): (String, Option<String>) = db
            .query_row(
                "SELECT workspace_access, permission_profile FROM board_roles WHERE driver_id='s1' AND name='reviewer'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(wa, "none");
        assert_eq!(pp, None);

        // Reject invalid workspace_access value via CHECK constraint.
        assert!(db
            .execute(
                "INSERT INTO board_roles(driver_id,name,provider,model,instructions,workspace_access)
                 VALUES ('s1','bad','codex','m','x','admin')",
                [],
            )
            .is_err());

        // Exercise orchestration tables and FKs.
        db.execute_batch(
            "INSERT INTO session_permission_overrides(session_id,profile_name,overrides_json,updated_at)
             VALUES ('s1','workspace_edit_supervised','{}','now');
             INSERT INTO session_continuation_policies(session_id,enabled,updated_at)
             VALUES ('s1',1,'now');
             INSERT INTO milestones(id,workspace_id,root_session_id,title,created_at,updated_at)
             VALUES ('m1','w','s1','Milestone 1','now','now');
             INSERT INTO delegations(id,milestone_id,parent_session_id,kind,role_name,stage,depth,status,created_at,updated_at)
             VALUES ('d1','m1','s1','swarm_worker','coder','worker',1,'running','now','now');
             INSERT INTO milestone_usage_entries(id,milestone_id,delegation_id,session_id,provider_id,model_id,role_name,stage,attempt_status,billing_mode,usage_available,input_tokens,output_tokens,duration_ms,created_at)
             VALUES ('u1','m1','d1','s1','codex','m','coder','worker','completed','subscription',1,100,50,1200,'now');
             INSERT INTO milestone_budgets(milestone_id,max_tokens,max_cost_usd,updated_at)
             VALUES ('m1',50000,5.0,'now');
             INSERT INTO budget_reservations(id,milestone_id,delegation_id,label,reserved_tokens,reserved_cost_usd,status,created_at,updated_at)
             VALUES ('br1','m1','d1','worker-1',1000,0.05,'reserved','now','now');
             INSERT INTO budget_extensions(id,milestone_id,requested_add_tokens,status,created_at)
             VALUES ('be1','m1',10000,'pending','now');",
        )
        .unwrap();
    }

    #[test]
    fn upgrades_v14_database_with_effort_and_index_metrics() {
        let mut db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        for &(v, sql) in &MIGRATIONS[..14] {
            db.execute_batch(sql).unwrap();
            db.pragma_update(None, "user_version", v).unwrap();
        }
        db.execute_batch(
            "INSERT INTO workspaces VALUES ('w','demo','/tmp/demo',NULL,'codex','m','now','now','{}');
             INSERT INTO sessions(id,workspace_id,mode,title,active_provider,active_model,status,created_at,updated_at)
             VALUES ('s1','w','work','T1','codex','m','idle','now','now');",
        )
        .unwrap();

        migrate(&mut db).unwrap();
        migrate(&mut db).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))
                .unwrap(),
            MIGRATIONS.last().unwrap().0 as i32
        );
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM code_index_turns", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );

        let effort: Option<String> = db
            .query_row(
                "SELECT reasoning_effort FROM sessions WHERE id = 's1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(effort, None);

        db.execute(
            "UPDATE sessions SET reasoning_effort = 'medium' WHERE id = 's1'",
            [],
        )
        .unwrap();
        let updated: Option<String> = db
            .query_row(
                "SELECT reasoning_effort FROM sessions WHERE id = 's1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(updated.as_deref(), Some("medium"));
    }
}

#[cfg(test)]
mod migration_paths {
    use super::*;
    fn fixture(version: u32, pilot: bool) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        for &(v, sql) in MIGRATIONS {
            if v <= version && !(pilot && v == 14) || pilot && v == 17 {
                db.execute_batch(sql).unwrap();
            }
        }
        db.pragma_update(None, "user_version", version).unwrap();
        db
    }
    #[test]
    fn upgrade_keeps_running_journals_and_allows_distinct_stacks_in_one_repo() {
        let mut db = fixture(19, false);
        let insert = "INSERT INTO local_runs VALUES(?1,?1,'hash','repo','running',0,'saved')";
        db.execute(insert, ["a"]).unwrap();
        assert!(db.execute(insert, ["b"]).is_err());
        migrate(&mut db).unwrap();
        db.execute(insert, ["b"]).unwrap();
        assert_eq!(
            db.query_row("SELECT journal FROM local_runs WHERE id='a'", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "saved"
        );
    }

    #[test]
    fn released_v16_keeps_index_measurements_and_gains_trigger_admission() {
        let mut db = fixture(16, false);
        db.execute_batch(
            "INSERT INTO sessions(id,mode,title,status,created_at,updated_at)
                VALUES('s','work','test','idle','now','now');
             INSERT INTO messages(id,session_id,seq,role,content_md,created_at)
                VALUES('m','s',1,'user','test','now');
             INSERT INTO code_index_turns VALUES('m','ready',10,20,30);",
        )
        .unwrap();
        assert!(db.prepare("SELECT * FROM trigger_launch_intents").is_err());
        migrate(&mut db).unwrap();
        migrate(&mut db).unwrap();
        db.prepare("SELECT expires_unix FROM trigger_launch_intents")
            .unwrap();
        let tokens: i64 = db
            .query_row(
                "SELECT context_tokens FROM code_index_turns WHERE message_id='m'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tokens, 10);
    }

    #[test]
    fn workflow_preview_versions_gain_code_index_without_replaying_admission() {
        for version in 16..=19 {
            let mut db = fixture(version + 1, false);
            db.execute_batch(
                "DROP TABLE code_index_turns;
                 INSERT INTO trigger_handbacks VALUES('pending','a','now',NULL);",
            )
            .unwrap();
            db.pragma_update(None, "user_version", version).unwrap();
            migrate(&mut db).unwrap();
            db.prepare("SELECT * FROM code_index_turns").unwrap();
            db.prepare("SELECT expires_unix FROM trigger_launch_intents")
                .unwrap();
            assert!(db
                .prepare("SELECT 1 FROM trigger_handbacks WHERE idempotency_key='pending'")
                .unwrap()
                .exists([])
                .unwrap());
        }
    }

    #[test]
    fn both_v14_histories_keep_data_and_gain_all_tables() {
        for (v, pilot) in [
            (9, false),
            (14, false),
            (15, false),
            (16, false),
            (17, false),
            (18, false),
            (19, false),
            (14, true),
            (15, true),
        ] {
            let mut db = fixture(v, pilot);
            if pilot {
                db.execute(
                    "INSERT INTO trigger_handbacks VALUES('return-1','a','now',NULL)",
                    [],
                )
                .unwrap();
            }
            for _ in 0..2 {
                migrate(&mut db).unwrap();
                for sql in [
                    "SELECT revision FROM workflow_runs",
                    "SELECT workspace_access FROM board_roles",
                    "SELECT reasoning_effort FROM sessions",
                    "SELECT * FROM milestones",
                    "SELECT * FROM code_index_turns",
                    "SELECT * FROM delegations",
                    "SELECT * FROM trigger_launch_acks",
                    "SELECT * FROM writer_holds",
                    "SELECT failed_step FROM workflow_auto_repairs",
                    "SELECT expires_unix FROM trigger_launch_intents",
                ] {
                    db.prepare(sql).unwrap();
                }
                assert!(!db
                    .prepare("PRAGMA foreign_key_check")
                    .unwrap()
                    .exists([])
                    .unwrap());
                if pilot {
                    assert_eq!(db.query_row("SELECT count(*) FROM trigger_handbacks WHERE idempotency_key='return-1'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
                }
            }
        }
    }
    #[test]
    fn unknown_partial_admission_schema_is_not_blessed() {
        let mut db = fixture(14, true);
        db.execute_batch("DROP TRIGGER reject_returned_attempt;")
            .unwrap();
        assert!(migrate(&mut db).is_err());
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))
                .unwrap(),
            14
        );
        assert!(db.prepare("SELECT * FROM milestones").is_err());
        assert!(db
            .pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))
            .unwrap());
    }
}
