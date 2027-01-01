use super::super::tests::sample_request;
use super::*;

fn fixture() -> PrivateHome {
    let tmp = std::env::temp_dir().join(crate::store::new_id());
    fs::create_dir(&tmp).unwrap();
    PrivateHome(tmp.canonicalize().unwrap())
}

fn request(root: &Path, sandbox: SandboxPolicy) -> TurnRequest {
    let mut req = sample_request(Mode::Work, Some(sandbox), None);
    req.tools = crate::tools::builtin_specs();
    req.workspace_root = Some(root.to_owned());
    let mut profile = PermissionProfile::workspace_edit_supervised();
    profile.protected_paths.push("private/**".into());
    req.permission_profile = Some(profile);
    prepare(&mut req).unwrap();
    req
}

#[test]
fn fast_override_only_applies_to_the_current_guarded_turn() {
    let mut req = sample_request(Mode::Work, Some(SandboxPolicy::ReadOnly), None);
    let params = |req: &TurnRequest| turn_params(req, "thread", Some("high"));
    assert!(params(&req).get("serviceTierForTurn").is_none());
    req.codex_standard_speed = true;
    let normal = params(&req);
    assert_eq!(normal["serviceTierForTurn"], "default");
    assert!(normal.get("serviceTier").is_none());
    req.codex_fast_until = serde_json::from_value(json!("2099-01-01T00:00:00Z")).unwrap();
    let fast = params(&req);
    assert_eq!(fast["serviceTierForTurn"], "priority");
    assert!(fast.get("serviceTier").is_none());
    assert_eq!(fast["effort"], "high");
    req.codex_standard_speed = false;
    req.codex_fast_until = serde_json::from_value(json!("2000-01-01T00:00:00Z")).unwrap();
    assert_eq!(params(&req), normal);
}

#[tokio::test]
async fn guarded_tools_honor_scope_protected_search_and_readonly() {
    let f = fixture();
    let root = &f.0;
    fs::create_dir(root.join("private")).unwrap();
    fs::write(root.join("private/data"), "marker hidden").unwrap();
    fs::write(root.join("public"), "marker visible").unwrap();
    symlink("private/data", root.join("alias")).unwrap();
    let req = request(root, SandboxPolicy::WorkspaceWrite);
    let (tx, _rx) = tokio::sync::mpsc::channel(48);
    for path in [
        "../outside",
        ".git/config",
        ".env.local",
        ".github/workflows/pre.yml",
        "alias",
        "private/new",
        "auth.json",
    ] {
        let r = tool(
            &req,
            &tx,
            &json!({"tool":"Write","callId":"1","arguments":{"file_path":path,"content":"bad"}}),
        )
        .await
        .unwrap();
        assert_eq!(r["success"], false, "{path}");
    }
    let r = tool(
        &req,
        &tx,
        &json!({"tool":"Read","callId":"2","arguments":{"file_path":"alias"}}),
    )
    .await
    .unwrap();
    assert_eq!(r["success"], false);
    for (name, pattern) in [("Glob", "**/*"), ("Grep", "marker")] {
        let r = tool(
            &req,
            &tx,
            &json!({"tool":name,"callId":"3","arguments":{"pattern":pattern}}),
        )
        .await
        .unwrap();
        let found = r["contentItems"][0]["text"].as_str().unwrap();
        assert!(
            found.contains("public") && !found.contains("private") && !found.contains("hidden"),
            "{found}"
        );
    }
    let edit = json!({"tool":"Edit","callId":"4","arguments":{"file_path":"public","old_string":"visible","new_string":"updated"}});
    assert_eq!(tool(&req, &tx, &edit).await.unwrap()["success"], true);
    let mut scoped = request(root, SandboxPolicy::WorkspaceWrite);
    scoped
        .env
        .insert("COCKPIT_WRITE_SCOPE".into(), r#"["src"]"#.into());
    fs::create_dir(root.join("src")).unwrap();
    symlink("../public", root.join("src/alias")).unwrap();
    for (file, allowed) in [
        ("src-new/file", false),
        ("src/alias", false),
        ("src/test", true),
    ] {
        let result = tool(
            &scoped,
            &tx,
            &json!({"tool":"Write","callId":"scope","arguments":{"file_path":file,"content":"ok"}}),
        )
        .await
        .unwrap();
        assert_eq!(result["success"], allowed, "{file}");
    }
    let mut ro = request(root, SandboxPolicy::ReadOnly);
    assert_eq!(tool(&ro, &tx, &edit).await, Err(POLICY));
    assert_eq!(
        tool(&req, &tx, &json!({"tool":"shell","callId":"5"})).await,
        Err(POLICY)
    );
    assert_eq!(
        fs::read_to_string(root.join("private/data")).unwrap(),
        "marker hidden"
    );
    ro.network_access = true;
    assert_eq!(prepare(&mut ro), Err(POLICY));
}

async fn replay(account: &str, events: Vec<Value>) -> Result<String> {
    replay_with(account, events, None).await
}

async fn replay_with(
    account: &str,
    events: Vec<Value>,
    replacement: Option<(usize, Value)>,
) -> Result<String> {
    replay_policy(account, events, replacement, None).await
}

async fn replay_policy(
    account: &str,
    events: Vec<Value>,
    replacement: Option<(usize, Value)>,
    budget: Option<crate::config::ToolLimitPolicy>,
) -> Result<String> {
    let f = fixture();
    let mut req = request(&f.0, SandboxPolicy::ReadOnly);
    req.tool_limits = budget;
    let mut frames = vec![
        json!({"id":1,"result":{}}),
        json!({"id":2,"result":{"account":{"type":account}}}),
        json!({"id":3,"result":{"thread":{"id":"t"},"sandbox":{"type":"readOnly","networkAccess":false},
            "cwd":f.0,"model":req.model_id,"modelProvider":"openai","approvalPolicy":"never"}}),
        json!({"id":4,"result":{"turn":{"id":"v"}}}),
    ];
    if let Some((id, response)) = replacement {
        frames[id - 1] = response;
    }
    frames.extend(events);
    let messages = frames
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg("printf '%s\\n' \"$1\"; cat >/dev/null")
        .arg("fixture")
        .arg(messages)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut wire = Wire::new(&mut child, PROTOCOL, POLICY, rpc_failure).unwrap();
    let (tx, _rx) = tokio::sync::mpsc::channel(20);
    let watchdog = ActivityWatchdog::from_deadline(
        &TimeoutsConfig::default().resolve_provider_deadline("codex", None, None),
    );
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        run(&mut wire, &f.0, &req, None, &tx, &watchdog),
    )
    .await
    .unwrap();
    drop(wire);
    child.wait().await.unwrap();
    result
}

#[tokio::test]
async fn guarded_protocol_requires_subscription_bound_tool_calls_and_completed_answer() {
    let end = json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"v","status":"completed"}}});
    let mut answer = json!({"method":"item/completed","params":{"threadId":"t","turnId":"v","item":{"type":"agentMessage","phase":"commentary","text":"ok"}}});
    assert_eq!(replay("apiKey", vec![]).await, Err(LOGIN));
    assert_eq!(
        replay("chatgpt", vec![answer.clone(), end.clone()]).await,
        Err("outcome_missing")
    );
    let mut call = json!({"method":"item/tool/call","id":9,"params":{"threadId":"t","turnId":"other","callId":"c","tool":"Read","arguments":{"file_path":"x"}}});
    assert_eq!(replay("chatgpt", vec![call.clone()]).await, Err(POLICY));
    call["params"]["turnId"] = json!("v");
    assert_eq!(
        replay("chatgpt", vec![call.clone(), call.clone()]).await,
        Err(PROTOCOL)
    );
    answer["params"]["item"]["phase"] = json!("final_answer");
    let mut failed = end.clone();
    failed["params"]["turn"]["status"] = json!("failed");
    assert_eq!(
        replay("chatgpt", vec![answer.clone(), failed]).await,
        Err("turn.failed")
    );
    assert_eq!(
        replay("chatgpt", vec![call, answer, end]).await,
        Ok("ok".into())
    );
}

#[tokio::test]
async fn guarded_isolation_only_accepts_matching_terminal_failures() {
    let answer = json!({"method":"item/completed","params":{"threadId":"t","turnId":"v","item":{"type":"agentMessage","phase":"final_answer","text":"ok"}}});
    let end = json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"v","status":"completed"}}});
    let mut pending = json!({"method":"error","params":{"threadId":"t","turnId":"v","willRetry":true,"error":{"codexErrorInfo":"serverOverloaded","message":"sensitive"}}});
    let mut failed = json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"v","status":"failed","error":{"message":"sensitive","codexErrorInfo":"serverOverloaded"}}}});
    let mut wrong_thread = failed.clone();
    wrong_thread["params"]["threadId"] = json!("different");
    let mut wrong_turn = failed.clone();
    wrong_turn["params"]["turn"]["id"] = json!("different");
    assert_eq!(
        replay(
            "chatgpt",
            vec![
                wrong_thread,
                wrong_turn,
                pending.clone(),
                answer,
                end.clone()
            ]
        )
        .await,
        Ok("ok".into())
    );
    pending["params"]["willRetry"] = json!(false);
    assert_eq!(
        replay("chatgpt", vec![pending.clone(), end]).await,
        Err("turn.failed")
    );
    assert_eq!(
        replay("chatgpt", vec![pending, failed.clone()]).await,
        Err("guarded_terminal_upstream")
    );
    failed["params"]["turn"]["error"]["codexErrorInfo"] = json!("sandboxError");
    assert_eq!(replay("chatgpt", vec![failed]).await, Err("turn.failed"));
    assert_eq!(
        terminal_error(&json!({"httpConnectionFailed":{"httpStatusCode":429}})),
        "guarded_terminal_rate_limited"
    );
    assert_eq!(
        terminal_error(&json!({"sandboxError":{"httpStatusCode":503}})),
        "turn.failed"
    );
}

#[test]
fn guarded_missing_login_and_failed_connection_are_distinct() {
    let f = fixture();
    assert_eq!(login_file(&f.0), Err(LOGIN));
    let mut health = BackendHealth {
        reachable: true,
        authenticated: None,
        version: None,
        message: None,
    };
    record_login_check(&mut health, Err(LOGIN));
    assert!(health.reachable);
    assert_eq!(health.authenticated, Some(false));
    for code in [QUOTA, PROTOCOL, IO] {
        health.reachable = true;
        record_login_check(&mut health, Err(code));
        assert!(!health.reachable);
        assert_eq!(health.authenticated, None);
        assert!(!health.message.as_deref().unwrap().contains("Sign in"));
    }
}

#[tokio::test]
async fn guarded_rpc_denial_requires_a_matching_pre_turn_response() {
    for (id, response, expected) in [
        (2, json!({"id":2,"result":{"account":null}}), LOGIN),
        (2, json!({"id":2,"result":{}}), PROTOCOL),
        (
            2,
            json!({"id":2,"error":{"code":401,"message":"secret"}}),
            LOGIN,
        ),
        (
            3,
            json!({"id":3,"error":{"code":-32603,"data":{"httpStatusCode":401}}}),
            LOGIN,
        ),
        (
            3,
            json!({"id":3,"error":{"code":-32603,"data":{"codexErrorInfo":"usageLimitExceeded"}}}),
            QUOTA,
        ),
        (
            2,
            json!({"id":2,"error":{"code":-32603,"message":"401 unauthorized"}}),
            PROTOCOL,
        ),
        (
            2,
            json!({"id":2,"error":{"code":401},"result":{"account":null}}),
            PROTOCOL,
        ),
        (2, json!({"id":3,"error":{"code":401}}), POLICY),
        (
            4,
            json!({"id":4,"error":{"code":-32603,"data":{"codexErrorInfo":"unauthorized"}}}),
            "auth",
        ),
    ] {
        assert_eq!(
            replay_with("chatgpt", vec![], Some((id, response))).await,
            Err(expected)
        );
    }
}

#[tokio::test]
async fn guarded_expired_session_requires_terminal_match_and_process_cleanup() {
    let failed = json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"v","status":"failed","error":{
        "message":"sensitive",
        "codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":401}}
    }}}});
    assert_eq!(
        replay("chatgpt", vec![failed]).await,
        Err("guarded_terminal_auth")
    );
    for code in [LOGIN, QUOTA, "guarded_terminal_auth"] {
        assert_eq!(checked_result(Err(code), false), Err("wait_error"));
        assert_eq!(checked_result(Err(code), true), Err(code));
    }
}

#[test]
fn guarded_turn_requires_a_concrete_model_and_matching_thread() {
    for model in ["", "  ", "default", " Default ", "DEFAULT", " pinned "] {
        let mut req = sample_request(Mode::Work, Some(SandboxPolicy::ReadOnly), None);
        req.model_id = model.into();
        assert_eq!(prepare(&mut req), Err(POLICY));
    }
    let wd = Path::new("/empty");
    let thread = json!({
        "sandbox":{"type":"readOnly","networkAccess":false},
        "approvalPolicy":"never","modelProvider":"openai","cwd":wd,"model":"pinned"
    });
    assert!(matches_thread(&thread, wd, "pinned"));
    assert!(!matches_thread(&thread, wd, "different"));
    let mut retired = thread.clone();
    retired["modelProvider"] = json!("anthropic");
    assert!(!matches_thread(&retired, wd, "pinned"));
    retired = thread.clone();
    retired["thread"] = json!({"modelProvider":"claude"});
    assert!(!matches_thread(&retired, wd, "pinned"));
    retired = thread;
    retired["model"] = json!("claude-sonnet-5-5");
    assert!(!matches_thread(&retired, wd, "claude-sonnet-5-5"));
}

#[tokio::test]
async fn guarded_call_limits_allow_closing_answers_without_an_extra_tool() {
    let run_budget = |behavior, count| {
        let mut events: Vec<_> = (0..count).map(|i| json!({"method":"item/tool/call","id":9+i,"params":{
            "threadId":"t","turnId":"v","callId":format!("c{i}"),"tool":"Read","arguments":{"file_path":"x"}
        }})).collect();
        events.push(json!({"method":"item/completed","params":{"threadId":"t","turnId":"v","item":{"type":"agentMessage","phase":"final_answer","text":"done"}}}));
        events.push(json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"v","status":"completed"}}}));
        replay_policy(
            "chatgpt",
            events,
            None,
            Some(crate::config::ToolLimitPolicy {
                max_rounds: Some(1),
                on_limit: Some(behavior),
            }),
        )
    };
    assert_eq!(
        run_budget(ToolLimitBehavior::FinalSynthesis, 2).await,
        Ok("done".into())
    );
    assert_eq!(
        run_budget(ToolLimitBehavior::FinalSynthesis, 3).await,
        Err("tool_limit")
    );
    assert_eq!(
        run_budget(ToolLimitBehavior::Fail, 2).await,
        Err("tool_limit")
    );
    assert_eq!(
        run_budget(ToolLimitBehavior::WarnOnly, 3).await,
        Ok("done".into())
    );
}

#[tokio::test]
async fn guarded_scopes_and_explicit_ci_grants_keep_secrets_protected() {
    let f = fixture();
    let root = &f.0;
    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let mut req = request(root, SandboxPolicy::WorkspaceWrite);
    let ci = ".github/workflows/test.yml";
    for (scope, path, granted, ok) in [
        (r#"["."]"#, "src/all", false, true),
        (r#"["src/"]"#, "src/new", false, true),
        (r#"["src/"]"#, "other/file", false, false),
        ("[]", "src/new", false, false),
        (r#"[".", "src"]"#, "src/new", false, false),
        (r#"["src", "../escape"]"#, "src/new", false, false),
        (r#"["."]"#, ".env.example", false, true),
        (r#"["."]"#, ".env.sample", false, true),
        (r#"["."]"#, ".env.template", false, true),
        (r#"["."]"#, ".env.production", true, false),
        (r#"["."]"#, ci, false, false),
        (r#"["."]"#, ci, true, true),
        (r#"["src"]"#, ci, true, false),
        (r#"["."]"#, ".github/workflows/other.yml", true, false),
    ] {
        req.env.insert("COCKPIT_WRITE_SCOPE".into(), scope.into());
        req.env.insert(
            "COCKPIT_GUARDED_CI_FILES".into(),
            if granted {
                json!([ci]).to_string()
            } else {
                "[]".into()
            },
        );
        let res = tool(&req,&tx,&json!({"tool":"Write","callId":"id","arguments":{"file_path":path,"content":"fixture"}})).await.unwrap();
        assert_eq!(res["success"], ok, "{scope} {path}: {res}");
    }
    req.permission_profile
        .as_mut()
        .unwrap()
        .protected_paths
        .push(".env.*".into());
    let res = tool(
        &req,
        &tx,
        &json!({"tool":"Read","callId":"id","arguments":{"file_path":".env.example"}}),
    )
    .await
    .unwrap();
    assert_eq!(res["success"], false);
}

#[test]
fn verify_is_opt_in_read_only_and_host_only() {
    let f = fixture();
    for sandbox in [SandboxPolicy::ReadOnly, SandboxPolicy::WorkspaceWrite] {
        let mut req = request(&f.0, sandbox);
        assert!(!req.tools.iter().any(|s| s.name == "Verify"));
        req.review_checks
            .insert("test".into(), vec!["/usr/bin/true".into()]);
        req.review_checks
            .insert("bad".into(), vec!["./script".into()]);
        prepare(&mut req).unwrap();
        let tool = req.tools.iter().find(|s| s.name == "Verify");
        assert_eq!(tool.is_some(), sandbox == SandboxPolicy::ReadOnly);
        if let Some(tool) = tool {
            assert_eq!(
                tool.parameters["properties"]["check"]["enum"],
                json!(["test"])
            );
        }
        let mut value = serde_json::to_value(req).unwrap();
        assert!(value.get("review_checks").is_none());
        value["review_checks"] = json!({"evil":["/bin/sh"]});
        assert!(serde_json::from_value::<TurnRequest>(value)
            .unwrap()
            .review_checks
            .is_empty());
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn verify_runs_an_approved_check_on_disposable_changes_only() {
    let f = fixture();
    let root = &f.0;
    fs::create_dir(root.join("private")).unwrap();
    fs::write(root.join("private/secret"), "secret").unwrap();
    fs::write(root.join(".env.local"), "secret").unwrap();
    fs::write(root.join("candidate"), "current").unwrap();
    fs::write(root.join(".gitignore"), "ignored\n").unwrap();
    fs::write(root.join("ignored"), "secret").unwrap();
    symlink("private/secret", root.join("alias")).unwrap();
    let mut req = request(root, SandboxPolicy::ReadOnly);
    let check = r#"set -eu
test ! -e private/secret && test ! -e .env.local && test ! -e alias && test ! -e ignored || exit 10
test "$(cat candidate)" = current
echo test > candidate
if (echo escaped > "$1/candidate") 2>/dev/null; then exit 12; fi
if cat "$1/private/secret" 2>/dev/null; then exit 13; fi
echo verified
echo "$PWD"
"#;
    req.review_checks.insert(
        "unit".into(),
        vec![
            "/bin/sh".into(),
            "-c".into(),
            check.into(),
            "test".into(),
            root.display().to_string(),
        ],
    );
    prepare(&mut req).unwrap();
    let (tx, _rx) = tokio::sync::mpsc::channel(16);
    for args in [
        json!({"check":"unit","argv":["/bin/sh"]}),
        json!({"check":"other"}),
    ] {
        assert!(verify::execute(&req, &args).await.is_error);
    }
    let result = tool(
        &req,
        &tx,
        &json!({"tool":"Verify","callId":"verify","arguments":{"check":"unit"}}),
    )
    .await
    .unwrap();
    assert_eq!(result["success"], true, "{result}");
    let text = result["contentItems"][0]["text"].as_str().unwrap();
    assert!(text.contains("verified"));
    assert!(!Path::new(text.trim().lines().last().unwrap()).exists());
    assert_eq!(
        fs::read_to_string(root.join("candidate")).unwrap(),
        "current"
    );
}
