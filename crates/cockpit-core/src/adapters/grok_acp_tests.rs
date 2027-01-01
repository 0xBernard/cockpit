use super::*;
use crate::backend::{Attachment, SessionId};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("cockpit-grok-test-{}", crate::store::new_id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn turn_request() -> TurnRequest {
    TurnRequest {
        session_id: SessionId("cockpit-test-session".into()),
        provider_session_id: None,
        model_id: "grok-5-beta".into(),
        mode: Mode::Chat,
        approval_policy: ApprovalPolicy::Yolo,
        sandbox_policy: None,
        network_access: false,
        structured_output: false,
        workspace_root: None,
        seed_prefix: None,
        context_delta: None,
        history: vec![],
        user_text: "hello".into(),
        attachments: vec![],
        mcp_binding: None,
        tools: vec![],
        reasoning_effort: Some("xhigh".into()),
        team: None,
        approvals: None,
        code_index: None,
        codex_fast_until: None,
        codex_standard_speed: false,
        env: BTreeMap::new(),
        timeouts: None,
        tool_limits: None,
        review_checks: BTreeMap::new(),
        permission_profile: None,
        permission_overrides: None,
        milestone_id: None,
        delegation_id: None,
        delegation_depth: 0,
    }
}

#[test]
fn splits_model_and_effort() {
    for (id, explicit, expected) in [
        ("grok-5-beta", None, ("grok-5-beta", None)),
        ("grok-5-beta-max", None, ("grok-5-beta", Some("max"))),
        ("grok-4.7-xhigh", None, ("grok-4.7", Some("xhigh"))),
        ("grok-4.7-high", None, ("grok-4.7", Some("high"))),
        ("grok-4.7-medium", None, ("grok-4.7", Some("medium"))),
        ("grok-4.7-low", None, ("grok-4.7", Some("low"))),
        ("grok-4.7-high", Some("low"), ("grok-4.7", Some("low"))),
        ("-high", None, ("-high", None)),
    ] {
        assert_eq!(split_model_and_effort(id, explicit), expected);
    }
}

#[test]
fn maps_reasoning_effort_by_grok_model_family() {
    for (model, effort, expected) in [
        ("grok-5-beta", "xhigh", "max"),
        ("grok-4.7", "xhigh", "xhigh"),
        ("grok-4.7", "max", "xhigh"),
        ("grok-5-beta", "max", "max"),
        ("grok-4.6", "max", "xhigh"),
        ("grok-4.5", "max", "high"),
        ("grok-4.5", "xhigh", "high"),
    ] {
        assert_eq!(map_grok_effort(model, effort), expected);
    }
    for effort in ["high", "medium", "low"] {
        assert_eq!(map_grok_effort("grok-5-beta", effort), effort);
        assert_eq!(map_grok_effort("grok-4.7", effort), effort);
    }
}

#[test]
fn chooses_auth_method_with_subscription_default() {
    for (methods, prefer_key, expected) in [
        (
            &["xai.api_key", "grok.com", "cached_token"][..],
            false,
            "cached_token",
        ),
        (
            &["xai.api_key", "grok.com", "cached_token"][..],
            true,
            "xai.api_key",
        ),
        (&["grok.com", "cached_token"][..], true, "cached_token"),
        (&["grok.com"][..], false, "grok.com"),
        (&["xai.api_key", "grok.com"][..], false, "grok.com"),
        (&["xai.api_key"][..], false, "cached_token"),
        (&["xai.api_key"][..], true, "xai.api_key"),
        (&[][..], false, "cached_token"),
        (&["other"][..], false, "other"),
    ] {
        let methods = methods
            .iter()
            .map(|method| (*method).into())
            .collect::<Vec<_>>();
        assert_eq!(choose_auth_method(&methods, prefer_key), expected);
    }
}

#[test]
fn parses_models_in_order_of_available_metadata() {
    let config_options = json!({
        "configOptions": [
            {"id": "thought_level", "options": [{"value": "low", "name": "Low"}]},
            {"id": "model", "options": [
                {"value": "grok-5-beta", "name": "Grok 5 Beta Live"},
                {"value": "default", "name": "Auto"}
            ]}
        ],
        "models": {"availableModels": [{"modelId": "ignored"}]}
    });
    let init = json!({
        "availableModels": [{"modelId": "grok-4.6", "name": "Grok 4.6"}]
    });
    let models = parse_grok_models("grok", &config_options, Some(&init));
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].provider_id.0, "grok");
    assert_eq!(models[0].model_id, "grok-5-beta");
    assert_eq!(models[0].display_name, "Grok 5 Beta Live");
    assert_eq!(models[0].context_window, Some(256_000));
    assert_eq!(models[0].supports_reasoning, Some(true));

    let session_models = json!({
        "configOptions": [{"id": "model", "options": []}],
        "models": {"availableModels": [
            {"modelId": "grok-4.7", "name": "Grok 4.7 Live"},
            {"modelId": "grok-custom", "name": "Custom"}
        ]}
    });
    let models = parse_grok_models("grok", &session_models, Some(&init));
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].model_id, "grok-4.7");
    assert_eq!(models[0].display_name, "Grok 4.7 Live");
    assert_eq!(models[0].context_window, Some(500_000));
    assert_eq!(models[1].context_window, None);

    let models = parse_grok_models("grok", &json!({}), Some(&init));
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].model_id, "grok-4.6");
    assert_eq!(models[0].context_window, Some(500_000));
}

#[test]
fn fallback_contains_grok_5_beta_and_grok_4_family() {
    let models = fallback_models("grok");
    assert_eq!(
        models
            .iter()
            .map(|model| (model.model_id.as_str(), model.context_window))
            .collect::<Vec<_>>(),
        [
            ("grok-5-beta", Some(256_000)),
            ("grok-4.7", Some(500_000)),
            ("grok-4.6", Some(500_000)),
            ("grok-4.5", Some(500_000)),
        ]
    );
}

#[test]
fn builds_prompt_with_ordered_text_image_and_resource() {
    let dir = TestDir::new();
    let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==").unwrap();
    let image = dir.join("pixel.PNG");
    let text = dir.join("notes.txt");
    let invalid = dir.join("binary.txt");
    let large = dir.join("large.txt");
    fs::write(&image, &png).unwrap();
    fs::write(&text, "small text file").unwrap();
    fs::write(&invalid, [0xff]).unwrap();
    fs::write(&large, vec![b'a'; 256 * 1024 + 1]).unwrap();
    let mut req = turn_request();
    req.seed_prefix = Some("seed".into());
    req.context_delta = Some("delta".into());
    req.attachments = [image, text.clone(), invalid, large, dir.join("missing.txt")]
        .into_iter()
        .map(|path| Attachment {
            path,
            media_type: None,
            display_name: None,
        })
        .collect();

    let (blocks, warnings) = build_grok_prompt(&req);
    assert_eq!(blocks.len(), 3);
    assert_eq!(
        blocks[0],
        json!({"type": "text", "text": "seed\n\ndelta\n\nhello"})
    );
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["mimeType"], "image/png");
    assert_eq!(
        STANDARD
            .decode(blocks[1]["data"].as_str().unwrap())
            .unwrap(),
        png
    );
    assert_eq!(
        blocks[2],
        json!({
            "type": "resource",
            "resource": {"uri": text.to_string_lossy(), "text": "small text file"}
        })
    );
    assert_eq!(warnings.len(), 3);
    assert!(warnings.iter().all(
        |event| matches!(event, TurnEvent::Warning { code, .. } if code == "attachment_skipped")
    ));
}

#[test]
fn applies_shared_acp_permission_policy() {
    for (mode, sandbox, network, kind, option, warned) in [
        (Mode::Chat, None, false, "read", "reject", false),
        (
            Mode::Work,
            Some(SandboxPolicy::ReadOnly),
            false,
            "read",
            "allow",
            false,
        ),
        (
            Mode::Work,
            Some(SandboxPolicy::ReadOnly),
            false,
            "search",
            "allow",
            false,
        ),
        (
            Mode::Work,
            Some(SandboxPolicy::ReadOnly),
            false,
            "think",
            "allow",
            false,
        ),
        (
            Mode::Work,
            Some(SandboxPolicy::ReadOnly),
            false,
            "edit",
            "reject",
            true,
        ),
        (
            Mode::Work,
            Some(SandboxPolicy::ReadOnly),
            true,
            "fetch",
            "reject",
            true,
        ),
        (
            Mode::Work,
            Some(SandboxPolicy::WorkspaceWrite),
            false,
            "edit",
            "allow",
            false,
        ),
        (
            Mode::Work,
            Some(SandboxPolicy::WorkspaceWrite),
            false,
            "fetch",
            "reject",
            true,
        ),
        (
            Mode::Work,
            Some(SandboxPolicy::WorkspaceWrite),
            true,
            "fetch",
            "allow",
            false,
        ),
    ] {
        let params = json!({
            "toolCall": {"kind": kind, "title": "Test tool"},
            "options": [
                {"optionId": "allow", "kind": "allow_once"},
                {"optionId": "reject", "kind": "reject_once"}
            ]
        });
        let decision = evaluate_acp_permission_with_policy(
            mode,
            ApprovalPolicy::Yolo,
            sandbox,
            network,
            false,
            None,
            None,
            None,
            None,
            &params,
        );
        let warned_by_policy = matches!(&decision, Permission::Reject(Some(_)));
        let result = permission_response(&params, matches!(decision, Permission::Allow));
        assert_eq!(
            result["outcome"]["optionId"], option,
            "{mode:?} {sandbox:?} {kind}"
        );
        assert_eq!(warned_by_policy, warned);
    }
}

#[cfg(unix)]
mod stub {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, time::Duration};

    const SCRIPT: &str = r#"#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys

root = Path(__file__).parent
log = root / "rpc.jsonl"

def record(value):
    with log.open("a") as file:
        print(json.dumps(value), file=file)

def emit(value):
    print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)

record({"argv": sys.argv[1:], "apiKeyPresent": bool(os.environ.get("XAI_API_KEY"))})
authenticated = False
for line in sys.stdin:
    req = json.loads(line)
    record(req)
    method, params = req["method"], req["params"]
    result = {}
    error = None
    if method == "initialize":
        result = {
            "protocolVersion": 1,
            "agentCapabilities": {
                "loadSession": True,
                "sessionCapabilities": {"list": {}, "resume": {}, "close": {}},
                "promptCapabilities": {"image": True, "audio": False, "embeddedContext": True},
                "mcpCapabilities": {"http": True, "sse": True},
            },
            "authMethods": [
                {"id": "grok.com", "name": "Grok Build", "description": "Sign in with Grok Build"}
            ],
            "_meta": {
                "agentVersion": "2.0.31",
                "modelState": {
                    "currentModelId": "default",
                    "availableModels": [
                        {"modelId": "default", "name": "Auto", "_meta": {"agentType": "grok-build-plan"}}
                    ],
                    "_meta": {"acceptsUnlistedModelIds": True},
                },
            },
        }
        if (root / "cached-token").exists():
            result["authMethods"].insert(0, {"id": "cached_token"})
    elif method == "authenticate":
        authenticated = not (root / "auth-required").exists()
        if not authenticated:
            error = {"code": -32000, "message": "Authentication required"}
    elif method == "session/new":
        if (root / "expire-session-auth").exists():
            (root / "expire-session-auth").unlink()
            authenticated = False
        if authenticated:
            result = {
                "sessionId": "sess-test-1",
                "models": {"availableModels": [{"modelId": "grok-4.7", "name": "Grok 4.7 Live"}]},
                "configOptions": [{"id": "effort", "options": [{"value": "max", "name": "Max"}]}],
            }
        else:
            error = {"code": -32000, "message": "Authentication required"}
    elif method in ("session/resume", "session/load"):
        if params["sessionId"] != "sess-test-1":
            error = {"code": -32602, "message": "Session unavailable"}
    elif method in ("session/set_config_option", "session/set_model"):
        if (root / "model-rejected").exists():
            error = {"code": -32602, "message": "Model unavailable"}
        if params.get("configId") in ("thought_level", "reasoning_effort"):
            error = {"code": -32602, "message": "Unknown effort option"}
    elif method == "session/prompt":
        session_id = params["sessionId"]
        if (root / "exit-during-prompt").exists():
            sys.exit(0)
        if (root / "wait-for-cancel").exists():
            emit({"method": "session/update", "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "Waiting for cancel"},
                },
            }})
            continue
        emit({"id": "unknown-request", "method": "fs/read_text_file", "params": {}})
        record(json.loads(sys.stdin.readline()))
        emit({
            "id": "permission-request",
            "method": "session/request_permission",
            "params": {
                "sessionId": session_id,
                "toolCall": {"kind": "edit", "title": "Stub edit"},
                "options": [
                    {"optionId": "allow", "kind": "allow_once"},
                    {"optionId": "reject", "kind": "reject_once"},
                ],
            },
        })
        record(json.loads(sys.stdin.readline()))
        for kind, chunk in [
            ("agent_thought_chunk", "thinking"),
            ("agent_message_chunk", "HELLO_FROM_GROK_STUB"),
        ]:
            emit({"method": "session/update", "params": {
                "sessionId": session_id,
                "update": {"sessionUpdate": kind, "content": {"type": "text", "text": chunk}},
            }})
        usage = {"inputTokens": 10, "outputTokens": 5}
        if (root / "stream-usage").exists():
            emit({"method": "session/update", "params": {
                "sessionId": session_id,
                "update": {"sessionUpdate": "usage_update", "usage": usage},
            }})
        result = {"stopReason": "end_turn", "usage": usage}
    elif method not in ("session/close", "session/cancel"):
        error = {"code": -32601, "message": "Method not found"}
    if "id" in req:
        reply = {"id": req["id"]}
        if error is None:
            reply["result"] = result
        else:
            reply["error"] = error
        emit(reply)
"#;

    fn adapter(dir: &TestDir) -> GrokAcpAdapter {
        let binary = dir.join("grok-stub");
        fs::write(&binary, SCRIPT).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        GrokAcpAdapter::new(
            "grok".into(),
            binary,
            Some("high".into()),
            None,
            vec![],
            None,
        )
    }

    fn log(dir: &TestDir) -> Vec<serde_json::Value> {
        fs::read_to_string(dir.join("rpc.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    async fn turn_events(adapter: &GrokAcpAdapter, req: TurnRequest) -> Vec<TurnEvent> {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut handle = adapter.send_turn(req).await.unwrap();
            let mut events = Vec::new();
            while let Some(event) = handle.events.recv().await {
                events.push(event);
            }
            events
        })
        .await
        .expect("stub turn did not finish")
    }

    #[tokio::test]
    async fn authenticates_before_creating_sessions_and_streams_turn() {
        let dir = TestDir::new();
        let adapter = adapter(&dir);
        let (models, health) = tokio::join!(adapter.list_models(), adapter.health_check());
        let models = models.unwrap();
        for id in ["grok-5-beta", "grok-4.7", "grok-4.6", "grok-4.5"] {
            assert!(models.iter().any(|m| m.model_id == id));
        }
        assert!(!models
            .iter()
            .any(|m| matches!(m.model_id.as_str(), "default" | "auto")));
        assert!(models
            .iter()
            .any(|m| m.model_id == "grok-4.7" && m.display_name == "Grok 4.7 Live"));
        let health = health.unwrap();
        assert!(health.reachable);
        assert_eq!(health.authenticated, Some(true));
        assert!(health.version.as_deref().unwrap().contains("2.0.31"));

        let mut req = turn_request();
        req.mode = Mode::Work;
        req.sandbox_policy = Some(SandboxPolicy::ReadOnly);
        let events = turn_events(&adapter, req).await;
        assert!(events.contains(&TurnEvent::SessionBound {
            provider_session_id: "sess-test-1".into()
        }));
        assert!(events.contains(&TurnEvent::TextDelta {
            text: "HELLO_FROM_GROK_STUB".into()
        }));
        assert!(events.contains(&TurnEvent::ReasoningDelta {
            text: "thinking".into()
        }));
        assert!(events.iter().any(|event| matches!(
            event,
            TurnEvent::UsageReport {
                input: Some(10),
                output: Some(5),
                ..
            }
        )));
        assert!(events.iter().any(|event| matches!(event, TurnEvent::Warning { code, .. } if code == "sandbox_permission_denied")));
        assert_eq!(
            events.last(),
            Some(&TurnEvent::TurnComplete {
                stop_reason: Some("end_turn".into())
            })
        );
        adapter.close_session("sess-test-1").await.unwrap();

        let calls = log(&dir);
        assert_eq!(
            calls[0]["argv"],
            json!(["--no-auto-update", "agent", "stdio"])
        );
        assert_eq!(calls[1]["method"], "initialize");
        assert_eq!(calls[1]["params"]["protocolVersion"], 1);
        assert_eq!(
            calls[1]["params"]["clientCapabilities"],
            json!({
                "fs": {"readTextFile": false, "writeTextFile": false},
                "terminal": false
            })
        );
        assert_eq!(calls[2]["method"], "authenticate");
        assert_eq!(
            calls[2]["params"],
            json!({"methodId": "grok.com", "_meta": {"headless": true}})
        );
        assert_eq!(calls[3]["method"], "session/new");
        assert_eq!(calls[4]["method"], "session/close");
        assert_eq!(
            calls
                .iter()
                .filter(|call| call["method"] == "authenticate")
                .count(),
            1
        );
        assert!(calls
            .iter()
            .any(|call| call["method"] == "session/set_config_option"
                && call["params"]["configId"] == "model"
                && call["params"]["value"] == "grok-5-beta"));
        let effort = calls
            .iter()
            .find(|call| {
                call["method"] == "session/set_config_option"
                    && call["params"]["configId"] == "effort"
            })
            .unwrap();
        assert_eq!(effort["params"]["configId"], "effort");
        assert_eq!(effort["params"]["value"], "max");
        assert!(calls
            .iter()
            .any(|call| call["id"] == "unknown-request" && call["error"]["code"] == -32601));
        assert!(calls.iter().any(|call| call["id"] == "permission-request"
            && call["result"]["outcome"]["optionId"] == "reject"));
        assert_eq!(calls.last().unwrap()["method"], "session/close");
    }

    #[tokio::test]
    async fn resumes_without_rebinding_or_replaying_history() {
        let dir = TestDir::new();
        fs::write(dir.join("cached-token"), "").unwrap();
        let adapter = adapter(&dir);
        let mut req = turn_request();
        req.env.insert("XAI_API_KEY".into(), "ambient-key".into());
        req.seed_prefix = Some("initial context".into());
        let events = turn_events(&adapter, req.clone()).await;
        assert!(events
            .iter()
            .any(|event| matches!(event, TurnEvent::SessionBound { .. })));

        req.provider_session_id = Some("sess-test-1".into());
        req.seed_prefix = None;
        req.user_text = "follow-up only".into();
        let events = turn_events(&adapter, req).await;
        assert!(!events
            .iter()
            .any(|event| matches!(event, TurnEvent::SessionBound { .. })));
        assert!(matches!(
            events.last(),
            Some(TurnEvent::TurnComplete { .. })
        ));
        let calls = log(&dir);
        assert_eq!(calls[0]["apiKeyPresent"], false);
        assert_eq!(calls[2]["method"], "authenticate");
        assert_eq!(calls[2]["params"]["methodId"], "cached_token");
        assert_eq!(calls[3]["method"], "session/new");
        assert!(calls.iter().any(|call| call["method"] == "session/resume"
            && call["params"]["sessionId"] == "sess-test-1"));
        let prompts: Vec<_> = calls
            .iter()
            .filter(|call| call["method"] == "session/prompt")
            .collect();
        assert_eq!(prompts.len(), 2);
        assert_eq!(
            prompts[0]["params"]["prompt"][0]["text"],
            "initial context\n\nhello"
        );
        assert_eq!(prompts[1]["params"]["prompt"][0]["text"], "follow-up only");
        adapter.close_session("sess-test-1").await.unwrap();
        assert_eq!(log(&dir).last().unwrap()["method"], "session/close");
    }

    #[tokio::test]
    async fn refreshes_auth_once_when_a_session_reports_auth_required() {
        let dir = TestDir::new();
        fs::write(dir.join("expire-session-auth"), "").unwrap();
        let adapter = adapter(&dir);
        let events = turn_events(&adapter, turn_request()).await;
        assert!(matches!(
            events.last(),
            Some(TurnEvent::TurnComplete { .. })
        ));
        let calls = log(&dir);
        let methods: Vec<_> = calls
            .iter()
            .filter_map(|call| call["method"].as_str())
            .collect();
        assert_eq!(
            methods[..5],
            [
                "initialize",
                "authenticate",
                "session/new",
                "authenticate",
                "session/new"
            ]
        );
    }

    #[tokio::test]
    async fn honours_explicit_prompt_timeout_and_cancels_the_session() {
        let dir = TestDir::new();
        fs::write(dir.join("wait-for-cancel"), "").unwrap();
        let adapter = adapter(&dir);
        let mut req = turn_request();
        req.timeouts = Some(DeadlineConfig::new(None, Some(1)));
        let events = turn_events(&adapter, req).await;
        assert!(
            matches!(events.last(), Some(TurnEvent::TurnError { code, .. }) if code == "acp_total_timeout")
        );
        assert!(!events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnComplete { .. })));
        adapter.close_session("sess-test-1").await.unwrap();
        assert!(log(&dir)
            .iter()
            .any(|call| call["method"] == "session/cancel"));
    }

    #[tokio::test]
    async fn reports_unauthenticated_and_retries_before_any_session() {
        let dir = TestDir::new();
        fs::write(dir.join("auth-required"), "").unwrap();
        let adapter = adapter(&dir);

        let health = adapter.health_check().await.unwrap();
        assert!(health.reachable);
        assert_eq!(health.authenticated, Some(false));
        assert!(health.message.unwrap().contains("grok login"));
        let events = turn_events(&adapter, turn_request()).await;
        assert!(
            matches!(&events[..], [TurnEvent::TurnError { code, retryable: false, .. }] if code == "grok_auth_required")
        );

        let calls = log(&dir);
        let methods = calls
            .iter()
            .filter_map(|call| call["method"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(methods, ["initialize", "authenticate", "authenticate"]);

        fs::remove_file(dir.join("auth-required")).unwrap();
        let events = turn_events(&adapter, turn_request()).await;
        assert!(matches!(
            events.last(),
            Some(TurnEvent::TurnComplete { .. })
        ));
        assert_eq!(
            adapter.health_check().await.unwrap().authenticated,
            Some(true)
        );
    }

    #[tokio::test]
    async fn fails_closed_if_neither_model_selection_method_succeeds() {
        let dir = TestDir::new();
        fs::write(dir.join("model-rejected"), "").unwrap();
        let adapter = adapter(&dir);
        let events = turn_events(&adapter, turn_request()).await;
        assert!(
            matches!(events.last(), Some(TurnEvent::TurnError { code, retryable: false, .. }) if code == "grok_model_unavailable")
        );

        let calls = log(&dir);
        assert!(calls
            .iter()
            .any(|call| call["method"] == "session/set_model"
                && call["params"]["modelId"] == "grok-5-beta"));
        assert!(calls.iter().all(|call| call["method"] != "session/prompt"));
    }

    #[tokio::test]
    async fn reports_usage_once_when_both_update_and_result_have_tokens() {
        let dir = TestDir::new();
        fs::write(dir.join("stream-usage"), "").unwrap();
        let adapter = adapter(&dir);
        let events = turn_events(&adapter, turn_request()).await;
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, TurnEvent::UsageReport { .. }))
                .count(),
            1
        );
        assert!(matches!(
            events.last(),
            Some(TurnEvent::TurnComplete { .. })
        ));
    }

    #[tokio::test]
    async fn replaces_stale_binding_and_cancels_the_new_session() {
        let dir = TestDir::new();
        fs::write(dir.join("wait-for-cancel"), "").unwrap();
        let adapter = adapter(&dir);
        let mut req = turn_request();
        req.provider_session_id = Some("stale-session".into());

        tokio::time::timeout(Duration::from_secs(10), async {
            let mut handle = adapter.send_turn(req).await.unwrap();
            assert!(matches!(
                handle.events.recv().await,
                Some(TurnEvent::Warning { code, .. }) if code == "stale_acp_session"
            ));
            assert_eq!(
                handle.events.recv().await,
                Some(TurnEvent::SessionBound {
                    provider_session_id: "sess-test-1".into()
                })
            );
            assert_eq!(
                handle.events.recv().await,
                Some(TurnEvent::TextDelta {
                    text: "Waiting for cancel".into()
                })
            );
            handle.cancel();
            assert_eq!(
                handle.events.recv().await,
                Some(TurnEvent::TurnComplete {
                    stop_reason: Some("cancelled".into())
                })
            );
            adapter.close_session("sess-test-1").await.unwrap();
        })
        .await
        .expect("stub cancellation did not finish");

        let calls = log(&dir);
        assert_eq!(calls[3]["method"], "session/resume");
        assert_eq!(calls[4]["method"], "session/load");
        assert_eq!(calls[5]["method"], "session/new");
        assert!(calls.iter().any(|call| call["method"] == "session/cancel"
            && call["params"]["sessionId"] == "sess-test-1"));
    }

    #[tokio::test]
    async fn wakes_pending_prompt_on_process_exit_and_respawns() {
        let dir = TestDir::new();
        fs::write(dir.join("exit-during-prompt"), "").unwrap();
        let adapter = adapter(&dir);
        let events = turn_events(&adapter, turn_request()).await;
        assert!(
            matches!(events.last(), Some(TurnEvent::TurnError { code, message, .. })
            if code == "acp_prompt_error" && message == "grok acp process exited")
        );

        fs::remove_file(dir.join("exit-during-prompt")).unwrap();
        let events = turn_events(&adapter, turn_request()).await;
        assert!(matches!(
            events.last(),
            Some(TurnEvent::TurnComplete { .. })
        ));
        assert_eq!(
            log(&dir)
                .iter()
                .filter(|call| call["method"] == "authenticate")
                .count(),
            2
        );
    }
}

#[tokio::test]
#[ignore]
async fn live_grok_binary_handshake() {
    let binary =
        super::super::resolve_binary(Path::new("grok")).expect("grok binary was not found");
    println!("Grok binary: {}", binary.display());
    let adapter = GrokAcpAdapter::new(
        "grok".into(),
        binary,
        Some("high".into()),
        None,
        vec![],
        None,
    );
    let health = adapter.health_check().await.unwrap();
    println!(
        "grok handshake health: {}",
        health.message.as_deref().unwrap_or_default()
    );
    assert!(health.reachable, "{health:?}");
    assert!(health.authenticated.is_some(), "{health:?}");
}
