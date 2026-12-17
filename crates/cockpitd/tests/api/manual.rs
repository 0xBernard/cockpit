use super::*;

#[tokio::test]
async fn manual_acp_board_and_scoped_approvals() {
    let dir = TempDir::new("manual-acp");
    let peer = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/api/manual-acp.cjs");
    let command = format!(
        "node \"{}\" \"{}\"",
        peer.display(),
        env!("CARGO_BIN_EXE_cockpitd")
    );
    #[cfg(windows)]
    let script = dir.path().join("peer.cmd");
    #[cfg(windows)]
    fs::write(&script, format!("@echo off\r\n{command}\r\n")).unwrap();
    #[cfg(unix)]
    let script = dir.path().join("peer");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(&script, format!("#!/bin/sh\nexec {command}\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let daemon = spawn_test_daemon(dir.path(), vec![]).await;
    daemon.state.registry.write().unwrap().register(Arc::new(
        cockpit_core::adapters::agy_acp::AgyAcpAdapter::new("gemini".into(), script, None),
    ));
    let db = &daemon.state.db;
    let ws = db
        .upsert_workspace("repo", dir.path().to_str().unwrap(), None, None)
        .unwrap();
    let chat = || {
        db.create_session(Some(&ws.id), cockpit_core::Mode::Work, "test", None, None)
            .unwrap()
            .id
    };
    let a = chat();
    let b = chat();
    let client = reqwest::Client::new();
    let post = |sid: &str, path: &str, body: Value| {
        client
            .post(format!("{}/api/sessions/{sid}/{path}", daemon.base_url))
            .bearer_auth(&daemon.token)
            .json(&body)
            .send()
    };
    let send = |sid: &str, text: &str| {
        post(
            sid,
            "turns",
            json!({"provider_id":"gemini","model_id":"test","mode":"work","approval_policy":"manual","user_text":text}),
        )
    };
    let pending = |sid: String| {
        let client = &client;
        let daemon = &daemon;
        tokio::time::timeout(Duration::from_secs(75), async move {
            loop {
                if daemon.state.turns.active_turn_id(&sid).is_none() {
                    panic!(
                        "Turn ended before approval: {:?}",
                        daemon
                            .state
                            .db
                            .get_session(&sid)
                            .unwrap()
                            .unwrap()
                            .messages
                            .last()
                    );
                }
                let list: Vec<Value> = client
                    .get(format!("{}/api/tool-approvals", daemon.base_url))
                    .bearer_auth(&daemon.token)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if let Some(p) = list.iter().find(|p| p["session_id"] == sid) {
                    assert_eq!(p["action"]["kind"], "execute");
                    assert_eq!(p["can_remember"], true);
                    return format!("tool-approvals/{}", p["id"].as_str().unwrap());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    };
    let done = |sid: String| {
        let daemon = &daemon;
        tokio::time::timeout(Duration::from_secs(5), async move {
            while daemon.state.turns.active_turn_id(&sid).is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            db.get_session(&sid)
                .unwrap()
                .unwrap()
                .messages
                .last()
                .unwrap()
                .content_md
                .clone()
        })
    };

    post(&a,"board",json!({"action":"role","role":{"name":"QA","provider":"stub","model":"stub-model","instructions":"Verify."}})).await.unwrap().error_for_status().unwrap();
    post(&a, "board", json!({"action":"acp_roles","enabled":true}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    send(&a, "first").await.unwrap().error_for_status().unwrap();
    let first = pending(a.clone()).await.unwrap();
    // A second session on the same ACP process must still make progress.
    send(&b, "first").await.unwrap().error_for_status().unwrap();
    let second = pending(b.clone()).await.unwrap();
    assert_eq!(
        post(&b, &first, json!("always")).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    post(&b, &second, json!("deny"))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(done(b.clone()).await.unwrap(), "reject_once-id");
    post(&a, &first, json!("once"))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(done(a.clone()).await.unwrap(), "allow_once-id");
    assert_eq!(
        post(&a, &first, json!("always")).await.unwrap().status(),
        StatusCode::CONFLICT
    );

    post(&a, "board", json!({"action":"acp_roles","enabled":false}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    send(&a, "first").await.unwrap().error_for_status().unwrap();
    let repeat = pending(a.clone()).await.unwrap();
    post(&a, &repeat, json!("always"))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(done(a.clone()).await.unwrap(), "allow_once-id");
    send(&a, "first").await.unwrap().error_for_status().unwrap();
    assert_eq!(done(a.clone()).await.unwrap(), "allow_once-id");

    for (sid, command) in [(&a, "changed"), (&b, "first")] {
        send(sid, command)
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let pending_id = pending(sid.clone()).await.unwrap();
        post(sid, "cancel", json!({}))
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(
            post(sid, &pending_id, json!("always"))
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        done(sid.clone()).await.unwrap();
    }
    client
        .delete(format!(
            "{}/api/sessions/{a}/tool-approvals",
            daemon.base_url
        ))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    send(&a, "first").await.unwrap().error_for_status().unwrap();
    let reset = pending(a.clone()).await.unwrap();
    post(&a, &reset, json!("deny"))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(done(a.clone()).await.unwrap(), "reject_once-id");
    assert!(daemon.state.turns.pending_approvals().is_empty());
    daemon.shutdown().await.unwrap();
}
