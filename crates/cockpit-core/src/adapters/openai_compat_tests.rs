use super::OpenAiCompatAdapter;
use crate::{
    config::{ProviderConfig, ToolLimitBehavior, ToolLimitPolicy},
    store::new_id,
    Attachment, Backend, HistoryMessage, HistoryRole, Mode, SessionId, TurnEvent, TurnHandle,
    TurnRequest,
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, future::Future, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};

const TEST_TIMEOUT: Duration = Duration::from_secs(5);

struct HttpRequest {
    request_line: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

async fn stub<F>(
    respond: impl FnOnce(TcpStream) -> F + Send + 'static,
) -> (String, JoinHandle<HttpRequest>)
where
    F: Future<Output = ()> + Send,
{
    let (base_url, listener) = stub_listener().await;
    let task = tokio::spawn(async move { stub_request(&listener, respond).await });
    (base_url, task)
}

async fn stub_listener() -> (String, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    (
        format!("http://{}/v1///", listener.local_addr().unwrap()),
        listener,
    )
}

async fn stub_request<F: Future<Output = ()>>(
    listener: &TcpListener,
    respond: impl FnOnce(TcpStream) -> F,
) -> HttpRequest {
    timeout(TEST_TIMEOUT, async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).await.unwrap();
        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
        let mut body = vec![
            0;
            headers
                .get("content-length")
                .map_or(0, |value| value.parse().unwrap())
        ];
        reader.read_exact(&mut body).await.unwrap();
        respond(reader.into_inner()).await;
        HttpRequest {
            request_line: request_line.trim_end().to_owned(),
            headers,
            body,
        }
    })
    .await
    .expect("HTTP stub timed out")
}

async fn respond(mut socket: TcpStream, status: &str, content_type: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}

async fn start_sse(socket: &mut TcpStream) {
    socket
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
}

async fn sse_chunk(socket: &mut TcpStream, payload: &str) {
    let chunk = format!("{:x}\r\n{payload}\r\n", payload.len());
    socket.write_all(chunk.as_bytes()).await.unwrap();
}

async fn sse_choices(mut socket: TcpStream, choices: impl IntoIterator<Item = Value>) {
    start_sse(&mut socket).await;
    for choice in choices {
        let data = json!({"choices": [choice]});
        sse_chunk(&mut socket, &format!("data: {data}\n\n")).await;
    }
    sse_chunk(&mut socket, "data: [DONE]\n\n").await;
    socket.write_all(b"0\r\n\r\n").await.unwrap();
}

fn config(base_url: String) -> ProviderConfig {
    ProviderConfig {
        enabled: true,
        transport: "openai_compat".into(),
        base_url: Some(base_url),
        ..Default::default()
    }
}

fn adapter(config: &ProviderConfig) -> OpenAiCompatAdapter {
    OpenAiCompatAdapter::new("test-provider".into(), config)
}

fn request() -> TurnRequest {
    TurnRequest {
        session_id: SessionId("session".into()),
        provider_session_id: None,
        model_id: "test-model".into(),
        mode: Mode::Chat,
        approval_policy: crate::ApprovalPolicy::Manual,
        sandbox_policy: None,
        network_access: false,
        structured_output: false,
        workspace_root: None,
        seed_prefix: None,
        context_delta: None,
        history: Vec::new(),
        user_text: "latest user message".into(),
        attachments: Vec::new(),
        mcp_binding: None,
        team: None,
        approvals: None,
        code_index: None,
        tools: Vec::new(),
        reasoning_effort: None,
        codex_fast_until: None,
        codex_standard_speed: false,
        env: std::collections::BTreeMap::new(),
        timeouts: None,
        review_checks: Default::default(),
        tool_limits: None,
        permission_profile: None,
        permission_overrides: None,
        milestone_id: None,
        delegation_id: None,
        delegation_depth: 0,
    }
}

struct TestFile(PathBuf);

impl TestFile {
    fn with_contents(contents: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("cockpit-openai-test-{}", new_id()));
        std::fs::write(&path, contents).unwrap();
        Self(path)
    }
}

impl Drop for TestFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn next_event(handle: &mut TurnHandle) -> Option<TurnEvent> {
    timeout(TEST_TIMEOUT, handle.events.recv())
        .await
        .expect("turn event timed out")
}

async fn events(mut handle: TurnHandle) -> Vec<TurnEvent> {
    let mut result = Vec::new();
    while let Some(event) = next_event(&mut handle).await {
        result.push(event);
    }
    result
}

#[tokio::test]
async fn parses_split_sse_events_and_reports_usage() {
    let (continue_stream, first_event_received) = oneshot::channel();
    let (base_url, server) = stub(|mut socket| async move {
        start_sse(&mut socket).await;
        sse_chunk(
            &mut socket,
            concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"reason"
            ),
        )
        .await;
        first_event_received.await.unwrap();
        sse_chunk(
            &mut socket,
            concat!(
                "ing_content\":\"first thought\"}}]}\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"reasoning\":\"second thought\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":7,\"prompt_tokens_details\":{\"cached_tokens\":3},\"completion_tokens_details\":{\"reasoning_tokens\":2}}}\r\n\r\n",
                "data: [DONE]\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"past DONE\"}}]}\n\n"
            ),
        )
        .await;
        socket.write_all(b"0\r\n\r\n").await.unwrap();
    })
    .await;
    let mut handle = adapter(&config(base_url))
        .send_turn(request())
        .await
        .unwrap();
    assert_eq!(
        next_event(&mut handle).await,
        Some(TurnEvent::TextDelta {
            text: "hello".into()
        })
    );
    continue_stream.send(()).unwrap();
    assert_eq!(
        events(handle).await,
        vec![
            TurnEvent::ReasoningDelta {
                text: "first thought".into(),
            },
            TurnEvent::ReasoningDelta {
                text: "second thought".into(),
            },
            TurnEvent::UsageReport {
                input: Some(12),
                output: Some(7),
                cache_read: Some(3),
                cache_write: None,
                reasoning: Some(2),
                raw_json: Some(json!({
                    "prompt_tokens": 12,
                    "completion_tokens": 7,
                    "prompt_tokens_details": { "cached_tokens": 3 },
                    "completion_tokens_details": { "reasoning_tokens": 2 },
                })),
            },
            TurnEvent::TurnComplete {
                stop_reason: Some("stop".into()),
            }
        ]
    );
    server.await.unwrap();
}

#[tokio::test]
async fn sends_ordered_messages_and_image_with_only_supported_request_fields() {
    let (base_url, server) =
        stub(|socket| respond(socket, "200 OK", "text/event-stream", "data: [DONE]\n\n")).await;
    let image = TestFile::with_contents(&[1, 2, 3, 4]);
    let mut turn = request();
    turn.seed_prefix = Some("system seed".into());
    turn.context_delta = Some("context update".into());
    turn.history = vec![
        HistoryMessage {
            role: HistoryRole::User,
            content: "previous question".into(),
        },
        HistoryMessage {
            role: HistoryRole::Assistant,
            content: "previous answer".into(),
        },
    ];
    turn.attachments = vec![
        Attachment {
            path: image.0.clone(),
            media_type: Some("image/png".into()),
            display_name: None,
        },
        Attachment {
            path: image.0.clone(),
            media_type: Some("application/pdf".into()),
            display_name: None,
        },
    ];
    turn.reasoning_effort = Some("high".into());

    let handle = adapter(&config(base_url)).send_turn(turn).await.unwrap();
    let recorded_events = events(handle).await;
    assert!(matches!(
        recorded_events.as_slice(),
        [
            TurnEvent::Warning { code, .. },
            TurnEvent::TurnComplete { stop_reason: None },
        ] if code == "attachment_skipped"
    ));
    let captured = server.await.unwrap();
    assert_eq!(captured.request_line, "POST /v1/chat/completions HTTP/1.1");
    assert!(!captured.headers.contains_key("authorization"));
    let body: Value = serde_json::from_slice(&captured.body).unwrap();
    assert_eq!(
        body,
        json!({
            "model": "test-model",
            "messages": [
                { "role": "system", "content": "system seed" },
                { "role": "system", "content": "context update" },
                { "role": "user", "content": "previous question" },
                { "role": "assistant", "content": "previous answer" },
                { "role": "user", "content": [
                    { "type": "text", "text": "latest user message" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AQIDBA==" } }
                ] }
            ],
            "stream": true,
            "stream_options": { "include_usage": true },
        })
    );
}

#[tokio::test]
async fn streams_two_reads_then_replies_with_their_ordered_results() {
    let (base_url, listener) = stub_listener().await;
    let server = tokio::spawn(async move {
        // The provider interleaves fragments and sends index 1 first.
        let first = stub_request(&listener, |socket| sse_choices(socket, [
            json!({"delta": {"tool_calls": [
                {"index": 1, "id": "call_b", "function": {"name": "Read", "arguments": r#"{ "file_path":"#}},
                {"index": 0, "id": "call_a", "function": {"name": "Re", "arguments": r#"{"file_path":"a"#}}
            ]}}),
            json!({"delta": {"tool_calls": [
                {"index": 0, "function": {"name": "ad", "arguments": r#".txt"}"#}},
                {"index": 1, "function": {"arguments": r#" "b.txt" }"#}}
            ]}, "finish_reason": "tool_calls"}),
        ])).await;
        let second = stub_request(&listener, |socket| {
            sse_choices(
                socket,
                [json!({"delta": {"content": "Read both files."}, "finish_reason": "stop"})],
            )
        })
        .await;
        [first, second].map(|request| serde_json::from_slice::<Value>(&request.body).unwrap())
    });

    let root = std::env::temp_dir().join(format!("cockpit-openai-tools-{}", new_id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.txt"), "first").unwrap();
    std::fs::write(root.join("b.txt"), "second includes test-api-key").unwrap();
    let key = TestFile::with_contents(b"test-api-key");
    let mut cfg = config(base_url);
    cfg.api_key_file = Some(key.0.to_str().unwrap().into());
    let mut turn = request();
    turn.mode = Mode::Work;
    turn.workspace_root = Some(root.clone());
    turn.tools = crate::tools::builtin_specs();
    turn.seed_prefix = Some("workspace instructions".into());
    let expected_specs: Vec<_> = turn.tools.iter().map(|spec| json!({
        "type":"function", "function":{"name":spec.name,"description":spec.description,"parameters":spec.parameters}
    })).collect();
    let recorded = events(adapter(&cfg).send_turn(turn).await.unwrap()).await;
    std::fs::remove_dir_all(root).unwrap();
    let [first, second] = server.await.unwrap();
    assert_eq!(first["tools"], json!(expected_specs));
    assert_eq!(first["parallel_tool_calls"], true);
    assert_eq!(first["tool_choice"], "auto");
    let raw_args = [r#"{"file_path":"a.txt"}"#, r#"{ "file_path": "b.txt" }"#];
    let ids = ["call_a", "call_b"];
    let outputs = ["1\tfirst", "1\tsecond includes [redacted]"];
    let mut expected_messages = first["messages"].as_array().unwrap().clone();
    let mut calls = Vec::new();
    let mut replies = Vec::new();
    for i in 0..2 {
        assert_eq!(
            recorded[i],
            TurnEvent::ToolCallStart {
                call_id: ids[i].into(),
                name: "Read".into(),
                args_json: serde_json::from_str(raw_args[i]).unwrap(),
                is_subagent: false,
            }
        );
        assert!(matches!(&recorded[2+i], TurnEvent::ToolCallResult {
            call_id, output, is_error: false, duration_ms: Some(_)
        } if call_id == ids[i] && output == outputs[i]));
        calls.push(json!({"id":ids[i], "type":"function",
            "function":{"name":"Read","arguments":raw_args[i]}}));
        replies.push(json!({"role":"tool","tool_call_id":ids[i],"content":outputs[i]}));
    }
    assert_eq!(
        &recorded[4..],
        &[
            TurnEvent::TextDelta {
                text: "Read both files.".into()
            },
            TurnEvent::TurnComplete {
                stop_reason: Some("stop".into())
            },
        ]
    );
    expected_messages.push(json!({"role":"assistant", "content":null, "tool_calls":calls}));
    expected_messages.extend(replies);
    let mut expected_body = first;
    expected_body["messages"] = json!(expected_messages);
    assert_eq!(second, expected_body);
}

#[tokio::test]
async fn code_index_rechecks_access_on_warm_cache_and_honors_offer_list() {
    let root = std::env::temp_dir().join(format!("cockpit-index-{}", new_id()));
    std::fs::create_dir_all(root.join("private")).unwrap();
    std::fs::write(root.join("private/hidden.rs"), "fn hidden() { public(); }").unwrap();
    std::fs::write(root.join("excluded.rs"), "fn excluded() { public(); }").unwrap();
    std::fs::write(root.join("api.rs"), "fn public() {}").unwrap();
    let mut turn = request();
    turn.mode = Mode::Work;
    turn.workspace_root = Some(root.clone());
    turn.sandbox_policy = Some(crate::SandboxPolicy::ReadOnly);
    turn.tools = crate::tools::builtin_specs();
    let args = json!({"query":"public"});
    let (base_url, listener) = stub_listener().await;
    let server = tokio::spawn(async move {
        let first = stub_request(&listener, |socket| sse_choices(socket, [json!({
            "delta": {"tool_calls": [{
                "index": 0, "id": "map", "function": {"name": "CodeIndex", "arguments": r#"{"query":"public"}"#}
            }]}, "finish_reason": "tool_calls"
        })])).await;
        let second = stub_request(&listener, |socket| {
            sse_choices(
                socket,
                [json!({
                    "delta": {"content": "Found it."}, "finish_reason": "stop"
                })],
            )
        })
        .await;
        [first, second].map(|request| serde_json::from_slice::<Value>(&request.body).unwrap())
    });
    let _ = events(
        adapter(&config(base_url))
            .send_turn(turn.clone())
            .await
            .unwrap(),
    )
    .await;
    let [first, second] = server.await.unwrap();
    assert!(first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == "CodeIndex"));
    let result = second["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(result["tool_call_id"], "map");
    assert!(result["content"].as_str().unwrap().contains("2 refs"));
    let mut profile = crate::PermissionProfile::read_only();
    profile.protected_paths.push("private/**".into());
    turn.permission_profile = Some(profile);
    turn.permission_overrides = Some(crate::PermissionOverride {
        extra_protected_paths: vec!["excluded.rs".into()],
        ..Default::default()
    });
    let limited = super::execute_call("CodeIndex", &args, &turn).await;
    assert!(
        limited.output.ends_with("api.rs:1 fn public"),
        "{}",
        limited.output
    );
    turn.permission_overrides.as_mut().unwrap().workspace_read = Some(crate::PolicyAction::Deny);
    assert!(
        super::execute_call("CodeIndex", &args, &turn)
            .await
            .is_error
    );
    turn.permission_overrides = None;
    turn.tools.clear();
    assert!(
        super::execute_call("CodeIndex", &args, &turn)
            .await
            .is_error
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn read_only_work_turns_reject_offered_writes_and_edits() {
    let file = TestFile::with_contents(b"original");
    let mut turn = request();
    turn.mode = Mode::Work;
    turn.sandbox_policy = Some(crate::SandboxPolicy::ReadOnly);
    turn.workspace_root = Some(file.0.parent().unwrap().to_owned());
    turn.tools = crate::tools::builtin_specs();
    let args = json!({"file_path": file.0, "content": "changed", "old_string": "original", "new_string": "changed"});
    for name in ["Write", "Edit"] {
        let result = super::execute_call(name, &args, &turn).await;
        assert!(result.is_error);
        assert!(result.output.contains("read-only"));
    }
    assert_eq!(std::fs::read(file.0.as_path()).unwrap(), b"original");
}

#[tokio::test]
async fn repeated_tool_requests_stop_at_sixteen_rounds() {
    let (base_url, listener) = stub_listener().await;
    let server = tokio::spawn(async move {
        for _ in 0..16 {
            stub_request(&listener, |socket| sse_choices(socket, [json!({
                "delta": {"tool_calls": [{
                    "index": 0, "id": "r", "function": {"name": "Read", "arguments": "invalid"}
                }]},
                "finish_reason": "tool_calls"
            })])).await;
        }
    });
    let mut turn = request();
    turn.tools = crate::tools::builtin_specs();
    turn.tool_limits = Some(ToolLimitPolicy {
        max_rounds: Some(16),
        on_limit: Some(ToolLimitBehavior::WarnOnly),
    });
    let recorded = events(adapter(&config(base_url)).send_turn(turn).await.unwrap()).await;
    server.await.unwrap();
    assert_eq!(recorded.len(), 34);
    for pair in recorded[..32].chunks_exact(2) {
        assert!(
            matches!(&pair[0], TurnEvent::ToolCallStart { args_json, .. }
            if args_json == &json!({"_raw_arguments":"invalid"}))
        );
        assert!(
            matches!(&pair[1], TurnEvent::ToolCallResult { is_error: true, output, .. }
            if output == "workspace root required")
        );
    }
    assert!(matches!(&recorded[32], TurnEvent::Warning { code, .. } if code == "tool_round_limit"));
    assert_eq!(
        recorded[33],
        TurnEvent::TurnComplete {
            stop_reason: Some("tool_round_limit".into())
        }
    );
}

#[tokio::test]
async fn custom_tool_limit_fail_emits_warning_and_turn_error() {
    let (base_url, listener) = stub_listener().await;
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            stub_request(&listener, |socket| {
                sse_choices(
                    socket,
                    [json!({
                        "delta": {"tool_calls": [{
                            "index": 0, "id": "r", "function": {"name": "Read", "arguments": "invalid"}
                        }]},
                        "finish_reason": "tool_calls"
                    })],
                )
            })
            .await;
        }
    });
    let mut turn = request();
    turn.tools = crate::tools::builtin_specs();
    turn.tool_limits = Some(ToolLimitPolicy {
        max_rounds: Some(2),
        on_limit: Some(ToolLimitBehavior::Fail),
    });
    let recorded = events(adapter(&config(base_url)).send_turn(turn).await.unwrap()).await;
    server.await.unwrap();
    assert!(recorded
        .iter()
        .any(|e| matches!(e, TurnEvent::Warning { code, .. } if code == "tool_round_limit")));
    assert!(matches!(
        recorded.last(),
        Some(TurnEvent::TurnError { code, retryable: false, .. }) if code == "tool_round_limit"
    ));
}

#[tokio::test]
async fn custom_tool_limit_final_synthesis_omits_tools_and_streams_summary() {
    let (base_url, listener) = stub_listener().await;
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for _ in 0..2 {
            let req = stub_request(&listener, |socket| {
                sse_choices(
                    socket,
                    [json!({
                        "delta": {"tool_calls": [{
                            "index": 0, "id": "r", "function": {"name": "Read", "arguments": "invalid"}
                        }]},
                        "finish_reason": "tool_calls"
                    })],
                )
            })
            .await;
            bodies.push(serde_json::from_slice::<Value>(&req.body).unwrap());
        }
        let synth = stub_request(&listener, |socket| {
            sse_choices(
                socket,
                [json!({
                    "delta": {"content": "Summary\n{\"status\":\"tool_limit_reached\",\"summary\":\"Checked 2 rounds\",\"missing\":[\"rest\"]}"},
                    "finish_reason": "stop"
                })],
            )
        })
        .await;
        bodies.push(serde_json::from_slice::<Value>(&synth.body).unwrap());
        bodies
    });
    let mut turn = request();
    turn.tools = crate::tools::builtin_specs();
    turn.tool_limits = Some(ToolLimitPolicy {
        max_rounds: Some(2),
        on_limit: Some(ToolLimitBehavior::FinalSynthesis),
    });
    let recorded = events(adapter(&config(base_url)).send_turn(turn).await.unwrap()).await;
    let bodies = server.await.unwrap();
    assert_eq!(bodies.len(), 3);
    assert!(bodies[0].get("tools").is_some());
    assert!(bodies[1].get("tools").is_some());
    assert!(
        bodies[2].get("tools").is_none(),
        "final synthesis request must omit tools: {:?}",
        bodies[2]
    );
    let last_msg = bodies[2]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last_msg["role"], "user");
    assert!(last_msg["content"]
        .as_str()
        .unwrap()
        .contains("Tool call limit reached after 2 rounds"));
    assert!(recorded
        .iter()
        .any(|e| matches!(e, TurnEvent::Warning { code, .. } if code == "tool_round_limit")));
    assert!(recorded
        .iter()
        .any(|e| matches!(e, TurnEvent::TextDelta { text } if text.contains("tool_limit_reached"))));
    assert_eq!(
        recorded.last(),
        Some(&TurnEvent::TurnComplete {
            stop_reason: Some("tool_round_limit_synthesized".into())
        })
    );
}

#[tokio::test]
async fn uses_environment_key_and_names_it_on_auth_rejection() {
    let (base_url, server) = stub(|socket| {
        respond(
            socket,
            "401 Unauthorized",
            "application/json",
            r#"{"error":{"message":"rejected env-test-secret"}}"#,
        )
    })
    .await;
    let var = format!("COCKPIT_TEST_KEY_{}", new_id());
    std::env::set_var(&var, "env-test-secret");
    let mut cfg = config(base_url);
    cfg.api_key_env = Some(var.clone());
    let result = adapter(&cfg).send_turn(request()).await;
    // Leave the key available until the adapter has issued the request.
    let recorded_events = events(result.unwrap()).await;
    std::env::remove_var(&var);

    let [TurnEvent::TurnError {
        code,
        message,
        retryable,
    }] = recorded_events.as_slice()
    else {
        panic!("expected one auth error, got {recorded_events:?}");
    };
    assert_eq!(code, "auth");
    assert!(!retryable);
    assert!(message.contains(&var));
    assert!(!message.contains("env-test-secret"));
    assert_eq!(
        server.await.unwrap().headers["authorization"],
        "Bearer env-test-secret"
    );
}

#[tokio::test]
async fn key_file_takes_precedence_and_is_read_at_request_time() {
    let (base_url, server) =
        stub(|socket| respond(socket, "200 OK", "text/event-stream", "data: [DONE]\n\n")).await;
    let key_file = TestFile::with_contents(b"old-file-test-secret");
    let mut cfg = config(base_url);
    cfg.api_key_env = Some(format!("COCKPIT_TEST_MISSING_KEY_{}", new_id()));
    cfg.api_key_file = Some(key_file.0.to_str().unwrap().to_owned());
    let backend = adapter(&cfg);
    std::fs::write(&key_file.0, b"  new-file-test-secret\n").unwrap();
    let handle = backend.send_turn(request()).await.unwrap();
    assert_eq!(
        events(handle).await,
        vec![TurnEvent::TurnComplete { stop_reason: None }]
    );
    assert_eq!(
        server.await.unwrap().headers["authorization"],
        "Bearer new-file-test-secret"
    );
}

#[tokio::test]
async fn missing_environment_key_names_the_variable() {
    let mut cfg = config("http://127.0.0.1:1/v1".into());
    let var = format!("COCKPIT_TEST_MISSING_KEY_{}", new_id());
    cfg.api_key_env = Some(var.clone());
    let error = adapter(&cfg).send_turn(request()).await.err().unwrap();
    assert!(error.to_string().contains(&var));
}

#[tokio::test]
async fn cancellation_closes_in_flight_stream() {
    let (base_url, server) = stub(|mut socket| async move {
        start_sse(&mut socket).await;
        sse_chunk(
            &mut socket,
            "data: {\"choices\":[{\"delta\":{\"content\":\"before cancel\"}}]}\n\n",
        )
        .await;
        assert_eq!(socket.read(&mut [0_u8]).await.unwrap(), 0);
    })
    .await;
    let mut handle = adapter(&config(base_url))
        .send_turn(request())
        .await
        .unwrap();
    assert_eq!(
        next_event(&mut handle).await,
        Some(TurnEvent::TextDelta {
            text: "before cancel".into()
        })
    );
    handle.cancel();
    assert_eq!(
        events(handle).await,
        vec![TurnEvent::TurnComplete {
            stop_reason: Some("cancelled".into())
        }]
    );
    server.await.unwrap();
}

#[tokio::test]
async fn lists_remote_models_and_uses_catalog_on_http_error() {
    let (base_url, server) = stub(|socket| {
        respond(
            socket,
            "200 OK",
            "application/json",
            r#"{"data":[{"id":"model-a"},{"id":"model-b"},{"id":"alias","display_name":"Claude Opus"},{"id":"opencode-go/claude-haiku-5-5"},{"id":"auto"}]}"#,
        )
    })
    .await;
    let mut cfg = config(base_url);
    cfg.model_catalog = vec!["fallback".into(), "anthropic/sonnet".into()];
    let live = adapter(&cfg);
    let models = live.list_models().await.unwrap();
    let mut hidden = request();
    hidden.model_id = "ALIAS".into();
    let err = live
        .send_turn(hidden)
        .await
        .err()
        .expect("hidden alias must be rejected");
    assert!(err.to_string().starts_with("model_policy:"));
    assert_eq!(models.len(), 2);
    for (model, id) in models.iter().zip(["model-a", "model-b"]) {
        assert_eq!(model.provider_id.0, "test-provider");
        assert_eq!(model.model_id, id);
        assert_eq!(model.display_name, id);
        assert_eq!(model.context_window, None);
        assert_eq!(model.supports_reasoning, None);
    }
    assert_eq!(
        server.await.unwrap().request_line,
        "GET /v1/models HTTP/1.1"
    );

    let (base_url, server) =
        stub(|socket| respond(socket, "500 Internal Server Error", "text/plain", "oops")).await;
    cfg.base_url = Some(base_url);
    let models = adapter(&cfg).list_models().await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].model_id, "fallback");
    assert_eq!(models[0].display_name, "fallback");
    assert_eq!(
        server.await.unwrap().request_line,
        "GET /v1/models HTTP/1.1"
    );
}

#[tokio::test]
async fn rejected_health_check_reports_source_without_key() {
    let (base_url, server) = stub(|socket| {
        respond(
            socket,
            "403 Forbidden",
            "text/plain",
            "rejected health-test-secret",
        )
    })
    .await;
    let key_file = TestFile::with_contents(b"health-test-secret");
    let source = key_file.0.to_str().unwrap();
    let mut cfg = config(base_url);
    cfg.api_key_file = Some(source.into());
    let health = adapter(&cfg).health_check().await.unwrap();
    assert!(health.reachable);
    assert_eq!(health.authenticated, Some(false));
    assert_eq!(
        health.message.as_deref(),
        Some(format!("auth rejected (check {source})").as_str())
    );
    let captured = server.await.unwrap();
    assert_eq!(captured.request_line, "GET /v1/models HTTP/1.1");
    assert_eq!(
        captured.headers["authorization"],
        "Bearer health-test-secret"
    );
}

#[tokio::test]
async fn interrupted_http_body_ends_turn_with_error() {
    let (close_socket, first_event_received) = oneshot::channel();
    let (base_url, server) = stub(|mut socket| async move {
        start_sse(&mut socket).await;
        sse_chunk(
            &mut socket,
            "data: {\"choices\":[{\"delta\":{\"content\":\"before failure\"}}]}\n\n",
        )
        .await;
        first_event_received.await.unwrap();
        // Closing without a final HTTP chunk produces a body read error.
    })
    .await;
    let mut handle = adapter(&config(base_url))
        .send_turn(request())
        .await
        .unwrap();
    assert_eq!(
        next_event(&mut handle).await,
        Some(TurnEvent::TextDelta {
            text: "before failure".into()
        })
    );
    close_socket.send(()).unwrap();
    assert!(matches!(
        events(handle).await.as_slice(),
        [TurnEvent::TurnError { .. }]
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn rate_limit_error_redacts_key_and_limits_body_snippet() {
    let (base_url, server) = stub(|socket| async move {
        let body = json!({
            "error": {
                "message": format!("rejected rate-test-secret {} tail marker", "é".repeat(300))
            }
        });
        respond(
            socket,
            "429 Too Many Requests",
            "application/json",
            &body.to_string(),
        )
        .await;
    })
    .await;
    let key_file = TestFile::with_contents(b"rate-test-secret");
    let mut cfg = config(base_url);
    cfg.api_key_file = Some(key_file.0.to_str().unwrap().into());
    let handle = adapter(&cfg).send_turn(request()).await.unwrap();
    let recorded_events = events(handle).await;
    let [TurnEvent::TurnError {
        code,
        message,
        retryable,
    }] = recorded_events.as_slice()
    else {
        panic!("expected one rate limit error, got {recorded_events:?}");
    };
    assert_eq!(code, "rate_limited");
    assert!(*retryable);
    assert!(message.contains("rejected [redacted]"));
    assert!(!message.contains("rate-test-secret"));
    assert!(!message.contains("tail marker"));
    server.await.unwrap();
}

#[tokio::test]
async fn go_chat_keeps_the_conversation_header_on_every_tool_round() {
    for base in [super::GO_BASE, super::GO_CHAT] {
        let backend = adapter(&ProviderConfig {
            base_url: Some(format!("{base}/")),
            ..Default::default()
        });
        for session in ["session-a", "session-a", "session-b"] {
            let (req, _) = backend.chat_request(session).await.unwrap();
            let request = req.try_clone().unwrap().build().unwrap();
            assert_eq!(
                request.url().as_str(),
                format!("{}/chat/completions", super::GO_CHAT)
            );
            assert_eq!(request.headers()["x-opencode-session"], session);
            assert!(request.headers()["user-agent"]
                .to_str()
                .unwrap()
                .starts_with("Cockpit/"));
        }
        let (probe, _) = backend
            .request(reqwest::Method::GET, "usage")
            .await
            .unwrap();
        assert_eq!(
            probe.build().unwrap().url().as_str(),
            format!("{}/usage", super::GO_BASE)
        );
    }
    let backend = adapter(&ProviderConfig {
        base_url: Some("https://ollama.com/v1".into()),
        ..Default::default()
    });
    let (req, _) = backend.chat_request("private").await.unwrap();
    assert!(!req
        .build()
        .unwrap()
        .headers()
        .contains_key("x-opencode-session"));
}
