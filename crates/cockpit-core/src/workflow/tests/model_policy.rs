use super::*;

const FLOW: &str = r#"
id = "pinned"
title = "Provider policy"
[[steps]]
kind = "gate"
id = "approve"
title = "Confirm"
[[steps]]
kind = "skill"
id = "run"
title = "Execute"
prompt = "Review"
provider = "codex"
provider_role = "writer"
model = "allowed"
tier = "medium"
sandbox = "read_only"
"#;

#[test]
fn raw_choices_are_checked_before_lock_and_role_rewrites() {
    let (backend, calls) = correctness::recording_backend(&[]);
    let (db, _, runner, _, ws, sid) = setup_harness(backend);
    for (pin, forbidden) in [
        ("codex", "claude-work"),
        ("allowed", "claude-opus-5-5"),
        ("allowed", "claude-sonnet-5-5"),
        ("allowed", "opencode-go/claude-haiku-5-5"),
    ] {
        let raw = FLOW.replace(pin, forbidden);
        assert!(WorkflowDefinition::parse_toml_unexpanded(&raw).is_err());
        let def: WorkflowDefinition = toml::from_str(&raw).unwrap();
        assert!(def.validate(None).is_err());
        assert!(def.to_pretty_toml().is_err());
        for lock in [true, false] {
            let mut request = correctness::request(&sid, "pinned");
            request.lock_provider = lock;
            if !lock {
                request
                    .provider_roles
                    .insert("writer".into(), "codex".into());
            }
            let result = runner.start_custom_definition(def.clone(), request);
            assert!(
                matches!(result, Err(WorkflowError::InvalidDefinition(ref reason)) if reason.starts_with("model_policy:"))
            );
        }
    }
    let def = WorkflowDefinition::parse_toml(FLOW).unwrap();
    for (provider, model, role) in [
        ("claude", "allowed", None),
        ("codex", "anthropic/sonnet", None),
        ("codex", "retired-catalog-alias", None),
        ("codex", "default", None),
        ("codex", "allowed", Some("personal-claude")),
    ] {
        let mut request = correctness::request(&sid, "pinned");
        request.provider_id = provider.into();
        request.model_id = model.into();
        if let Some(role) = role {
            request.provider_roles.insert("writer".into(), role.into());
        }
        assert!(
            matches!(runner.start_custom_definition(def.clone(), request),
            Err(WorkflowError::InvalidDefinition(ref reason)) if reason.starts_with("model_policy:"))
        );
    }
    assert_eq!(db.get_session_meta(&sid).unwrap().unwrap().message_count, 0);
    assert!(calls.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn frozen_policy_rejection_preserves_gate_and_interrupted_run_until_abort() {
    let (backend, calls) = correctness::recording_backend(&[]);
    let (db, _, runner, _, ws, sid) = setup_harness(backend);
    let workspace = db.list_workspaces().unwrap().remove(0);
    let def: WorkflowDefinition =
        toml::from_str(&FLOW.replace("allowed", "opencode-go/claude-haiku-5-5")).unwrap();
    for gated in [false, true] {
        let run = db
            .create_workflow_run(
                &sid,
                &workspace.id,
                &def.id,
                &def.title,
                &serde_json::to_string(&def).unwrap(),
                "frozen",
                "Old run",
            )
            .unwrap();
        if gated {
            db.create_workflow_step_run(
                &run.id,
                &sid,
                0,
                "approve",
                "Confirm",
                "gate",
                1,
                false,
                None,
                "awaiting_decision",
                None,
                None,
                None,
            )
            .unwrap();
            db.set_workflow_run_state(&run.id, "awaiting_decision", 0, None, None)
                .unwrap();
        } else {
            assert_eq!(db.recover_interrupted_workflow_runs().unwrap(), 1);
        }
        let saved = db.get_workflow_run(&run.id).unwrap().unwrap();
        let result = if gated {
            runner.decide_gate(&run.id, GateDecision::Approve { note: None })
        } else {
            runner.resume_interrupted_run(&run.id)
        };
        assert!(
            matches!(result, Err(WorkflowError::InvalidDefinition(ref reason)) if reason.starts_with("model_policy:")),
            "{result:?}"
        );
        assert_eq!(db.get_workflow_run(&run.id).unwrap().unwrap(), saved);
        let aborted = if gated {
            runner.decide_gate(&run.id, GateDecision::Abort { note: None })
        } else {
            runner.abort_run(&run.id, None)
        }
        .unwrap();
        assert_eq!(aborted.status, "aborted");
    }
    assert!(calls.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn trigger_rejects_retired_configuration_and_event_overrides() {
    let trigger = r#"
id = "pull"
workflow_id = "job"
[trigger]
command = "poll"
workspace_id = "workspace"
provider = "gemini"
model = "claude-sonnet-5-5"
"#;
    assert!(StandaloneTriggerDef::parse_toml(trigger).is_err());
    for field in [
        r#""provider_id":"claude""#,
        r#""model_id":"opencode-go/claude-haiku-5-5""#,
        r#""provider_roles":{"writer":"claude-work"}"#,
    ] {
        let event = format!(r#"{{"fire":true,"dedupe_key":"1","user_goal":"check",{field}}}"#);
        assert!(parse_trigger_stdout(&event)
            .unwrap_err()
            .starts_with("model_policy:"));
    }
}
