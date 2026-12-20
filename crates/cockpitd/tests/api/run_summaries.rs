use super::*;

#[tokio::test]
async fn compact_run_lookup_and_stop_ignore_large_history_and_stalled_providers() {
    let tmp = TempDir::new("compact-runs");
    let daemon = spawn_test_daemon(tmp.path(), vec![]).await;
    let db = &daemon.state.db;
    let ws = db
        .upsert_workspace("repo", tmp.path().to_str().unwrap(), None, None)
        .unwrap();
    let session = db
        .create_session(
            Some(&ws.id),
            cockpit_core::Mode::Work,
            "private",
            None,
            None,
        )
        .unwrap();
    let old = db
        .create_workflow_run(
            &session.id,
            &ws.id,
            "build",
            "Build",
            &"x".repeat(9 * 1024 * 1024),
            "hash",
            "goal",
        )
        .unwrap();
    db.set_workflow_run_state(&old.id, "completed", 0, None, None)
        .unwrap();
    let create = |key| {
        db.create_workflow_run_with_meta(
            None,
            &session.id,
            &ws.id,
            "build",
            "Build",
            "{}",
            "hash",
            "private goal",
            None,
            Some(key),
            None,
            None,
            Some("example:item"),
            Some(r#"{"run_id":"attempt","private":"ignored"}"#),
        )
        .unwrap()
    };
    let run = create("idem:key");
    let client = reqwest::Client::new();
    let get = |path: &str| {
        client
            .get(format!("{}{path}", daemon.base_url))
            .bearer_auth(&daemon.token)
    };
    let legacy: Value = get("/api/bootstrap")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(legacy["workflow_runs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["definition_json"].as_str().unwrap().len() > 8 * 1024 * 1024));
    daemon
        .state
        .registry
        .write()
        .unwrap()
        .register(Arc::new(StubBackend {
            slow_health: true,
            ..StubBackend::new("stub")
        }));
    let probe = tokio::spawn(get("/api/bootstrap/providers").send());
    let compact = tokio::time::timeout(Duration::from_millis(500), async {
        get("/api/bootstrap?compact=true")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(compact["active_runs"]["runs"][0]["id"], run.id);
    assert_eq!(compact["workflow_runs"], json!([]));
    assert!(compact["active_runs"]["runs"][0].get("user_goal").is_none());
    let path = "/api/run-summaries?dedupe_key=example%3Aitem&attempt_id=attempt";
    for endpoint in [path, "/api/run-summaries?idempotency_key=idem%3Akey"] {
        let page: Value = get(endpoint)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(page["runs"][0]["id"], run.id);
        assert_eq!(page["runs"][0]["attempt_id"], "attempt");
        assert_eq!(page["runs"][0]["revision"], run.revision);
        assert!(!page.to_string().contains("private"));
    }
    for invalid in [
        "/api/run-summaries?attempt_id=attempt",
        "/api/run-summaries?limit=0",
        "/api/run-summaries?title=Build",
    ] {
        assert_eq!(
            get(invalid).send().await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    let stopped: Value = client
        .post(format!("{}/api/runs/{}/abort", daemon.base_url, run.id))
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stopped["status"], "aborted");
    assert!(stopped["revision"].as_i64().unwrap() > run.revision);
    let _duplicate = create("different");
    assert_eq!(
        get(path).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let stacks: Value = get("/api/local-runs?since=0")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stacks["runs"], json!([]));
    let unchanged: Value = get(&format!("/api/local-runs?since={}", stacks["revision"]))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        unchanged,
        json!({"revision":stacks["revision"],"runs":null})
    );
    let providers = tokio::time::timeout(Duration::from_secs(6), probe)
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .json::<Vec<Value>>()
        .await
        .unwrap();
    let stub = providers.iter().find(|p| p["id"] == "stub").unwrap();
    assert_eq!(stub["health_stale"], true);
    assert_eq!(stub["health"]["reachable"], true);
    assert_eq!(stub["models_stale"], false);
    daemon.shutdown().await.unwrap();
}
