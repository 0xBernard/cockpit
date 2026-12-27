use super::*;

#[tokio::test]
async fn assignments_follow_the_current_run_without_disclosing_chat_or_file_names() {
    let root = TempDir::new("assignments");
    let daemon = spawn_test_daemon(root.path(), vec![]).await;
    let db = &daemon.state.db;
    let session = || {
        db.create_session(
            None,
            cockpit_core::Mode::Chat,
            "private title",
            Some("stub"),
            Some("stub-model"),
        )
        .unwrap()
        .id
    };
    let id = session();
    let other = session();
    let client = reqwest::Client::new();
    let url = |sid: &str| format!("{}/api/sessions/{sid}/assignments", daemon.base_url);
    let fetch = |sid: &str| client.get(url(sid)).bearer_auth(&daemon.token).send();
    let run = |text: &str| {
        client.post(format!("{}/api/sessions/{id}/turns",daemon.base_url))
            .bearer_auth(&daemon.token)
            .json(&json!({"provider_id":"stub","model_id":"stub-model","mode":"chat","user_text":text})).send()
    };
    assert_eq!(
        client.get(url(&id)).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fetch("missing").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    run("/swarm check")
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while db.board(&id).unwrap().status == "streaming" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let report = fetch(&id).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(report["session_id"], id);
    let rows = report["assignments"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    let review = rows.iter().find(|r| r["kind"] == "verifier").unwrap();
    assert_eq!(review["status"], "done");
    assert_eq!(review["provider"], "stub");
    assert_eq!(review["model"], "stub-model");
    assert_eq!(
        review["evidence"],
        json!({"complete":false,"inspected":1,"omitted":1})
    );
    for private in [
        "private",
        "omitted.md",
        "spelling",
        "Synthesis",
        "task",
        "reply",
        "payload",
        "instructions",
    ] {
        assert!(!report.to_string().contains(private), "{private}");
    }
    assert_eq!(
        fetch(&other).await.unwrap().json::<Value>().await.unwrap()["assignments"],
        json!([])
    );

    // A second swarm reuses the job names. Its reviewer has not started.
    run("/swarm cancel me")
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let current = fetch(&id).await.unwrap().json::<Value>().await.unwrap();
            let rows = current["assignments"].as_array().unwrap();
            if rows.iter().filter(|r| r["status"] == "running").count() == 2 {
                let queued = rows
                    .iter()
                    .find(|r| r["status"] == "waiting")
                    .expect("waiting reviewer");
                assert_ne!(queued["run"], review["run"]);
                assert_eq!(queued["checks"], json!(["a", "b"]));
                assert!(queued["evidence"]["complete"].is_null());
                assert!(!current.to_string().contains("hold until cancelled"));
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(daemon.state.turns.cancel_session(&id));
    tokio::time::timeout(Duration::from_secs(10), async {
        while db.board(&id).unwrap().status == "streaming" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let done = fetch(&id).await.unwrap().json::<Value>().await.unwrap();
    assert!(!done.to_string().contains("waiting"));
    daemon.shutdown().await.unwrap();
}
