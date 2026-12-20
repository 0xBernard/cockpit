use super::*;

// No providers or account access. All commands come from this disposable,
// trusted workflow. The goal (including shell metacharacters) is only data.
const APPEND: &str = r#"
id = "append"
title = "Append notes"

[[steps]]
id = "append-notes"
kind = "script"
title = "Append this item"
command = 'printf "%s\n" "$COCKPIT_USER_GOAL" >> progress.txt'

[[steps]]
id = "verify"
kind = "check"
title = "Verify output"
command = "test -s progress.txt"
max_auto_fix_attempts = 0
"#;

async fn launch(root: &Path) -> RunningDaemon {
    let workflows = root.join("workflows");
    fs::create_dir_all(&workflows).unwrap();
    let fixture = workflows.join("append.toml");
    if !fixture.exists() {
        fs::write(fixture, APPEND).unwrap();
    }
    RunningDaemon::start_with_config_and_registry(
        DaemonOptions {
            bind_addr: Some("127.0.0.1:0".into()),
            data_dir: root.join("data"),
            config_path: root.join("config.toml"),
            home_dir: root.join("home"),
            workflows_dir: Some(workflows),
        },
        Config::default(),
        BackendRegistry::new(),
    )
    .await
    .unwrap()
}

fn request(daemon: &RunningDaemon, dir: &Path) -> Value {
    let workspace = dir.join("notes");
    init_git_repo_for_api(&workspace);
    let ws = daemon
        .state
        .db
        .upsert_workspace("notes", workspace.to_str().unwrap(), None, None)
        .unwrap();
    json!({
        "workspace_id": ws.id,
        "workflow_id": "append", "workflow_scope":"global",
        "items": [
            {"title":"First", "steps":["Outline", "Chapter one", "Chapter two"]},
            {"title":"Second", "steps":["A literal $(echo example)"]},
            {"title":"Third", "steps":["Conclusion"]}
        ],
        "mode":"linked", "branch_prefix":"local", "allowed":["progress.txt"],
        "timeout_minutes":1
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
    let daemon = launch(tmp.path()).await;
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
    assert_eq!(preview["step_count"], 2);
    assert_eq!(preview["check_count"], 1);
    assert_eq!(preview["workflow_title"], "Append notes");
    assert_eq!(preview["commands"].as_array().unwrap().len(), 2);
    assert_eq!(preview["provider_id"], "");
    assert!(preview["readiness"].is_null());
    // The ordinary workflow API cannot manufacture a child for a local run.
    let forged = client
        .post(format!("{}/api/runs", daemon.base_url))
        .bearer_auth(&daemon.token)
        .header("idempotency-key", "local-stack:write:example:0")
        .json(&json!({
            "workspace_id":task["workspace_id"],
            "workflow_id":"append",
            "user_goal":"Unowned child"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(daemon.state.db.list_workflow_runs().unwrap().is_empty());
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
    injected["checks"] = json!(["exit 0"]);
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

#[tokio::test]
async fn local_runs_dedupe_across_restart_and_reject_stale_inputs() {
    let tmp = TempDir::new("local-replay");
    let daemon = launch(tmp.path()).await;
    let mut task = request(&daemon, tmp.path());
    let start = cockpit_core::store::now_unix_secs() + 3600;
    task["start_at"] = json!(start);
    task["last_start"] = json!(start + 30);
    task["stop_at"] = json!(start + 60);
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
    // Change only the trusted workflow. A previous preview can no longer run.
    let source = tmp.path().join("workflows/append.toml");
    fs::write(&source, APPEND.replace("test -s", "test -f")).unwrap();
    api(
        &daemon,
        "",
        Some(&submission),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    fs::write(&source, APPEND).unwrap();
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
    let daemon = launch(tmp.path()).await;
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
    assert!(stopped["items"][0]["workflow_run_id"].is_null());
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

#[tokio::test]
async fn local_runs_reject_unusable_workflows_before_creating_runs() {
    let tmp = TempDir::new("local-invalid");
    let daemon = launch(tmp.path()).await;
    let task = request(&daemon, tmp.path());
    let source = tmp.path().join("workflows/append.toml");
    let mut wrong_scope = task.clone();
    wrong_scope["workflow_scope"] = json!("workspace");
    let mut read_only = task.clone();
    read_only["mode"] = json!("read_only");
    read_only["allowed"] = json!([]);
    let mut missing = task.clone();
    missing["workflow_id"] = json!("missing");
    let mut disabled = task.clone();
    disabled["provider_id"] = json!("disabled");
    disabled["model_id"] = json!("test-model");
    let disabled_skill = r#"
id = "append"
title = "Offline"
[[steps]]
id = "write"
kind = "skill"
title = "Write"
sandbox = "workspace_write"
prompt = "Write the notes"
"#;
    let side_effect = APPEND.replace(
        "kind = \"script\"",
        "kind = \"script\"\nside_effecting = true",
    );
    for (input, definition) in [
        (&wrong_scope, APPEND),
        (&read_only, APPEND),
        (&missing, APPEND),
        (&task, "not valid TOML"),
        (&task, side_effect.as_str()),
        (&disabled, disabled_skill),
    ] {
        fs::write(&source, definition).unwrap();
        let rejection = api(
            &daemon,
            "/preview",
            Some(input),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        assert_eq!(rejection["error"]["code"], "local_run_rejected");
    }
    // A valid workflow can still be inspected when new runs are disabled.
    fs::write(&source, APPEND).unwrap();
    daemon
        .state
        .config
        .write()
        .unwrap()
        .daemon
        .local_run_capacity = 0;
    let preview = api(&daemon, "/preview", Some(&task), StatusCode::OK).await;
    let submission = json!({"request":task,"digest":preview["digest"],"key":"disabled"});
    assert!(preview["readiness"].as_str().unwrap().contains("disabled"));
    let rejection = api(
        &daemon,
        "",
        Some(&submission),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(rejection["error"]["message"], preview["readiness"]);
    assert_eq!(api(&daemon, "", None, StatusCode::OK).await, json!([]));
    assert!(daemon.state.db.list_workflow_runs().unwrap().is_empty());
    daemon.shutdown().await.unwrap();
}

async fn wait_for_parent(
    daemon: &RunningDaemon,
    run: &Value,
    ready: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let suffix = format!("/{}", run["id"].as_str().unwrap());
    loop {
        let value = api(daemon, &suffix, None, StatusCode::OK).await;
        if ready(&value) {
            return value;
        }
        assert!(
            tokio::time::Instant::now() < deadline
                && matches!(value["status"].as_str(), Some("running" | "queued")),
            "Unexpected or stalled parent: {value}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn local_runs_use_previewed_stage_models_for_read_only_non_git_work() {
    let tmp = TempDir::new("local-read-only");
    let daemon = launch(tmp.path()).await;
    let writer = Arc::new(StubBackend::new("writer"));
    let reviewer = Arc::new(StubBackend::new("reviewer"));
    for backend in [&writer, &reviewer] {
        daemon.state.config.write().unwrap().providers.insert(
            backend.id.clone(),
            ProviderConfig {
                enabled: true,
                transport: "stub".into(),
                ..Default::default()
            },
        );
        daemon
            .state
            .registry
            .write()
            .unwrap()
            .register(backend.clone());
    }
    let notes = tmp.path().join("drafts");
    let local = notes.join(".cockpit/workflows");
    fs::create_dir_all(&local).unwrap();
    fs::write(
        local.join("summarize.toml"),
        r#"
id = "summarize"
title = "Summarize notes"
[[steps]]
id = "summary"
kind = "skill"
title = "Summarize"
sandbox = "read_only"
provider = "writer"
model = "quick-summary"
prompt = "Summarize {{user_goal}}."

[[steps]]
id = "review"
kind = "skill"
title = "Review"
sandbox = "read_only"
fresh_context = true
provider = "reviewer"
model = "careful-review"
prompt = "Review the summary."
"#,
    )
    .unwrap();
    let workspace = daemon
        .state
        .db
        .upsert_workspace("Drafts", notes.to_str().unwrap(), None, None)
        .unwrap();
    let task = json!({
        "workspace_id": workspace.id, "mode": "read_only", "allowed": [], "branch_prefix": "",
        "workflow_id": "summarize", "workflow_scope": "workspace", "timeout_minutes": 10,
        "provider_id": "writer", "model_id": "launch-default", "reasoning_effort": "high",
        "items": [{"title":"Outline", "steps":["Today's meeting notes"]}]
    });
    let preview = api(&daemon, "/preview", Some(&task), StatusCode::OK).await;
    assert_eq!(preview["provider_id"], "writer");
    assert_eq!(preview["model_id"], "launch-default");
    assert_eq!(
        preview["models"],
        json!([
            {"step_id":"summary","title":"Summarize","provider_id":"writer","model_id":"quick-summary"},
            {"step_id":"review","title":"Review","provider_id":"reviewer","model_id":"careful-review"}
        ])
    );
    assert_eq!(writer.turn_counter.load(Ordering::SeqCst), 0);
    assert_eq!(reviewer.turn_counter.load(Ordering::SeqCst), 0);
    assert!(preview["base"].is_null());
    assert_eq!(preview["branches"], json!([]));
    let submission = json!({"request":task, "digest":preview["digest"], "key":"notes"});
    let run = api(&daemon, "", Some(&submission), StatusCode::OK).await;
    let done = wait_for_parent(&daemon, &run, |v| v["status"] == "completed").await;
    assert_eq!(done["items"][0]["status"], "verified");
    assert!(done["items"][0]["head"].is_null());
    let children = daemon.state.db.list_workflow_runs().unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(done["items"][0]["workflow_run_id"], children[0].id);
    assert_eq!(children[0].reasoning_effort.as_deref(), Some("high"));
    assert!(children[0].worktree_path.is_none());
    assert_eq!(writer.turn_counter.load(Ordering::SeqCst), 1);
    assert_eq!(reviewer.turn_counter.load(Ordering::SeqCst), 1);
    assert_eq!(children[0].steps.len(), 2);
    for (index, step) in children[0].steps.iter().enumerate() {
        let expected = &preview["models"][index];
        assert_eq!(expected["step_id"], step.step_id);
        assert_eq!(
            step.assistant_provider_id.as_deref(),
            expected["provider_id"].as_str()
        );
        assert_eq!(
            step.assistant_model_id.as_deref(),
            expected["model_id"].as_str()
        );
    }
    assert!(!notes.join(".git").exists());
    daemon.shutdown().await.unwrap();
}

#[cfg(unix)]
fn git(repo: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_string()
}

#[cfg(unix)]
#[tokio::test]
async fn local_runs_stack_three_workflows_at_verified_tips_then_replay_once() {
    let tmp = TempDir::new("local-stack");
    let daemon = launch(tmp.path()).await;
    let task = request(&daemon, tmp.path());
    let repo = tmp.path().join("notes");
    let before = git(&repo, &["rev-parse", "HEAD"]);
    let checkouts = git(&repo, &["worktree", "list", "--porcelain"]);
    fs::write(repo.join("README.md"), "Staged work").unwrap();
    git(&repo, &["add", "README.md"]);
    fs::write(repo.join("README.md"), "Unsaved work").unwrap();
    let preview = api(&daemon, "/preview", Some(&task), StatusCode::OK).await;
    assert_eq!(preview["base"], before);
    assert_eq!(preview["branches"].as_array().unwrap().len(), 3);
    let submission = json!({"request":task,"digest":preview["digest"],"key":"stack"});
    let run = api(&daemon, "", Some(&submission), StatusCode::OK).await;
    let done = wait_for_parent(&daemon, &run, |value| value["status"] == "completed").await;
    assert_eq!(done["items"].as_array().unwrap().len(), 3);

    let mut parent = before.clone();
    let mut goals = vec![];
    for (index, item) in done["items"].as_array().unwrap().iter().enumerate() {
        let goal = task["items"][index]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n\n");
        let child = daemon
            .state
            .db
            .get_workflow_run(item["workflow_run_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(child.status, "completed");
        assert_eq!(child.workflow_id, "append");
        assert_eq!(child.user_goal, goal);
        assert!(child.approved_plan_md.is_none());
        // The writer only edited files. Saving the verified branch should
        // also release the detached checkout and its Git registration.
        let checkout = Path::new(child.worktree_path.as_deref().unwrap());
        assert!(child.worktree_branch.is_none());
        assert_eq!(child.worktree_status.as_deref(), Some("cleaned"));
        assert!(child.worktree_cleaned_at.is_some());
        assert!(!checkout.try_exists().unwrap(), "Retained {checkout:?}");
        assert_eq!(child.worktree_base_ref.as_deref(), Some(parent.as_str()));
        assert_eq!(item["status"], "verified");
        assert_eq!(item["total"], 2);
        assert_eq!(item["completed"], 2);
        assert_eq!(item["checks_passed"], 1);
        assert_eq!(item["branch"], preview["branches"][index]);
        let branch = item["branch"].as_str().unwrap();
        let head = git(&repo, &["rev-parse", branch]);
        assert_eq!(item["head"], head);
        assert_eq!(item["base"], parent);
        assert_eq!(git(&repo, &["rev-parse", &format!("{head}^")]), parent);
        goals.push(goal);
        assert_eq!(
            git(&repo, &["show", &format!("{head}:progress.txt")]),
            goals.join("\n")
        );
        parent = head;
    }
    assert_eq!(git(&repo, &["worktree", "list", "--porcelain"]), checkouts);
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&repo, &["show", ":README.md"]), "Staged work");
    assert_eq!(
        git(&repo, &["show", &format!("{parent}:README.md")]),
        "api test"
    );
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).unwrap(),
        "Unsaved work"
    );
    assert!(!repo.join("progress.txt").exists());
    assert_eq!(
        api(&daemon, "", Some(&submission), StatusCode::OK).await,
        done
    );
    assert_eq!(daemon.state.db.list_workflow_runs().unwrap().len(), 3);
    daemon.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn local_runs_wait_for_real_gates_and_hold_dependents_after_abort() {
    let tmp = TempDir::new("local-gate");
    let mut daemon = launch(tmp.path()).await;
    let task = request(&daemon, tmp.path());
    let gated = format!(
        r#"{APPEND}
[[steps]]
kind = "gate"
id = "confirm"
title = "Confirm"
form = "approve"
"#
    );
    fs::write(tmp.path().join("workflows/append.toml"), gated).unwrap();
    let preview = api(&daemon, "/preview", Some(&task), StatusCode::OK).await;
    assert_eq!(preview["gate_count"], 1);
    let submission = json!({"request":task,"digest":preview["digest"],"key":"gated"});
    let run = api(&daemon, "", Some(&submission), StatusCode::OK).await;
    let client = reqwest::Client::new();
    for index in 0..2 {
        let parked = |v: &Value| {
            v["status"] == "running"
                && v["items"][index]["workflow_run_id"].is_string()
                && v["phase"]
                    .as_str()
                    .is_some_and(|p| p.to_lowercase().contains("gate"))
        };
        let parent = wait_for_parent(&daemon, &run, parked).await;
        assert_eq!(parent["items"][index]["status"], "running");
        assert!(parent["items"][index + 1]["workflow_run_id"].is_null());
        let id = parent["items"][index]["workflow_run_id"].as_str().unwrap();
        let child = wait_for_run_status(
            &client,
            &daemon.base_url,
            &daemon.token,
            id,
            "awaiting_decision",
        )
        .await;
        let gate_id = child["open_gate"]["gate_id"].as_str().unwrap();
        assert_eq!(child["open_gate"]["title"], "Confirm");
        assert_eq!(child["open_gate"]["is_escalation"], false);
        if index == 0 {
            // Shutdown while a real decision is open. Restart must observe the
            // same child and gate, without rerunning the script or deciding.
            daemon.shutdown().await.unwrap();
            daemon = launch(tmp.path()).await;
            let resumed = wait_for_parent(&daemon, &run, parked).await;
            assert_eq!(resumed["items"][index]["workflow_run_id"], id);
            let same = wait_for_run_status(
                &client,
                &daemon.base_url,
                &daemon.token,
                id,
                "awaiting_decision",
            )
            .await;
            assert_eq!(same["open_gate"]["gate_id"], gate_id);
            assert_eq!(
                same["open_gate"]["gate_revision"],
                child["open_gate"]["gate_revision"]
            );
            assert_eq!(daemon.state.db.list_workflow_runs().unwrap().len(), 1);
        }
        let path = format!("{}/api/runs/{id}", daemon.base_url);
        let action = if index == 0 {
            client.post(format!("{path}/gates/{gate_id}")).json(
                &json!({"action":"approve","gate_revision":child["open_gate"]["gate_revision"]}),
            )
        } else {
            client.post(format!("{path}/abort"))
        };
        action
            .bearer_auth(&daemon.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let blocked = wait_for_parent(&daemon, &run, |v| v["status"] == "blocked").await;
    assert_eq!(blocked["items"][0]["status"], "verified");
    assert_eq!(blocked["items"][1]["status"], "blocked");
    assert_eq!(blocked["items"][2]["status"], "waiting");
    let repo = tmp.path().join("notes");
    assert_eq!(daemon.state.db.list_workflow_runs().unwrap().len(), 2);
    let aborted = daemon
        .state
        .db
        .get_workflow_run(blocked["items"][1]["workflow_run_id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(aborted.status, "aborted");
    assert_ne!(aborted.worktree_status.as_deref(), Some("cleaned"));
    assert!(aborted.worktree_cleaned_at.is_none());
    let checkout = Path::new(aborted.worktree_path.as_deref().unwrap());
    let unsaved = fs::read_to_string(checkout.join("progress.txt")).unwrap();
    assert!(unsaved.ends_with("A literal $(echo example)\n"));
    assert_eq!(git(checkout, &["status", "--porcelain"]), " M progress.txt");
    assert_eq!(
        git(
            &repo,
            &["branch", "--format=%(refname:short)", "--list", "local/*"]
        ),
        preview["branches"][0].as_str().unwrap()
    );
    assert!(!repo.join("progress.txt").exists());
    daemon.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn local_runs_require_a_finished_codex_review() {
    const REVIEW: &str = r#"
[[steps]]
id = "review"
kind = "skill"
title = "Review changes"
sandbox = "read_only"
fresh_context = true
prompt = "Review the changes."
output = { file = "findings.json", schema = "findings" }

[[steps]]
id = "clean"
kind = "count"
title = "No findings"
source_step = "review"
file = "findings.json"
max_count = 0
max_auto_fix_attempts = 0
"#;
    // This backend only plays hardcoded JSONL. No tools, model or generated
    // commands. Keep the real Codex parser, EOF and process exit handling.
    // Also prove that the normal CLI is rejected *before* a script runs.
    struct Transcript(PathBuf);
    impl Backend for Transcript {
        fn id(&self) -> ProviderId {
            ProviderId("codex".into())
        }
        fn capabilities(&self) -> BackendCapabilities {
            StubBackend::new("codex").capabilities()
        }
        fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
            Box::pin(async { StubBackend::new("codex").health_check().await })
        }
        fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
            Box::pin(async { StubBackend::new("codex").list_models().await })
        }
        fn close_session<'a>(&'a self, _: &'a str) -> BackendFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
            Box::pin(async move {
                assert_eq!(
                    req.sandbox_policy,
                    Some(cockpit_core::SandboxPolicy::ReadOnly)
                );
                assert!(req.permission_profile.unwrap().strict_enforcement);
                assert!(req.structured_output);
                Ok(cockpit_core::adapters::spawn_streaming_cli_with_parser(
                    cockpit_core::parsers::StreamParser::codex(req.structured_output),
                    self.0.clone(),
                    vec!["exec".into()],
                    req.workspace_root.unwrap(),
                    Some(req.user_text),
                    Default::default(),
                ))
            })
        }
    }
    // Only an invalid answer on a successful turn should cost another review.
    const CLI: &str = r#"
[ "$1" = exec ] || exit 0
if grep -F 'Chapter two' >/dev/null; then echo goal; else echo missing; fi >> "$0.calls"
clean='{"type":"item.completed","item":{"type":"agent_message","text":"{\"items\":[]}"}}'
completed='{"type":"turn.completed"}'
case CASE_NAME in
    native)
        case " $* " in *" -s read-only "*) ;; *) exit 13 ;; esac
        printf '%s\n' "$clean" '{"type":"turn.completed","status":"cancelled"}' ;;
    cancelled) printf '%s\n' "$clean" '{"type":"turn.completed","status":"cancelled"}' ;;
    failed) printf '%s\n' "$clean" '{"type":"turn.completed","status":"failed"}' ;;
    error) printf '%s\n' "$clean" '{"type":"turn.completed","error":{"code":"rate_limit_exceeded"}}' ;;
    eof) printf '%s\n' "$clean" ;;
    nonzero) printf '%s\n' "$clean" "$completed"; exit 17 ;;
    retry)
        if [ "$(wc -l < "$0.calls")" -eq 1 ]; then
            printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"invalid"}}'
        else
            printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","phase":"commentary","text":"{\"items\":[]}"}}'
            printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"{\"items\":[{\"id\":\"1\",\"title\":\"Bug\",\"severity\":\"MAJOR\"}]}"}}'
        fi
        printf '%s\n' "$completed" ;;
esac
"#;
    for (case, status, expected, diagnostic) in [
        ("strict", "blocked", "unstarted", None),
        ("native", "blocked", "aborted", None),
        ("cancelled", "blocked", "aborted", None),
        ("failed", "uncertain", "interrupted", Some("failed turn")),
        ("error", "uncertain", "interrupted", Some("rate limit")),
        ("eof", "uncertain", "interrupted", Some("connection closed")),
        ("nonzero", "uncertain", "interrupted", Some("code 17")),
        ("retry", "running", "awaiting_decision", None),
    ] {
        let tmp = TempDir::new(case);
        let daemon = launch(tmp.path()).await;
        fs::write(
            tmp.path().join("workflows/append.toml"),
            format!("{APPEND}{REVIEW}"),
        )
        .unwrap();
        write_api_script(tmp.path(), "review", "", &CLI.replace("CASE_NAME", case));
        let cfg = ProviderConfig {
            enabled: true,
            transport: "codex_cli".into(),
            binary: Some(tmp.path().join("review.sh")),
            ..Default::default()
        };
        let backend: Arc<dyn Backend> = if matches!(case, "strict" | "native") {
            cockpit_core::adapters::build_backend_for_config("codex", &cfg).unwrap()
        } else {
            Arc::new(Transcript(tmp.path().join("review.sh")))
        };
        daemon
            .state
            .config
            .write()
            .unwrap()
            .providers
            .insert("codex".into(), cfg);
        daemon.state.registry.write().unwrap().register(backend);
        let mut task = request(&daemon, tmp.path());
        task["provider_id"] = json!("codex");
        task["model_id"] = json!("offline");
        if case == "native" {
            let ws = task["workspace_id"].as_str().unwrap();
            daemon
                .state
                .config
                .write()
                .unwrap()
                .workspaces
                .entry(ws.into())
                .or_default()
                .native_workflow_providers
                .push("codex".into());
        }
        let preview = api(&daemon, "/preview", Some(&task), StatusCode::OK).await;
        let sub = json!({"request":task, "digest":preview["digest"], "key":case});
        if case == "native" {
            assert!(preview["permission_notes"][0]
                .as_str()
                .unwrap()
                .contains("native permissions"));
        }
        if case == "strict" {
            let why = preview["readiness"].as_str().unwrap();
            assert!(
                why.contains("review") && why.contains("cannot enforce"),
                "{why}"
            );
            api(&daemon, "", Some(&sub), StatusCode::UNPROCESSABLE_ENTITY).await;
            assert!(daemon.state.db.list_workflow_runs().unwrap().is_empty());
            let denied = daemon
                .state
                .workflows
                .start_run(cockpit_core::workflow::StartWorkflowRequest {
                    workspace_id: task["workspace_id"].as_str().map(String::from),
                    workflow_id: "append".into(),
                    provider_id: "codex".into(),
                    model_id: "offline".into(),
                    user_goal: "External task".into(),
                    trigger_dedupe_key: Some("external".into()),
                    ..Default::default()
                })
                .unwrap_err();
            assert!(denied.to_string().contains("cannot enforce"), "{denied}");
            assert!(daemon.state.db.list_workflow_runs().unwrap().is_empty());
            assert!(!tmp.path().join("review.sh.calls").exists());
            daemon.shutdown().await.unwrap();
            continue;
        }
        assert_eq!(preview["readiness"], Value::Null);
        let run = api(&daemon, "", Some(&sub), StatusCode::OK).await;
        daemon.state.local_runs.tick().unwrap();
        let result = wait_for_parent(&daemon, &run, |v| {
            v["phase"].as_str().is_some_and(|s| s.contains("gate"))
                || !matches!(v["status"].as_str(), Some("running" | "queued"))
        })
        .await;
        assert_eq!(result["status"], status, "{case}: {result}");
        if let Some(text) = diagnostic {
            let reason = result["reason"].as_str().unwrap();
            assert!(reason.contains(text), "{case}: {reason}");
        }
        assert!(result["items"][0]["head"].is_null());
        assert!(result["items"][1]["workflow_run_id"].is_null());
        assert!(git(&tmp.path().join("notes"), &["branch", "--list", "local/*"]).is_empty());
        let children = daemon.state.db.list_workflow_runs().unwrap();
        assert_eq!(children.len(), 1, "{case}");
        assert_eq!(children[0].status, expected, "{case}");
        let calls = fs::read_to_string(tmp.path().join("review.sh.calls")).unwrap();
        // The first plan's goal includes "Chapter two". Log only its presence per call.
        if case == "retry" {
            assert_eq!(calls, "goal\ngoal\n");
            assert_eq!(
                children[0].steps.last().unwrap().step_id,
                "clean_escalation"
            );
        } else {
            assert_eq!(calls, "goal\n", "{case}");
        }
        daemon.shutdown().await.unwrap();
    }
}
