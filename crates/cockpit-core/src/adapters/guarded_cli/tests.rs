use super::*;
use crate::{permissions::PermissionProfile, ApprovalPolicy, Mode, SessionId};
use std::os::unix::fs::PermissionsExt;

#[test]
fn only_structured_file_requests_are_interpreted() {
    assert!(requested(r#"{"items":[],"tree":"a"}"#).unwrap().is_none());
    assert!(requested(r#"{"cockpit_tools":[]}"#).is_err());
    assert!(
        requested(r#"{"cockpit_tools":[{"name":"Read","arguments":{"file_path":"test"}}]}"#)
            .unwrap()
            .is_some()
    );
}

async fn exercise(sandbox: SandboxPolicy, scope: Option<&str>, limit: Option<ToolLimitBehavior>) {
    let tmp = Scratch(std::env::temp_dir().join(format!("host-cli-test-{}", uuid::Uuid::now_v7())));
    let ws = tmp.0.join("work");
    fs::create_dir_all(ws.join(".git")).unwrap();
    fs::create_dir_all(ws.join(".github/workflows")).unwrap();
    fs::write(ws.join("test.txt"), "before").unwrap();
    std::os::unix::fs::symlink(&tmp.0, ws.join("link")).unwrap();
    let binary = tmp.0.join("model");
    let calls = json!({"cockpit_tools":[
        {"name":"Edit","arguments":{"file_path":"test.txt","old_string":"before","new_string":"edited"}},
        {"name":"Write","arguments":{"file_path":"../no","content":"bad"}},
        {"name":"Write","arguments":{"file_path":"link/no","content":"bad"}},
        {"name":"Write","arguments":{"file_path":".git/config","content":"bad"}},
        {"name":"Write","arguments":{"file_path":"denied","content":"bad"}},
        {"name":"Write","arguments":{"file_path":".github/workflows/build.yml","content":"bad"}},
        {"name":"Bash","arguments":{"command":"exit 1"}},
        {"name":"Read","arguments":{"file_path":"test.txt"}}
    ]});
    let answer = |result: &str| json!({"type":"item.completed","item":{"type":"agent_message","text":result}});
    let code = format!(
        r#"#!/bin/sh
set -e
test -z "$USER_WORKSPACE_SECRET"
test ! -e test.txt
if /usr/bin/grep -q '"exchanges":\[\]' ; then
  echo '{}'
else
  echo '{}'
fi
echo '{{"type":"turn.completed"}}'
"#,
        answer(&calls.to_string()),
        answer("done")
    );
    fs::write(&binary, code).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let cfg = ProviderConfig {
        transport: "codex_cli".into(),
        binary: Some(binary),
        enabled: true,
        ..Default::default()
    };
    let backend = for_workflow(
        crate::adapters::build_backend_for_config("codex", &cfg).unwrap(),
        &cfg,
    )
    .unwrap();
    let mut policy = PermissionProfile::workspace_edit_supervised();
    policy.protected_paths.push("denied".into());
    let mut req = TurnRequest {
        session_id: SessionId("s1".into()),
        provider_session_id: None,
        model_id: "test".into(),
        mode: Mode::Work,
        approval_policy: ApprovalPolicy::Manual,
        sandbox_policy: Some(sandbox),
        network_access: false,
        structured_output: false,
        workspace_root: Some(ws.clone()),
        seed_prefix: None,
        context_delta: None,
        history: vec![],
        user_text: "test".into(),
        attachments: vec![],
        mcp_binding: None,
        team: None,
        approvals: None,
        code_index: None,
        review_checks: Default::default(),
        tools: crate::tools::builtin_specs(),
        reasoning_effort: None,
        codex_fast_until: None,
        codex_standard_speed: false,
        env: [("USER_WORKSPACE_SECRET".into(), "private".into())].into(),
        timeouts: None,
        tool_limits: limit.map(|on_limit| crate::config::ToolLimitPolicy {
            max_rounds: Some(7),
            on_limit: Some(on_limit),
        }),
        permission_profile: Some(policy),
        permission_overrides: None,
        milestone_id: None,
        delegation_id: None,
        delegation_depth: 0,
    };
    if let Some(scope) = scope {
        req.env.insert("COCKPIT_WRITE_SCOPE".into(), scope.into());
    }
    let mut h = backend.send_turn(req).await.unwrap();
    let mut failed = vec![];
    let mut answer = String::new();
    let mut completed = false;
    while let Some(event) = h.events.recv().await {
        match event {
            TurnEvent::ToolCallResult { is_error, .. } => failed.push(is_error),
            TurnEvent::TextDelta { text } => answer.push_str(&text),
            TurnEvent::TurnError { message, .. } => {
                assert_eq!(limit, Some(ToolLimitBehavior::Fail), "{message}");
                assert!(message.contains("file operation limit"));
                assert_eq!(failed.len(), 7);
                return;
            }
            TurnEvent::TurnComplete { .. } => completed = true,
            _ => {}
        }
    }
    let blocked = sandbox == SandboxPolicy::ReadOnly || scope.is_some();
    assert!(completed);
    assert_ne!(limit, Some(ToolLimitBehavior::Fail));
    let mut expected = vec![blocked, true, true, true, true, true, true];
    if limit != Some(ToolLimitBehavior::FinalSynthesis) {
        expected.push(false);
    }
    assert_eq!(failed, expected);
    assert_eq!(answer, "done");
    assert_eq!(
        fs::read_to_string(ws.join("test.txt")).unwrap(),
        if blocked { "before" } else { "edited" }
    );
    assert!(
        !tmp.0.join("no").exists()
            && !ws.join(".git/config").exists()
            && !ws.join(".github/workflows/build.yml").exists()
            && !ws.join("denied").exists()
    );
}

#[tokio::test]
async fn writes_are_confined_to_unprotected_workspace_files() {
    exercise(SandboxPolicy::WorkspaceWrite, None, None).await
}
#[tokio::test]
async fn read_only_cannot_write_even_with_writable_profile() {
    exercise(SandboxPolicy::ReadOnly, None, None).await
}
#[tokio::test]
async fn task_write_scope_further_restricts_writable_steps() {
    exercise(SandboxPolicy::WorkspaceWrite, Some(r#"["allowed"]"#), None).await
}
#[tokio::test]
async fn batch_operations_count_individually_toward_the_host_limit() {
    for behavior in [
        ToolLimitBehavior::Fail,
        ToolLimitBehavior::FinalSynthesis,
        ToolLimitBehavior::WarnOnly,
    ] {
        exercise(SandboxPolicy::WorkspaceWrite, None, Some(behavior)).await;
    }
}
#[test]
fn usage_covers_all_file_rounds() {
    let mut totals = Usage::default();
    assert!(totals.report().is_none());
    totals.add(&json!({"input_tokens":20,"output_tokens":4,"cached_input_tokens":6}));
    totals.add(&json!({"input_tokens":19,"cached_input_tokens":5}));
    assert_eq!(totals.0, [Some(39), Some(4), Some(11), None]);
}
