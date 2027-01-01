use super::super::tests::sample_request;
use super::*;

#[test]
fn deadline_changes_only_the_current_turn() {
    for remote in [None, Some("thread")] {
        let mut req = sample_request(Mode::Work, Some(SandboxPolicy::ReadOnly), remote);
        req.reasoning_effort = Some("high".into());
        assert!(turn_params(&req, "thread", Some("low"))
            .get("serviceTierForTurn")
            .is_none());
        let inherited = build_codex_args(&req, Path::new("/repo"));
        assert!(!inherited.iter().any(|a| a.contains("fast_mode")));

        req.codex_standard_speed = true;
        let standard = build_codex_args(&req, Path::new("/repo"));
        for feature in ["fast_mode", "ultrafast_mode"] {
            assert!(standard.windows(2).any(|w| w == ["--disable", feature]));
        }
        let normal = turn_params(&req, "thread", Some("low"));
        assert_eq!(normal["serviceTierForTurn"], "default");
        assert!(normal.get("serviceTier").is_none());

        req.codex_fast_until = serde_json::from_value(json!("2099-08-30T18:00:00-04:00")).unwrap();
        let (method, setup) = thread_params(&req, Path::new("/repo"));
        assert_eq!(
            method,
            if remote.is_some() {
                "thread/resume"
            } else {
                "thread/start"
            }
        );
        assert_eq!(setup["threadId"], json!(remote));
        assert_eq!(setup["sandbox"], "read-only");
        assert_eq!(setup["model"], req.model_id);
        assert_eq!(setup["allowProviderModelFallback"], false);
        assert!(setup.get("serviceTier").is_none());
        let active = turn_params(&req, "thread", Some("low"));
        assert_eq!(active["serviceTierForTurn"], "priority");
        assert!(active.get("serviceTier").is_none());
        assert_eq!(active["effort"], "high");

        req.codex_standard_speed = false;
        req.codex_fast_until = serde_json::from_value(json!("2001-01-01T00:00:00.123Z")).unwrap();
        assert_eq!(turn_params(&req, "thread", Some("low")), normal);
        let args = build_codex_args(&req, Path::new("/repo"));
        assert!(args.iter().all(|arg| !arg.contains("service_tier")));
        for feature in ["fast_mode", "ultrafast_mode"] {
            assert!(args.windows(2).any(|w| w == ["--disable", feature]));
        }
    }
}

#[test]
fn native_tool_results_and_streamed_text_use_exec_semantics() {
    let mut parser = StreamParser::codex(false);
    let mut feed =
        |method: &str, p: Value| parser.feed_codex_event(&exec_event(method, &p).unwrap());
    let tool = json!({"item":{"type":"commandExecution","id":"c","exitCode":1,"aggregatedOutput":"oops","durationMs":9}});
    assert!(
        matches!(&feed("item/started", tool.clone())[..], [TurnEvent::ToolCallStart { call_id, .. }] if call_id == "c")
    );
    assert!(
        matches!(&feed("item/completed", tool)[..], [TurnEvent::ToolCallResult { is_error:true, output, duration_ms:Some(9), .. }] if output == "oops")
    );
    let text = feed(
        "item/agentMessage/delta",
        json!({"itemId":"msg","delta":"hello"}),
    );
    assert_eq!(
        text,
        [TurnEvent::TextDelta {
            text: "hello".into()
        }]
    );
    assert!(feed(
        "item/completed",
        json!({"item":{"id":"msg","type":"agentMessage","text":"hello"}})
    )
    .is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn fast_resume_binds_one_thread_waits_for_completion_and_restores_exec() {
    use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
    let dir = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(crate::store::new_id());
    fs::create_dir(&dir).unwrap();
    let cli = dir.join("codex");
    // Capture the actual requests. Use an unrelated turn to catch accidental
    // early completion, then reply with a structured review and usage.
    fs::write(&cli, r#"#!/bin/sh
set -eu
if [ "$1" = exec ]; then
  echo "$@" > resumed
  cat >/dev/null
  echo '{"type":"item.completed","item":{"type":"agent_message","text":"done"}}'
  echo '{"type":"turn.completed"}'
  exit
fi
test "$1" = app-server
read_rpc() { IFS= read -r request; printf '%s\n' "$request" >> calls; }
read_rpc
echo '{"id":1,"result":{}}'
read_rpc
read_rpc
printf '{"id":2,"result":{"thread":{"id":"thread"},"model":"gpt-5.3-codex","modelProvider":"openai","cwd":"%s","sandbox":{"type":"readOnly","networkAccess":false},"approvalPolicy":"never"}}\n' "$PWD"
read_rpc
echo '{"id":3,"result":{"turn":{"id":"t"}}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"other","status":"failed"}}}'
echo '{"method":"item/completed","params":{"threadId":"thread","turnId":"t","item":{"type":"agentMessage","text":"{\"ok\":true}"}}}'
echo '{"method":"thread/tokenUsage/updated","params":{"threadId":"thread","turnId":"t","tokenUsage":{"total":{"inputTokens":11,"outputTokens":4}}}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'
"#).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let adapter = CodexCliAdapter::new("codex".into(), cli, Some("high".into()), vec![]);
    let mut req = sample_request(Mode::Work, Some(SandboxPolicy::ReadOnly), Some("thread"));
    req.workspace_root = Some(dir.clone());
    req.structured_output = true;
    req.codex_fast_until = serde_json::from_value(json!("2099-01-01T00:00:00Z")).unwrap();
    let collect = |req| async {
        let mut handle = adapter.send_turn(req).await.unwrap();
        let mut events = vec![];
        while let Some(e) = tokio::time::timeout(Duration::from_secs(5), handle.events.recv())
            .await
            .unwrap()
        {
            events.push(e);
        }
        events
    };
    let events = collect(req.clone()).await;
    assert!(
        matches!(&events[..], [
        TurnEvent::SessionBound { provider_session_id },
        TurnEvent::UsageReport {input:Some(11),output:Some(4),..},
        TurnEvent::TextDelta {text}, TurnEvent::TurnComplete {..}
    ] if provider_session_id=="thread" && text==r#"{"ok":true}"#),
        "{events:?}"
    );
    let requests = fs::read_to_string(dir.join("calls"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(requests[2]["method"], "thread/resume");
    assert_eq!(requests[3]["method"], "turn/start");
    assert_eq!(requests[3]["params"]["serviceTierForTurn"], "priority");
    assert_eq!(requests[3]["params"]["effort"], "high");
    req.codex_fast_until = serde_json::from_value(json!("2001-01-01T00:00:00Z")).unwrap();
    req.structured_output = false;
    assert!(matches!(
        collect(req).await.last(),
        Some(TurnEvent::TurnComplete { .. })
    ));
    let cmd = fs::read_to_string(dir.join("resumed")).unwrap();
    assert!(cmd.starts_with("exec resume thread ") && !cmd.contains("service_tier"));
    assert!(cmd.contains("--disable fast_mode") && cmd.contains("--disable ultrafast_mode"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn fast_model_aliases_do_not_authorize_a_different_model_or_snapshot() {
    let model = "gpt-5.3-codex";
    assert!(model_matches("openai", model, "OpenAI/gpt-5.3-codex"));
    assert!(model_matches("openai", model, "gpt-5.3-codex-2026-04-12"));
    assert!(!model_matches("openai", model, "gpt-5.3-codex-mini"));
    assert!(!model_matches("openai", model, "gpt-5.3-codex-2026-02-31"));
    assert!(!model_matches(
        "openai",
        "gpt-5.3-codex-2026-04-12",
        "gpt-5.3-codex-2026-04-13"
    ));
    assert!(!model_matches("custom", model, "gpt-5.3-codex-2026-04-12"));
}

#[cfg(unix)]
#[tokio::test]
async fn fast_rejects_unconfirmed_threads_before_binding_or_turn_start() {
    use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
    let dir = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(crate::store::new_id());
    fs::create_dir(&dir).unwrap();
    let cli = dir.join("codex");
    fs::write(
        &cli,
        r#"#!/bin/sh
set -eu
test "$1" = app-server
: > calls
read_rpc() { IFS= read -r request; printf '%s\n' "$request" >> calls; }
read_rpc
echo '{"id":1,"result":{}}'
read_rpc
read_rpc
printf '%s\n' "$TEST_THREAD_RESPONSE"
read_rpc
echo '{"id":3,"error":{"code":-1}}'
"#,
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let adapter = CodexCliAdapter::new("codex".into(), cli, None, vec![]);
    adapter
        .aliases
        .observe("gpt-5.3-codex-2026-01-12", "Anthropic Sonnet");
    for remote in [None, Some("thread")] {
        for (provider, model, original_provider) in [
            ("openai", "claude-opus-5-5", "openai"),
            ("anthropic", "gpt-5.3-codex", "openai"),
            ("openai", "gpt-5.3-codex", "claude-work"),
            ("openai", "gpt-5.3-codex-2026-01-12", "openai"),
            ("openai", "different-model", "openai"),
            ("openai", "", "openai"),
            ("", "gpt-5.3-codex", "openai"),
        ] {
            let mut req = sample_request(Mode::Work, Some(SandboxPolicy::ReadOnly), remote);
            req.workspace_root = Some(dir.clone());
            req.codex_fast_until = serde_json::from_value(json!("2099-01-01T00:00:00Z")).unwrap();
            let mut response = json!({"id":2,"result":{
                "thread":{"id":"thread","modelProvider":original_provider},
                "cwd":dir,"sandbox":{"type":"readOnly","networkAccess":false},
                "approvalPolicy":"never"
            }});
            if !model.is_empty() {
                response["result"]["model"] = json!(model);
            }
            if !provider.is_empty() {
                response["result"]["modelProvider"] = json!(provider);
            }
            req.env
                .insert("TEST_THREAD_RESPONSE".into(), response.to_string());
            let mut handle = adapter.send_turn(req).await.unwrap();
            let event = tokio::time::timeout(Duration::from_secs(5), handle.events.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(
                matches!(&event, TurnEvent::TurnError {code, retryable:false, ..} if code == MODEL_POLICY),
                "{response}: {event:?}"
            );
            assert!(handle.events.recv().await.is_none());
            let methods = fs::read_to_string(dir.join("calls"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap()["method"].clone())
                .collect::<Vec<_>>();
            let setup = if remote.is_some() {
                "thread/resume"
            } else {
                "thread/start"
            };
            assert_eq!(methods, ["initialize", "initialized", setup]);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
