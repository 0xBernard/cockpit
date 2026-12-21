use super::*;
use crate::Mode;

#[test]
fn launch_insert_cannot_outlive_the_earliest_admission_deadline_or_a_handback() {
    let db = CockpitDb::open_in_memory().unwrap();
    let ws = db.upsert_workspace("test", "/test", None, None).unwrap();
    let session = db
        .create_session(Some(&ws.id), Mode::Work, "test", None, None)
        .unwrap();
    let stage = |key, until| {
        db.stage_trigger_launch_until(key, "lease", "build", "task", r#""A""#, until)
            .unwrap()
    };
    let launch = |key| {
        db.create_workflow_run_with_meta(
            None,
            &session.id,
            &ws.id,
            "build",
            "Build",
            "{}",
            "sha",
            "task",
            None,
            Some(key),
            None,
            None,
            Some("task"),
            Some("{}"),
        )
    };
    let now = crate::store::now_unix_secs();
    stage("late", Some(now));
    stage("late", Some(now + 3600));
    stage("late", None);
    assert!(launch("late").is_err());
    assert!(db.trigger_acks("lease").unwrap().is_empty());
    assert!(db.begin_handback("lease", "late").unwrap());
    stage("late", Some(now + 3600));
    assert!(launch("late").is_err());
    db.confirm_handback("late").unwrap();
    assert!(launch("late").is_err());
    assert!(db.trigger_acks("lease").unwrap().is_empty());
    stage("on-time", Some(now + 3600));
    launch("on-time").unwrap();
    assert_eq!(db.trigger_acks("lease").unwrap()["task"], "A");
    assert!(!db.begin_handback("lease", "on-time").unwrap());
}

#[cfg(unix)]
#[tokio::test]
async fn delayed_claim_has_one_refusal_and_only_an_exact_receipt_can_reconcile_it() {
    use crate::{config::Config, BackendRegistry, TurnExecutor};
    use serde_json::json;
    use std::{
        fs,
        sync::{Arc, RwLock},
    };
    let root = std::env::temp_dir().join(format!("cockpit-cutoff-{}", new_id()));
    let wf = root.join("workflows");
    let ws = root.join("ws");
    fs::create_dir_all(wf.join("triggers")).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let db = Arc::new(CockpitDb::open_in_memory().unwrap());
    let workspace = db
        .upsert_workspace("test", ws.to_str().unwrap(), None, None)
        .unwrap();
    let runner = PipelineRunner::new(
        db.clone(),
        Arc::new(TurnExecutor::new(db.clone())),
        Arc::new(RwLock::new(Config::default_providers())),
        Arc::new(RwLock::new(BackendRegistry::new())),
        root.clone(),
        Some(wf.clone()),
    );
    fs::write(
        wf.join("build-slice.toml"),
        r#"
id="build-slice"
title="Fixture"
[[steps]]
kind="script"
id="run"
title="Run"
command="touch launched"
"#,
    )
    .unwrap();
    fs::write(wf.join("triggers/lease.toml"),format!(r#"
id="lease"
title="Test"
[trigger]
kind="script"
command='if test -n "$COCKPIT_TRIGGER_PENDING_HANDBACKS_FILE"; then cp "$COCKPIT_TRIGGER_PENDING_HANDBACKS_FILE" pending; fi; cat event'
every_minutes=1
workspace_id="{}"
provider="codex"
model="fixture"
allowed_workflows=["build-slice"]
[trigger.on_start_failure]
command='echo call >> hooks; exit 1'
"#,workspace.id)).unwrap();
    let event = ws.join("event");
    let mut claim = json!({"fire":true,"claim_v1":true,"workflow_id":"build-slice","user_goal":"never run",
        "dedupe_key":"example:00000000-0000-0000-0000-000000000022","watermark":"00000000-0000-0000-0000-000000000011",
        "payload":{"claimed":true},"poll_v1":{"contacted_upstream":true,"reason":"claimed","schedule_expires_at":"2001-01-01T00:00:00Z"}});
    fs::write(&event, claim.to_string()).unwrap();
    let refused = runner.tick_trigger("lease").await.unwrap();
    assert_eq!(refused.skipped_reasons, ["window_ended"], "{refused:?}");
    assert!(refused.error.is_some());
    let receipt = "5572e78c835070e12691ba832a1856ccc7ff459e27e2ea0c80997b6209e0a6b7";
    let challenge = sha256_hex(receipt.as_bytes());
    assert!(db
        .pending_handback_keys("lease")
        .unwrap()
        .contains_key(receipt));
    assert!(db.pending_handback_keys("other").unwrap().is_empty());
    claim["poll_v1"]["schedule_expires_at"] = Value::Null;
    fs::write(&event, claim.to_string()).unwrap();
    let retry = runner.tick_trigger("lease").await.unwrap();
    assert_eq!(retry.skipped_reasons, ["handback_pending"]);
    let hashes: Value = serde_json::from_slice(&fs::read(ws.join("pending")).unwrap()).unwrap();
    assert_eq!(hashes, json!([challenge]));
    for invalid in [
        json!({"fire":false,"handback_v1":challenge}),
        json!({"fire":true,"handback_v1":receipt}),
    ] {
        fs::write(&event, invalid.to_string()).unwrap();
        assert!(runner.tick_trigger("lease").await.unwrap().error.is_some());
        assert_eq!(db.pending_handbacks("lease").unwrap(), 1);
    }
    fs::write(
        &event,
        json!({"fire":false,"handback_v1":receipt}).to_string(),
    )
    .unwrap();
    assert!(runner.tick_trigger("lease").await.unwrap().error.is_none());
    assert_eq!(db.pending_handbacks("lease").unwrap(), 0);
    fs::write(&event, claim.to_string()).unwrap();
    let replay = runner.tick_trigger("lease").await.unwrap();
    assert_eq!(replay.skipped_reasons, ["handback_confirmed"]);
    assert!(replay.fired_run_ids.is_empty());
    assert!(db.trigger_acks("lease").unwrap().is_empty());
    assert_eq!(fs::read_to_string(ws.join("hooks")).unwrap(), "call\n");
    assert!(!ws.join("launched").exists());
    let _ = fs::remove_dir_all(root);
}
