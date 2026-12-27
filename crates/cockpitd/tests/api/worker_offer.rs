use super::*;

#[tokio::test]
async fn permanent_workers_cannot_be_switched_to_opt_in_via_http() {
    let root = TempDir::new("permanent");
    let daemon = spawn_test_daemon(root.path(), Vec::new()).await;
    let client = reqwest::Client::new();
    let url = format!("{}/api/worker-offer", daemon.base_url);
    let current: Value = client
        .get(&url)
        .bearer_auth(&daemon.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(current["managed"], false);
    assert_eq!(current["reason"], "unmanaged");
    let refused = client
        .put(&url)
        .bearer_auth(&daemon.token)
        .json(&json!({"until":null}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    daemon.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn worker_offer_rechecks_claims_and_drains_accepted_work() {
    use cockpit_core::store::now_unix_secs;
    use std::process::{Child, Command};
    struct Process(Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    async fn wait_for(file: PathBuf) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !file.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }

    // A subprocess keeps policy and test data isolated from other tests.
    let temp = TempDir::new("offer");
    let root = temp.path();
    let data = root.join("data");
    let wf = root.join(".config/cockpit/workflows");
    let ws = root.join("ws");
    fs::create_dir_all(wf.join("triggers")).unwrap();
    fs::create_dir_all(&ws).unwrap();
    fs::write(
        wf.join("task.toml"),
        r#"
id="task"
title="Task"
[[steps]]
id="step"
kind="script"
title="Fixture"
timeout_secs=10
command='touch started; while test -f running; do sleep 0.05; done; touch finished'
"#,
    )
    .unwrap();
    for name in ["first", "second"] {
        fs::write(wf.join(format!("triggers/{name}.toml")), format!(r#"
id="{name}"
title="Example"
[trigger]
kind="script"
command='echo "$COCKPIT_WORKER_OFFER_UNTIL" > {name}; while test -f hold; do sleep 0.05; done; cat event'
workspace_path={}
provider="codex"
model="fixture"
allowed_workflows=["task"]
max_concurrent_runs=4
timeout_secs=10
[trigger.on_start_failure]
command='echo returned >> returned'
"#, json!(ws))).unwrap();
    }
    let _daemon = Process(
        Command::new(env!("CARGO_BIN_EXE_cockpitd"))
            .env("HOME", root)
            .env("COCKPIT_WORKER_OFFER", "manual")
            .args(["--bind", "127.0.0.1:0", "--data-dir"])
            .arg(&data)
            .spawn()
            .unwrap(),
    );
    let discovery = data.join("daemon.json");
    wait_for(discovery.clone()).await;
    let info: Value = serde_json::from_slice(&fs::read(discovery).unwrap()).unwrap();
    let url = info["base_url"].as_str().unwrap();
    let token = fs::read_to_string(data.join("daemon.token")).unwrap();
    let auth = token.trim();
    let client = reqwest::Client::new();
    let request = |method, path: &str| {
        client
            .request(method, format!("{url}/api/{path}"))
            .bearer_auth(auth)
    };
    let status = || request(reqwest::Method::GET, "worker-offer").send();
    let update = |until: Value| {
        request(reqwest::Method::PUT, "worker-offer")
            .json(&json!({"until":until}))
            .send()
    };
    let tick = |name: &str| request(reqwest::Method::POST, &format!("triggers/{name}/tick")).send();
    let caps = request(reqwest::Method::GET, "capabilities")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(caps["capabilities"]["worker_offer_managed"], true);
    assert_eq!(caps["capabilities"]["can_dispatch"], false);
    for path in ["runs", "local-runs"] {
        let direct = request(reqwest::Method::POST, path)
            .json(&json!({"workflow_id":"task","user_goal":"direct"}))
            .send()
            .await
            .unwrap();
        assert_eq!(direct.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(
        status().await.unwrap().json::<Value>().await.unwrap()["reason"],
        "closed"
    );
    assert_eq!(
        tick("first").await.unwrap().json::<Value>().await.unwrap()["poll_v1"]["reason"],
        "worker_unavailable"
    );
    assert!(!ws.join("first").exists());
    for bad in [json!(0), json!("tomorrow"), json!(now_unix_secs() + 90000)] {
        assert_eq!(
            update(bad).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let offer = now_unix_secs() + 300;
    let open = update(json!(offer))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(open["accepting"], true);
    let claim = |key: &str| {
        fs::write(
            ws.join("event"),
            json!({"fire":true,"claim_v1":true,
        "workflow_id":"task","user_goal":"test","dedupe_key":key,"watermark":key,"payload":{}})
            .to_string(),
        )
        .unwrap()
    };
    fs::write(ws.join("hold"), "").unwrap();
    claim("old");
    let pending = tokio::spawn(tick("first"));
    wait_for(ws.join("first")).await;
    assert_eq!(
        status().await.unwrap().json::<Value>().await.unwrap()["reason"],
        "busy"
    );
    tick("second").await.unwrap().error_for_status().unwrap();
    assert!(!ws.join("second").exists());
    // Closing then reopening with the same timestamp invalidates the old poll.
    update(Value::Null)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    update(json!(offer))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    fs::remove_file(ws.join("hold")).unwrap();
    let skipped = pending
        .await
        .unwrap()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(skipped["fired_run_ids"], json!([]));
    assert_eq!(
        fs::read_to_string(ws.join("first")).unwrap().trim(),
        offer.to_string()
    );
    assert_eq!(
        fs::read_to_string(ws.join("returned")).unwrap(),
        "returned\n"
    );
    assert!(!ws.join("started").exists());
    claim("new");
    fs::write(ws.join("running"), "").unwrap();
    let started = tick("first").await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(
        started["fired_run_ids"].as_array().unwrap().len(),
        1,
        "{started}"
    );
    wait_for(ws.join("started")).await;
    tick("second").await.unwrap().error_for_status().unwrap();
    assert!(!ws.join("second").exists());
    let deadline = now_unix_secs() + 2;
    update(json!(deadline))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    while now_unix_secs() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        status().await.unwrap().json::<Value>().await.unwrap()["reason"],
        "expired"
    );
    fs::remove_file(ws.join("running")).unwrap();
    wait_for(ws.join("finished")).await;
    tick("second").await.unwrap().error_for_status().unwrap();
    assert!(!ws.join("second").exists());
}
