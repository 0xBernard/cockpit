use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

#[tokio::test]
async fn trigger_preflight_and_dispatch_use_the_same_guarded_tools() {
    let root = std::env::temp_dir().join(format!("cockpit-guarded-{}", new_id()));
    fs::create_dir_all(root.join("repo")).unwrap();
    fs::create_dir_all(root.join("workflows")).unwrap();
    fs::write(root.join("repo/PRIVATE_WORKSPACE_FILE"), "private").unwrap();
    let cli = root.join("inference");
    fs::write(
        &cli,
        r#"#!/bin/sh
set -e
test -z "$COCKPIT_BASE_REPO_ROOT"
test -z "$USER_WORKSPACE_SECRET"
test ! -e PRIVATE_WORKSPACE_FILE
cat >/dev/null
echo "$@" >> "$0.args"
case "$1" in
  exec)
    echo '{"type":"item.completed","item":{"type":"agent_message","text":"done"}}'
    echo '{"type":"turn.completed"}' ;;
  -p)
    echo '{"type":"result","subtype":"success","is_error":false,"result":"done"}' ;;
  *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();

    let db = Arc::new(CockpitDb::open_in_memory().unwrap());
    let ws = db
        .upsert_workspace("repo", root.join("repo").to_str().unwrap(), None, None)
        .unwrap();
    let mut config = Config::default_providers();
    let mut registry = BackendRegistry::new();
    for name in ["codex", "claude"] {
        let p = config.providers.get_mut(name).unwrap();
        p.enabled = true;
        p.binary = Some(cli.clone());
        let (backend, _) = ScriptedBackend::new(name, |_, _| panic!("unexpected native call"));
        registry.register(backend);
    }
    config.providers.get_mut("claude").unwrap().binary = Some("relative".into());
    let host = config.workspaces.entry(ws.id.clone()).or_default();
    host.permission_profile = Some("workspace_edit_supervised".into());
    host.env
        .insert("USER_WORKSPACE_SECRET".into(), "private".into());
    host.guarded_cli_workflows.push("other-workflow".into());
    let cfg = Arc::new(RwLock::new(config));
    let sink = RecordingSink::new();
    let runner = PipelineRunner::new(
        db.clone(),
        Arc::new(TurnExecutor::new(db.clone())),
        cfg.clone(),
        Arc::new(RwLock::new(registry)),
        root.clone(),
        Some(root.join("workflows")),
    )
    .with_event_sink(sink.clone());
    let def = WorkflowDefinition::parse_toml(
        r#"
id = "document-change"
title = "Update a document"
[[steps]]
id = "prepare"
kind = "skill"
title = "Write"
prompt = "Update the document"
sandbox = "workspace_write"
provider = "codex"
model = "test-writer"
[[steps]]
id = "check-text"
kind = "skill"
title = "Check"
prompt = "Check the document"
sandbox = "read_only"
fresh_context = true
provider = "claude"
model = "test-reader"
"#,
    )
    .unwrap();
    let req = StartWorkflowRequest {
        workspace_id: Some(ws.id.clone()),
        workflow_id: def.id.clone(),
        provider_id: "codex".into(),
        model_id: "launch".into(),
        user_goal: "Update a document".into(),
        trigger_dedupe_key: Some("guarded".into()),
        trigger_payload_json: Some("{}".into()),
        ..Default::default()
    };
    let start = || runner.start_custom_definition(def.clone(), req.clone());
    // Without an exact match, neither native backend enforces the explicit policy.
    let blocked = start().unwrap_err();
    assert!(blocked.to_string().contains("cannot enforce"), "{blocked}");
    cfg.write()
        .unwrap()
        .workspaces
        .get_mut(&ws.id)
        .unwrap()
        .guarded_cli_workflows
        .push(def.id.clone());
    let relative = start().unwrap_err();
    assert!(
        relative.to_string().contains("absolute provider binary"),
        "{relative}"
    );
    cfg.write()
        .unwrap()
        .providers
        .get_mut("claude")
        .unwrap()
        .binary = Some(cli.clone());
    let mut network = def.clone();
    if let WorkflowStepDef::Skill { network, .. } = &mut network.steps[0] {
        *network = true;
    }
    let rejected = runner
        .start_custom_definition(network, req.clone())
        .unwrap_err();
    assert!(
        rejected.to_string().contains("cannot grant network access"),
        "{rejected}"
    );
    assert!(db.list_sessions().unwrap().is_empty());
    for (label, standard, until, tier) in [
        ("inherit", false, None, None),
        ("standard", true, None, Some("default")),
        (
            "fast",
            false,
            Some("2099-01-01T00:00:00Z"),
            Some("priority"),
        ),
        (
            "expired",
            false,
            Some("2000-01-01T00:00:00Z"),
            Some("default"),
        ),
    ] {
        let mut req = req.clone();
        req.trigger_dedupe_key = Some(format!("guarded-{label}"));
        req.codex_standard_speed = standard;
        req.codex_fast_until = serde_json::from_value(serde_json::json!(until)).unwrap();
        let run = runner.start_custom_definition(def.clone(), req).unwrap();
        wait_for_run_status(&db, &sink, &run.id, "completed").await;
        let args = fs::read_to_string(cli.with_extension("args")).unwrap();
        fs::remove_file(cli.with_extension("args")).unwrap();
        let calls = args.lines().collect::<Vec<_>>();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].contains("--ephemeral"));
        assert_eq!(
            calls[0].matches("service_tier=").count(),
            usize::from(tier.is_some())
        );
        if let Some(tier) = tier {
            assert!(
                calls[0].contains(&format!(r#"-c service_tier="{tier}" -"#)),
                "{label}"
            );
        }
        assert!(calls[1].contains("--model=test-reader"));
        assert!(!calls[1].contains("service_tier="));
    }
    fs::remove_dir_all(root).unwrap();
}
