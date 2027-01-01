use super::*;

const REVIEW: &str = r#"
id = "audit"
title = "Audit"
[review_fallback]
provider = "codex"
tier = "medium"
[[steps]]
id = "review"
kind = "skill"
title = "Review"
prompt = "Review the changes"
provider_role = "reviewer"
sandbox = "read_only"
fresh_context = true
output = { file = "findings.json", schema = "findings" }
"#;

#[test]
fn review_fallback_round_trips_authored_and_resolved_models() {
    for selection in [
        "tier = 'medium'",
        "model = 'fixed'",
        "tier = 'medium'\nmodel = 'fixed'",
    ] {
        let raw = REVIEW.replace("tier = \"medium\"", selection);
        let def = WorkflowDefinition::parse_toml(&raw).unwrap();
        def.validate(None).unwrap();
        let saved = def.to_pretty_toml().unwrap();
        assert_eq!(WorkflowDefinition::parse_toml(&saved).unwrap(), def);
    }
    let legacy = WorkflowDefinition::parse_toml(WORKFLOW).unwrap();
    assert!(!serde_json::to_string(&legacy)
        .unwrap()
        .contains("review_fallback"));
    assert!(!legacy.to_pretty_toml().unwrap().contains("review_fallback"));
}

#[test]
fn review_fallback_requires_explicit_routing_and_an_isolated_review() {
    for (from, to) in [
        ("provider = \"codex\"", "provider = ' '"),
        ("tier = \"medium\"", ""),
        ("tier = \"medium\"", "model = 'default'"),
        ("tier = \"medium\"", "model = ' '"),
        ("id = \"review\"", "id = 'draft_plan'"),
        ("provider_role = \"reviewer\"", ""),
        ("reviewer", "builder"),
        ("read_only", "workspace_write"),
        ("fresh_context = true", ""),
        (
            "fresh_context = true",
            "fresh_context = true\nnetwork = true",
        ),
        (
            "fresh_context = true",
            "fresh_context = true\nside_effecting = true",
        ),
        (
            "fresh_context = true",
            "fresh_context = true\ncaptures_plan = true",
        ),
        ("schema = \"findings\"", "schema = 'json_object'"),
    ] {
        let bad = WorkflowDefinition::parse_toml(&REVIEW.replace(from, to)).unwrap();
        assert!(bad.validate(None).unwrap_err().contains("review_fallback"));
        assert!(bad
            .validate_all(None)
            .iter()
            .any(|issue| issue.field.as_deref() == Some("review_fallback")
                && issue.severity == "error"));
    }
    assert!(WorkflowDefinition::parse_toml(&REVIEW.replace("tier =", "unknown =")).is_err());
}

const WORKFLOW: &str = r#"
id = "digest"
title = "Digest"
[[steps]]
id = "draft"
kind = "skill"
title = "Draft"
sandbox = "read_only"
prompt = "Draft the digest"
provider = "codex"
provider_role = "copy-editor"
model = "fixed"
tier = "heavy"
[[steps]]
id = "proof"
kind = "skill"
title = "Proofread"
sandbox = "read_only"
prompt = "Proofread the draft"
provider_role = "copy-editor"
model = "other"
tier = "light"
"#;

#[test]
fn provider_roles_round_trip_and_reject_invalid_declarations() {
    let source = format!("{WORKFLOW}\nverify = 'echo ok'");
    let def = WorkflowDefinition::parse_toml_unexpanded(&source).unwrap();
    let saved = def.to_pretty_toml().unwrap();
    assert_eq!(
        WorkflowDefinition::parse_toml_unexpanded(&saved).unwrap(),
        def
    );
    let expanded = WorkflowDefinition::parse_toml(&saved).unwrap();
    assert_eq!(expanded.steps.len(), 3);
    assert_eq!(
        WorkflowStepSummary::from(&expanded.steps[1])
            .provider_role
            .as_deref(),
        Some("copy-editor")
    );
    for role in ["", " ", "a/b", " invalid", ".role"] {
        let bad = WorkflowDefinition::parse_toml(&WORKFLOW.replace("copy-editor", role)).unwrap();
        assert!(bad.validate(None).unwrap_err().contains("provider_role"));
    }
    let legacy =
        WorkflowDefinition::parse_toml(&WORKFLOW.replace("provider_role = \"copy-editor\"", ""))
            .unwrap();
    assert!(!serde_json::to_string(&legacy)
        .unwrap()
        .contains("provider_role"));
}

#[tokio::test]
async fn provider_roles_fail_before_work_starts_and_preserve_pins_by_default() {
    let (backend, calls) = correctness::recording_backend(&[]);
    let (db, _, runner, sink, ws, sid) = setup_harness(backend);
    let def = WorkflowDefinition::parse_toml(WORKFLOW).unwrap();
    let request = |role: &str, provider: &str| StartWorkflowRequest {
        provider_roles: [(role.into(), provider.into())].into(),
        ..correctness::request(&sid, "digest")
    };
    let mut locked = request("copy-editor", "codex");
    locked.lock_provider = true;
    let mut managed = request("copy-editor", "codex");
    managed.session_id.clear();
    managed.trigger_dedupe_key = Some("claim".into());
    managed.trigger_payload_json = Some(r#"{"cockpit_deadline_v1":"2099-12-31T23:59:59Z"}"#.into());
    for req in [
        locked,
        managed,
        request("unknown", "codex"),
        request("copy-editor", " "),
    ] {
        assert!(matches!(
            runner.start_custom_definition(def.clone(), req),
            Err(WorkflowError::InvalidDefinition(_))
        ));
    }
    let missing_tier =
        WorkflowDefinition::parse_toml(&WORKFLOW.replace("tier = \"light\"", "")).unwrap();
    assert!(matches!(
        runner.start_custom_definition(missing_tier, request("copy-editor", "codex")),
        Err(WorkflowError::InvalidDefinition(_))
    ));
    assert!(matches!(
        runner.start_custom_definition(def.clone(), request("copy-editor", "unknown")),
        Err(WorkflowError::ProviderUnavailable(_))
    ));
    assert!(calls.lock().unwrap().is_empty());

    let mut default_request = correctness::request(&sid, "digest");
    default_request.trigger_payload_json =
        Some(r#"{"provider_roles":{"copy-editor":"bogus"}}"#.into());
    let run = runner
        .start_custom_definition(def, default_request)
        .unwrap();
    wait_for_run_status(&db, &sink, &run.id, "completed").await;
    let seen = calls.lock().unwrap();
    assert_eq!(seen[0].model_id, "fixed");
    assert_eq!(seen[1].model_id, "other");
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn provider_roles_from_poll_override_every_matching_step_by_tier() {
    let (backend, calls) = correctness::recording_backend(&[]);
    let (db, _, runner, sink, ws, _) = setup_harness(backend);
    let root = ws.parent().unwrap();
    let workflows = root.join("workflows");
    std::fs::create_dir_all(workflows.join("triggers")).unwrap();
    std::fs::write(workflows.join("digest.toml"), WORKFLOW).unwrap();
    let poll = write_test_script(
        root,
        "poll",
        "if not \"%COCKPIT_PROVIDER_ROLES_VERSION%\"==\"1\" exit /b 1\r\ntype event",
        "test \"$COCKPIT_PROVIDER_ROLES_VERSION\" = 1 && cat event",
    );
    std::fs::write(
        workflows.join("triggers/pull.toml"),
        format!(
            r#"
id = "pull"
title = "Pull"
[trigger]
kind = "script"
command = {}
every_minutes = 15
workspace_id = "{}"
provider = "codex"
model = "run-model"
allowed_workflows = ["digest"]
enabled = true
"#,
            serde_json::to_string(&poll).unwrap(),
            db.list_workspaces().unwrap()[0].id
        ),
    )
    .unwrap();
    let event = serde_json::json!({
        "fire":true, "user_goal":"Prepare a digest", "dedupe_key":"digest-1",
        "workflow_id":"digest", "provider_roles":{"copy-editor":"codex"}
    });
    // A valid poll configuration cannot authorize a retired override. The
    // rejected event must not consume the dedupe key or create a session.
    let sessions_before = db.list_sessions().unwrap().len();
    for (field, value) in [
        ("provider_id", serde_json::json!("claude-work")),
        (
            "model_id",
            serde_json::json!("opencode-go/claude-haiku-5-5"),
        ),
        ("model_id", serde_json::json!("retired-catalog-alias")),
        (
            "provider_roles",
            serde_json::json!({"copy-editor":"claude"}),
        ),
    ] {
        let mut denied = event.clone();
        denied[field] = value;
        std::fs::write(ws.join("event"), denied.to_string()).unwrap();
        let tick = runner.tick_trigger("pull").await.unwrap();
        assert!(tick.fired_run_ids.is_empty(), "{tick:?}");
        assert!(
            tick.skipped_reasons
                .iter()
                .any(|why| why.starts_with("model_policy:")),
            "{tick:?}"
        );
        assert_eq!(db.list_sessions().unwrap().len(), sessions_before);
        assert!(calls.lock().unwrap().is_empty());
    }
    std::fs::write(ws.join("event"), event.to_string()).unwrap();
    let tick = runner.tick_trigger("pull").await.unwrap();
    assert_eq!(tick.fired_run_ids.len(), 1, "{tick:?}");
    let run = wait_for_run_status(&db, &sink, &tick.fired_run_ids[0], "completed").await;
    let saved: WorkflowDefinition = serde_json::from_str(&run.definition_json).unwrap();
    let config = Config::default_providers();
    let seen = calls.lock().unwrap();
    assert_eq!(seen.len(), 2);
    for (idx, tier) in ["heavy", "light"].into_iter().enumerate() {
        let expected = config.providers["codex"].tiers.resolve(tier).unwrap();
        assert_eq!(seen[idx].model_id, expected);
        let WorkflowStepDef::Skill {
            provider, model, ..
        } = &saved.steps[idx]
        else {
            panic!()
        };
        assert_eq!(provider.as_deref(), Some("codex"));
        assert_eq!(model.as_deref(), Some(expected));
    }
    let _ = std::fs::remove_dir_all(root);
}
