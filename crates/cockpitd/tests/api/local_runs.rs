use super::*;

// Never use a live provider. Even the deliberately enabled configuration points
// to a binary which exits unsuccessfully without reading credentials or stdin.
async fn launch(root: &Path, enabled: bool) -> RunningDaemon {
    launch_with(root, enabled, "/usr/bin/false".into()).await
}

async fn launch_with(root: &Path, enabled: bool, binary: PathBuf) -> RunningDaemon {
    let mut config = Config::default_providers();
    let provider = config.providers.get_mut("codex").unwrap();
    provider.enabled = enabled;
    provider.binary = Some(binary);
    let registry = BackendRegistry::from_config(&config);
    RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir: root.join("data"),
            config_path: root.join("config.toml"),
            home_dir: root.join("home"),
            workflows_dir: Some(root.join("workflows")),
        },
        config,
        registry,
    )
    .await
    .unwrap()
}

fn request(daemon: &RunningDaemon, dir: &Path) -> Value {
    let workspace = dir.join("notes");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("notes.md"), "Test notes").unwrap();
    let ws = daemon
        .state
        .db
        .upsert_workspace("notes", workspace.to_str().unwrap(), None, None)
        .unwrap();
    json!({
        "workspace_id": ws.id,
        "items": [{"title": "Read notes", "steps": ["Summarize notes.md"]}],
        "mode": "read_only", "branch_prefix": "local", "allowed": [], "checks": [],
        "writer": {"model": "test-model", "effort": "medium"},
        "reviewer": {"model": "test-model", "effort": "high"},
        "repairs": 0, "max_sessions": 1, "timeout_minutes": 10,
    })
}

async fn api(
    daemon: &RunningDaemon,
    suffix: &str,
    body: Option<&Value>,
    expected: StatusCode,
) -> Value {
    let url = format!("{}/api/local-runs{suffix}", daemon.base_url);
    let client = reqwest::Client::new();
    let request = match body {
        None => client.get(url),
        Some(Value::Null) => client.post(url),
        Some(value) => client.post(url).json(value),
    };
    let response = request.bearer_auth(&daemon.token).send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, expected, "{text}");
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
async fn local_runs_protect_every_route_and_preview_without_side_effects() {
    let tmp = TempDir::new("local-api");
    let daemon = launch(tmp.path(), false).await;
    let client = reqwest::Client::new();
    let base = format!("{}/api/local-runs", daemon.base_url);
    for request in [
        client.get(&base),
        client.post(&base),
        client.post(format!("{base}/preview")),
        client.get(format!("{base}/id")),
        client.post(format!("{base}/id/pause")),
        client.post(format!("{base}/id/resume")),
        client.post(format!("{base}/id/stop")),
    ] {
        assert_eq!(
            request.send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    let task = request(&daemon, tmp.path());
    let preview = api(&daemon, "/preview", Some(&task), StatusCode::OK).await;
    assert_eq!(preview["max_sessions"], 1);
    assert_eq!(preview["branches"], json!([]));
    assert!(preview["readiness"].is_string());
    let disabled = json!({"request":task,"digest":preview["digest"],"key":"local-disabled-1"});
    api(
        &daemon,
        "",
        Some(&disabled),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let mut tampered = task.clone();
    tampered["workspace_id"] = json!("unknown");
    api(
        &daemon,
        "/preview",
        Some(&tampered),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let mut injected = task.clone();
    injected["binary"] = json!("/tmp/not-a-configured-provider");
    api(
        &daemon,
        "/preview",
        Some(&injected),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    api(&daemon, "/unknown", None, StatusCode::NOT_FOUND).await;
    assert_eq!(api(&daemon, "", None, StatusCode::OK).await, json!([]));
    daemon.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn local_runs_dedupe_across_restart_and_reject_stale_inputs() {
    let tmp = TempDir::new("local-replay");
    let daemon = launch(tmp.path(), true).await;
    let mut task = request(&daemon, tmp.path());
    let start = cockpit_core::store::now_unix_secs() + 3600;
    task["start_at"] = json!(start);
    task["last_start"] = json!(start + 300);
    task["stop_at"] = json!(start + 600);
    let preview = api(&daemon, "/preview", Some(&task), StatusCode::OK).await;
    let submission =
        json!({"request": task, "digest": preview["digest"], "key":"local-scheduled-1"});
    let conflicting = reqwest::Client::new()
        .post(format!("{}/api/local-runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .header("idempotency-key", "a-different-request")
        .json(&submission)
        .send()
        .await
        .unwrap();
    assert_eq!(conflicting.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let mut changed = submission.clone();
    changed["request"]["items"][0]["steps"][0] = json!("Changed instructions");
    api(
        &daemon,
        "",
        Some(&changed),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(api(&daemon, "", None, StatusCode::OK).await, json!([]));

    let (created, duplicate) = tokio::join!(
        api(&daemon, "", Some(&submission), StatusCode::OK),
        api(&daemon, "", Some(&submission), StatusCode::OK)
    );
    assert_eq!(created, duplicate);
    assert_eq!(created["status"], "scheduled");
    let id = created["id"].as_str().unwrap();
    daemon.shutdown().await.unwrap();
    let daemon = launch(tmp.path(), true).await;
    let replay = api(&daemon, "", Some(&submission), StatusCode::OK).await;
    assert_eq!(created, replay);
    let modified = api(
        &daemon,
        "/preview",
        Some(&changed["request"]),
        StatusCode::OK,
    )
    .await;
    changed["digest"] = modified["digest"].clone();
    api(&daemon, "", Some(&changed), StatusCode::CONFLICT).await;
    for (action, status) in [("pause", "paused"), ("resume", "scheduled")] {
        let run = api(
            &daemon,
            &format!("/{id}/{action}"),
            Some(&Value::Null),
            StatusCode::OK,
        )
        .await;
        assert_eq!(run["status"], status);
        assert_eq!(run["start_at"], start);
    }
    let stop = format!("/{id}/stop");
    api(
        &daemon,
        &stop,
        Some(&json!({"confirm_unknown":true})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let stopped = api(&daemon, &stop, Some(&Value::Null), StatusCode::OK).await;
    assert_eq!(stopped["status"], "stopped");
    assert_eq!(stopped["sessions"], 0);
    assert_eq!(
        api(&daemon, "", None, StatusCode::OK).await,
        json!([stopped])
    );
    assert_eq!(
        api(&daemon, &format!("/{id}"), None, StatusCode::OK).await,
        stopped
    );
    api(
        &daemon,
        &format!("/{id}/resume"),
        Some(&Value::Null),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    daemon.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn local_runs_clock_reports_launch_failure_without_spending_a_session() {
    let tmp = TempDir::new("local-bootstrap");
    let daemon = launch(tmp.path(), true).await;
    let task = request(&daemon, tmp.path());
    let preview = api(&daemon, "/preview", Some(&task), StatusCode::OK).await;
    let submission =
        json!({"request": task, "digest": preview["digest"], "key":"local-now-123456"});
    let run = api(&daemon, "", Some(&submission), StatusCode::OK).await;
    let failed = finished(&daemon, &run).await;
    assert_eq!(failed["status"], "blocked");
    assert_eq!(failed["sessions"], 0);
    assert!(!failed["reason"].as_str().unwrap().is_empty());
    assert!(!failed.to_string().contains(tmp.path().to_str().unwrap()));
    daemon.shutdown().await.unwrap();
}

#[cfg(unix)]
async fn finished(daemon: &RunningDaemon, run: &Value) -> Value {
    let suffix = format!("/{}", run["id"].as_str().unwrap());
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let state = api(daemon, &suffix, None, StatusCode::OK).await;
            if !matches!(state["status"].as_str(), Some("running" | "queued")) {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap()
}

// Simulate only the provider and its sandbox protocol. Git, the daemon clock,
// the private working copies and the project check run for real.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn local_runs_verify_an_isolated_change_then_replay_its_receipt() {
    use cockpit_core::plan_run::git;
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("local-change");
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let bin = tmp.path().join("fixture-cli");
    fs::write(&bin, r#"#!/bin/sh
set -eu
test ! -e .git
trace="${0%/*}/trace"
case "$1:$2" in
exec:--help) echo '--ignore-user-config --ignore-rules --ephemeral --output-schema' ;;
login:status) exit 0 ;;
sandbox:-P)
    while test "$1" != /bin/sh; do shift; done
    case "${4-}" in
    probe)
        if test "$8" = write; then echo edited > "$6"; fi
        echo probe-ok ;;
    check-availability) test "$5" = 'grep -qx Updated notes.md && touch checked' ;;
    *)
        test "$3" = 'grep -qx Updated notes.md && touch checked'
        echo check >> "$trace"
        exec "$@" ;;
    esac ;;
exec:--ignore-user-config)
    while test "$1" != -m; do shift; done
    role="$2"
    while test "$1" != --output-last-message; do shift; done
    echo "$role" >> "$trace"
    case "$role" in
    writer)
        grep -q 'Update the notes'
        grep -qx 'Test notes' notes.md
        echo Updated > notes.md ;;
    reviewer)
        grep -qx '+Updated'
        test ! -e checked
        grep -qx Updated notes.md ;;
    *) exit 2 ;;
    esac
    echo '{"approved":true,"summary":"Updated the notes","issues":[],"manual_checks":["Read the title"]}' > "$2" ;;
*) exit 3 ;;
esac
"#).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let daemon = launch_with(tmp.path(), true, bin).await;
    let mut task = request(&daemon, tmp.path());
    let repo = tmp.path().join("notes");
    init_git_repo_for_api(&repo);
    let before = git::head(&repo).unwrap();
    task["mode"] = json!("linked");
    task["items"] = json!([{"title":"Notes","steps":["Update the notes"]}]);
    task["allowed"] = json!(["."]);
    task["checks"] = json!(["grep -qx Updated notes.md && touch checked"]);
    task["max_sessions"] = json!(2);
    task["writer"]["model"] = json!("writer");
    task["reviewer"]["model"] = json!("reviewer");
    let preview = api(&daemon, "/preview", Some(&task), StatusCode::OK).await;
    let branch = preview["branches"][0].as_str().unwrap();
    assert_eq!(git::tip(&repo, branch).unwrap(), None);
    let submission = json!({"request":task,"digest":preview["digest"],"key":"local-notes-1"});
    let run = api(&daemon, "", Some(&submission), StatusCode::OK).await;
    let result = finished(&daemon, &run).await;
    assert_eq!(result["status"], "completed", "{result}");
    assert_eq!(result["sessions"], 2);
    let item = &result["items"][0];
    assert_eq!(item["status"], "verified");
    assert_eq!(item["checks_passed"], 1);
    assert_eq!(item["summary"], "Updated the notes");
    assert_eq!(item["manual_checks"], json!(["Read the title"]));
    assert_eq!(git::head(&repo).unwrap(), before);
    assert_eq!(
        fs::read_to_string(repo.join("notes.md")).unwrap(),
        "Test notes"
    );
    let head = git::tip(&repo, branch).unwrap().unwrap();
    assert_eq!(item["head"], head);
    assert!(git::diff(&repo, &before, &head)
        .unwrap()
        .contains("+Updated"));
    assert_eq!(
        api(&daemon, "", Some(&submission), StatusCode::OK).await,
        result
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("trace")).unwrap(),
        "writer\ncheck\nreviewer\n"
    );
    daemon.shutdown().await.unwrap();
}
