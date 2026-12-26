use super::*;

const PLAN: &str = r#"
id = "plan"
title = "Plan a change"
[[steps]]
id = "draft_plan"
kind = "skill"
title = "Draft"
provider = "codex"
model = "fixed"
sandbox = "read_only"
fresh_context = true
prompt = "Draft a plan"
inputs = ["trigger.json"]
output = { file = "draft.json", schema = "edit_drafts" }
[[steps]]
id = "approve_plan"
kind = "gate"
title = "Review plan"
form = "edit_text"
items_from = "draft_plan/draft.json"
revise_to = "draft_plan"
[[steps]]
id = "implement"
kind = "skill"
title = "Implement"
prompt = "Implement the edited plan"
sandbox = "workspace_write"
inputs = ["approve_plan/decision.json", "run.json"]
[[steps]]
id = "review"
kind = "skill"
title = "Review"
prompt = "Inspect the implementation"
sandbox = "read_only"
fresh_context = true
inputs = ["approve_plan/decision.json"]
"#;

struct Fixture {
    daemon: RunningDaemon,
    tmp: TempDir,
    client: reqwest::Client,
    backend: Arc<RecordingStubBackend>,
    start: Value,
}

impl Fixture {
    async fn new() -> Self {
        let tmp = TempDir::new("pinned-plan");
        let workflows_dir = tmp.path().join("workflows");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&workflows_dir).unwrap();
        fs::create_dir_all(&repo).unwrap();
        fs::write(workflows_dir.join("plan.toml"), PLAN).unwrap();
        let backend = Arc::new(RecordingStubBackend::new("codex"));
        let mut registry = BackendRegistry::new();
        registry.register(backend.clone());
        let daemon = RunningDaemon::start_with_config_and_registry(
            DaemonOptions {
                bind_addr: Some("127.0.0.1:0".into()),
                data_dir: tmp.path().join("data"),
                config_path: tmp.path().join("config.toml"),
                home_dir: tmp.path().join("home"),
                workflows_dir: Some(workflows_dir),
            },
            Config::default_providers(),
            registry,
        )
        .await
        .unwrap();
        let ws = daemon
            .state
            .db
            .upsert_workspace("repo", repo.to_str().unwrap(), None, None)
            .unwrap();
        let mut f = Self {
            daemon,
            tmp,
            client: reqwest::Client::new(),
            backend,
            start: Value::Null,
        };
        let proof = &f.get("workflows").await[0]["plan_approval"];
        assert_eq!(proof["before_first_write"], true);
        assert_eq!(proof["enforces_definition_pin"], true);
        assert_eq!(proof["definition_sha256"].as_str().unwrap().len(), 64);
        f.start = json!({
            "expected_scope":"global", "expected_definition_sha256":proof["definition_sha256"],
            "workflow_id":"plan", "workspace_id":ws.id, "provider_id":"codex", "model_id":"fixed",
            "user_goal":"Implement a change", "payload":{"task":"test"},
            "approved_plan_md":"Earlier source document", "idempotency_key":"start-unique",
        });
        f
    }

    async fn get(&self, path: &str) -> Value {
        self.client
            .get(format!("{}/api/{path}", self.daemon.base_url))
            .bearer_auth(&self.daemon.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn post(&self, path: &str, body: &Value, status: StatusCode) -> Value {
        let resp = self
            .client
            .post(format!("{}/api/{path}", self.daemon.base_url))
            .bearer_auth(&self.daemon.token)
            .json(body)
            .send()
            .await
            .unwrap();
        let got = resp.status();
        let body: Value = resp.json().await.unwrap();
        assert_eq!(got, status, "{body}");
        body
    }

    async fn wait(&self, run: &Value, status: &str) -> Value {
        wait_for_run_status(
            &self.client,
            &self.daemon.base_url,
            &self.daemon.token,
            run["id"].as_str().unwrap(),
            status,
        )
        .await
    }

    async fn gate(&self, run: &Value) -> String {
        let pending = self.wait(run, "awaiting_decision").await;
        let gate = &pending["open_gate"];
        assert_eq!(gate["drafts"][0]["text"], "Original instruction");
        assert_eq!(gate["gate_revision"], 1);
        gate["answer"]["path"]
            .as_str()
            .unwrap()
            .strip_prefix("/api/")
            .unwrap()
            .to_owned()
    }
}

fn edit(text: &str) -> Value {
    json!({"action":"approve","gate_revision":1,"drafts":[{"id":"plan","text":text}]})
}

#[tokio::test]
async fn only_mandatory_sandboxed_planning_has_a_pin_and_bad_starts_leave_nothing() {
    let f = Fixture::new().await;
    let path = f.tmp.path().join("workflows/plan.toml");
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    for unsafe_plan in [
        PLAN.replacen("read_only", "workspace_write", 1),
        PLAN.replacen("fresh_context = true", "fresh_context = false", 1),
        PLAN.replacen("codex", "another", 1),
        PLAN.replacen("fixed", " default ", 1),
        PLAN.replacen("approve_plan/decision.json", "draft_plan/draft.json", 1),
        PLAN.replacen(
            "[[steps]]",
            "[on_failure]\ncommand = 'echo unsafe'\n[[steps]]",
            1,
        ),
        PLAN.replacen(
            "[[steps]]",
            "[[steps]]\nid='early'\nkind='script'\ntitle='Early'\ncommand='echo unsafe'\n[[steps]]",
            1,
        ),
        PLAN.replace(
            "form = \"edit_text\"",
            "form='edit_text'\nskip_when={source='trigger.json',field='skip',equals=true}",
        ),
    ] {
        fs::write(&path, unsafe_plan).unwrap();
        let catalog = f.get("workflows").await;
        assert_eq!(catalog[0]["id"], "plan");
        assert!(catalog[0].get("plan_approval").is_none());
        f.post("runs", &f.start, invalid).await;
    }
    fs::write(&path, PLAN.replace("Draft a plan", "Changed prompt")).unwrap();
    f.post("runs", &f.start, invalid).await;
    fs::write(&path, PLAN).unwrap();
    for (key, value) in [
        ("expected_definition_sha256", json!("0".repeat(64))),
        ("expected_scope", json!("workspace")),
        ("payload", Value::Null),
        ("lock_provider", json!(true)),
        ("skip_checks", json!(["check"])),
        ("check_commands", json!({"check":"true"})),
        ("worktree", json!({"enabled":false})),
    ] {
        let mut body = f.start.clone();
        body[key] = value;
        f.post("runs", &body, invalid).await;
    }
    let conflict = f
        .client
        .post(format!("{}/api/runs", f.daemon.base_url))
        .bearer_auth(&f.daemon.token)
        .header("Idempotency-Key", "conflicting-key")
        .json(&f.start)
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), invalid);
    assert!(f.daemon.state.db.list_sessions().unwrap().is_empty());
    assert_eq!(f.get("runs").await, json!([]));
    assert!(f.backend.seen.lock().unwrap().is_empty());
    f.daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn planner_retries_before_offering_a_draft_that_cannot_be_approved() {
    let f = Fixture::new().await;
    *f.backend.next_draft.lock().unwrap() =
        Some(r#"{"drafts":[{"id":"proposal","text":"Unusable draft"}]}"#);
    let run = f.post("runs", &f.start, StatusCode::CREATED).await;
    let pending = f.wait(&run, "awaiting_decision").await;
    assert_eq!(pending["open_gate"]["drafts"][0]["id"], "plan");
    {
        let seen = f.backend.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0]
            .context_delta
            .as_deref()
            .unwrap()
            .contains(r#"id "plan""#));
    }
    f.daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn retries_and_approval_use_the_same_run_and_only_the_edited_plan() {
    let f = Fixture::new().await;
    let run = f.post("runs", &f.start, StatusCode::CREATED).await;
    let replay = f.post("runs", &f.start, StatusCode::OK).await;
    assert_eq!(run["id"], replay["id"]);
    let index = f.get("runs").await;
    assert_eq!(index.as_array().unwrap().len(), 1);
    for key in ["idempotency_key", "workspace_id", "workflow_id"] {
        assert_eq!(index[0][key], f.start[key]);
    }
    let mut conflict = f.start.clone();
    conflict["payload"]["task"] = json!("other");
    f.post("runs", &conflict, StatusCode::CONFLICT).await;
    let gate = f.gate(&run).await;
    assert_eq!(f.backend.seen.lock().unwrap().len(), 1);
    let mut stale = edit("obsolete");
    stale["gate_revision"] = json!(2);
    f.post(&gate, &stale, StatusCode::CONFLICT).await;
    for text in [" ".to_owned(), "x".repeat(65536)] {
        f.post(&gate, &edit(&text), StatusCode::UNPROCESSABLE_ENTITY)
            .await;
    }
    f.post(&gate, &edit("Opposite instruction"), StatusCode::OK)
        .await;
    f.wait(&run, "completed").await;
    f.post(&gate, &edit("Late approval"), StatusCode::CONFLICT)
        .await;
    let artifact = f
        .get(&format!(
            "runs/{}/artifacts/steps/approve_plan/latest/decision.json",
            run["id"].as_str().unwrap()
        ))
        .await;
    assert_eq!(artifact["drafts"][0]["text"], "Opposite instruction");
    assert_eq!(artifact["action"], "approve");
    assert_eq!(artifact["auto_skipped"], false);
    {
        let seen = f.backend.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(
            seen[0].sandbox_policy,
            Some(cockpit_core::SandboxPolicy::ReadOnly)
        );
        let writer = seen[1].context_delta.as_deref().unwrap();
        assert!(writer.contains(r#""user_goal""#));
        assert!(!writer.contains("approved_plan_md"));
        for req in &seen[1..] {
            let delta = req.context_delta.as_deref().unwrap();
            assert!(delta.contains("Opposite instruction"));
            assert!(
                !delta.contains("Original instruction")
                    && !delta.contains("Earlier source document")
            );
        }
    }
    fs::write(
        f.tmp.path().join("workflows/plan.toml"),
        PLAN.replace("Draft a plan", "New draft"),
    )
    .unwrap();
    let mut changed = f.start.clone();
    changed["expected_definition_sha256"] =
        f.get("workflows").await[0]["plan_approval"]["definition_sha256"].clone();
    f.post("runs", &changed, StatusCode::CONFLICT).await;
    f.daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn abort_and_missing_decision_file_do_not_start_the_writer() {
    let mut f = Fixture::new().await;
    // Older clients can still use the workflow. They must still answer the gate.
    let mut unpinned = f.start.clone();
    unpinned
        .as_object_mut()
        .unwrap()
        .remove("expected_definition_sha256");
    let run = f.post("runs", &unpinned, StatusCode::CREATED).await;
    let gate = f.gate(&run).await;
    let aborted = f
        .post(
            &gate,
            &json!({"gate_revision":1,"action":"abort"}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(aborted["status"], "aborted");
    assert_eq!(f.backend.seen.lock().unwrap().len(), 1);
    f.start["idempotency_key"] = json!("retry-after-abort");
    let run = f.post("runs", &f.start, StatusCode::CREATED).await;
    let gate = f.gate(&run).await;
    let decision =
        Path::new(run["run_dir"].as_str().unwrap()).join("steps/approve_plan/latest/decision.json");
    fs::create_dir_all(&decision).unwrap();
    f.post(
        &gate,
        &edit("Recover this exact answer"),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await;
    f.wait(&run, "interrupted").await;
    assert_eq!(f.backend.seen.lock().unwrap().len(), 2);
    fs::remove_dir(&decision).unwrap();
    let resume = format!("runs/{}/resume", run["id"].as_str().unwrap());
    f.post(&resume, &json!({}), StatusCode::OK).await;
    f.wait(&run, "completed").await;
    let saved: Value = serde_json::from_slice(&fs::read(decision).unwrap()).unwrap();
    assert_eq!(saved["drafts"][0]["text"], "Recover this exact answer");
    f.daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn provider_roles_keep_the_catalog_pin_and_freeze_the_selected_model_across_approval() {
    let f = Fixture::new().await;
    let other = Arc::new(RecordingStubBackend::new("gemini"));
    f.daemon
        .state
        .registry
        .write()
        .unwrap()
        .register(other.clone());
    let definition = PLAN
        .replace(
            r#"title = "Draft""#,
            "title = 'Draft'\nprovider_role = 'planner'\ntier = 'light'",
        )
        .replace(
            r#"title = "Implement""#,
            r#"title = "Implement"
provider_role = "writer"
tier = "heavy"
provider = "codex"
model = "writer-pin"
fresh_context = true"#,
        )
        .replace(
            r#"title = "Review""#,
            r#"title = "Review"
provider_role = "auditor"
tier = "medium"
provider = "codex"
model = "review-pin""#,
        );
    fs::write(f.tmp.path().join("workflows/plan.toml"), definition).unwrap();
    let catalog = f.get("workflows").await;
    assert_eq!(catalog[0]["steps"][2]["provider_role"], "writer");
    let mut body = f.start.clone();
    body["provider_roles"] = json!({"writer":"gemini"});
    // Existing clients must review the new role declarations before launching.
    f.post("runs", &body, StatusCode::UNPROCESSABLE_ENTITY)
        .await;
    body["expected_definition_sha256"] = catalog[0]["plan_approval"]["definition_sha256"].clone();
    let mut unsafe_body = body.clone();
    unsafe_body["provider_roles"] = json!({"planner":"codex"});
    f.post("runs", &unsafe_body, StatusCode::UNPROCESSABLE_ENTITY)
        .await;
    let set_heavy = |model| {
        let mut config = f.daemon.state.config.write().unwrap();
        let tiers = &mut config.providers.get_mut("gemini").unwrap().tiers;
        std::mem::replace(&mut tiers.heavy, model)
    };
    let original = set_heavy(None).unwrap();
    f.post("runs", &body, StatusCode::UNPROCESSABLE_ENTITY)
        .await;
    assert!(f.daemon.state.db.list_sessions().unwrap().is_empty());
    set_heavy(Some(original.clone()));

    let run = f.post("runs", &body, StatusCode::CREATED).await;
    let gate = f.gate(&run).await;
    set_heavy(Some("changed-after-launch".into()));
    let replay = f.post("runs", &body, StatusCode::OK).await;
    assert_eq!(replay["id"], run["id"]);
    for different in [json!({}), json!({"writer":"codex"})] {
        let mut conflict = body.clone();
        conflict["provider_roles"] = different;
        f.post("runs", &conflict, StatusCode::CONFLICT).await;
    }
    f.post(&gate, &edit("Approved"), StatusCode::OK).await;
    f.wait(&run, "completed").await;
    {
        let seen = f.backend.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].model_id, "fixed");
        assert_eq!(seen[1].model_id, "review-pin");
        let writer = other.seen.lock().unwrap();
        assert_eq!(writer.len(), 1);
        assert_eq!(writer[0].model_id, original);
    }
    f.daemon.shutdown().await.unwrap();
}
