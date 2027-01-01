use super::*;
use crate::{store::new_id, tools, Attachment, HistoryMessage, Mode, SandboxPolicy, SessionId};
use std::{collections::BTreeMap, future::Future};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

const TEST_TIMEOUT: Duration = Duration::from_secs(5);
const ACCESS_TOKEN: &str = "test-access-token";
const REFRESH_TOKEN: &str = "test-refresh-token";
const NEW_ACCESS_TOKEN: &str = "rotated-test-access-token";
const API_KEY: &str = "api-key-SECRET-xyz";
const UNUSED_OAUTH_TOKEN: &str = "OAUTH_TOKEN_SHOULD_NOT_BE_USED";

struct HttpRequest {
    request_line: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl HttpRequest {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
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
            request_line: request_line.trim_end().into(),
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

async fn respond_sse(mut socket: TcpStream, payload: String) {
    socket
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    // Small HTTP chunks exercise buffering across splits inside SSE lines.
    for chunk in payload.as_bytes().chunks(37) {
        let size = format!("{:x}\r\n", chunk.len());
        socket.write_all(size.as_bytes()).await.unwrap();
        socket.write_all(chunk).await.unwrap();
        socket.write_all(b"\r\n").await.unwrap();
    }
    socket.write_all(b"0\r\n\r\n").await.unwrap();
}

fn completed(text: &str) -> String {
    let delta = json!({"type": "response.output_text.delta", "delta": text});
    let complete = json!({
        "type": "response.completed",
        "response": {
            "status": "completed",
            "output": [{"type": "message", "content": [{"type": "output_text", "text": text}]}],
            "usage": {"input_tokens": 125, "output_tokens": 5},
        },
    });
    format!("data: {delta}\n\ndata: {complete}\n\ndata: [DONE]\n\n")
}

fn write_round() -> String {
    let reasoning_delta = json!({
        "type": "response.reasoning_summary_text.delta",
        "delta": "Thinking...",
    });
    let text_delta = json!({"type": "response.output_text.delta", "delta": "Let me write that."});
    let function_call = json!({
        "type": "function_call",
        "id": "fc_1",
        "call_id": "call_1",
        "name": "Write",
        "arguments": r#"{"file_path":"note.txt","content":"hello grok"}"#,
    });
    let item_done = json!({"type": "response.output_item.done", "item": function_call});
    let arguments_delta = json!({
        "type": "response.function_call_arguments.delta",
        "delta": "ignored in favor of final call",
    });
    let complete = json!({
        "type": "response.completed",
        "response": {
            "status": "completed",
            "output": [
                {"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "ENC_BLOB_123"},
                function_call,
            ],
            "usage": {
                "input_tokens": 100,
                "output_tokens": 20,
                "input_tokens_details": {"cached_tokens": 30},
                "output_tokens_details": {"reasoning_tokens": 5},
            },
        },
    });
    format!(
        "event: response.reasoning_summary_text.delta\ndata: {reasoning_delta}\n\ndata: {text_delta}\n\ndata: {item_done}\n\ndata: {arguments_delta}\n\ndata: {complete}\n\ndata: [DONE]\n\n"
    )
}

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cockpit-grok-adapter-{}", new_id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn adapter(listener: &TcpListener, token_path: PathBuf) -> GrokOAuthAdapter {
    configured_adapter(listener, token_path, &oauth_config())
}

fn oauth_config() -> ProviderConfig {
    ProviderConfig {
        enabled: true,
        transport: "grok_oauth".into(),
        default_effort: Some("high".into()),
        ..ProviderConfig::default()
    }
}

fn configured_adapter(
    listener: &TcpListener,
    token_path: PathBuf,
    cfg: &ProviderConfig,
) -> GrokOAuthAdapter {
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let base_url = format!("{issuer}/v1///");
    let provider_id = match cfg.transport.as_str() {
        "grok_api" => "grok_api",
        _ => "grok",
    };
    GrokOAuthAdapter::with_config(provider_id.into(), cfg, &base_url, issuer, token_path, true)
}

fn api_config(temp: &TestDir) -> ProviderConfig {
    ProviderConfig {
        transport: "grok_api".into(),
        auth_source: Some(temp.0.join("grok_oauth.json").display().to_string()),
        ..oauth_config()
    }
}

fn write_api_key(temp: &TestDir) -> String {
    let path = temp.0.join("grok_api.key");
    std::fs::write(&path, format!("  {API_KEY}\n")).unwrap();
    path.display().to_string()
}

fn api_adapter(listener: &TcpListener, temp: &TestDir, with_key: bool) -> GrokOAuthAdapter {
    let mut cfg = api_config(temp);
    cfg.api_key_file = with_key.then(|| write_api_key(temp));
    configured_adapter(listener, temp.0.join("grok_oauth.json"), &cfg)
}

fn save_unused_oauth_token(temp: &TestDir, expires_at_ms: i64) {
    xai_oauth::save_token(
        &temp.0.join("grok_oauth.json"),
        &TokenPair {
            access_token: UNUSED_OAUTH_TOKEN.into(),
            refresh_token: REFRESH_TOKEN.into(),
            expires_at_ms,
        },
    )
    .unwrap();
}

fn save_credentials(path: &std::path::Path) {
    xai_oauth::save_token(
        path,
        &TokenPair {
            access_token: ACCESS_TOKEN.into(),
            refresh_token: REFRESH_TOKEN.into(),
            expires_at_ms: i64::MAX,
        },
    )
    .unwrap();
}

fn turn() -> TurnRequest {
    TurnRequest {
        session_id: SessionId("session".into()),
        provider_session_id: Some("unused-session-binding".into()),
        model_id: "grok-4.7-max".into(),
        mode: Mode::Chat,
        approval_policy: Default::default(),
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

async fn events(mut handle: TurnHandle) -> Vec<TurnEvent> {
    timeout(TEST_TIMEOUT, async {
        let mut result = Vec::new();
        while let Some(event) = handle.events.recv().await {
            result.push(event);
        }
        result
    })
    .await
    .expect("turn events timed out")
}

fn assert_proxy_headers(request: &HttpRequest, access_token: &str) {
    assert_eq!(request.request_line, "POST /v1/responses HTTP/1.1");
    assert!(request.headers.get("authorization") == Some(&format!("Bearer {access_token}")));
    assert_eq!(request.headers["x-xai-token-auth"], "xai-grok-cli");
    assert_eq!(
        request.headers["x-authenticateresponse"],
        "authenticate-response"
    );
    assert_eq!(request.headers["x-grok-client-mode"], "headless");
    assert_eq!(request.headers["x-grok-client-identifier"], "grok-shell");
    assert_eq!(
        request.headers["x-grok-client-version"],
        std::env::var("COCKPIT_GROK_CLIENT_VERSION")
            .unwrap_or_else(|_| xai_oauth::DEFAULT_GROK_CLIENT_VERSION.into())
    );
}

fn assert_api_headers(request: &HttpRequest, request_line: &str) {
    assert_eq!(request.request_line, request_line);
    assert!(request.headers.get("authorization") == Some(&format!("Bearer {API_KEY}")));
    assert!(request.headers.keys().all(|header| {
        !header.starts_with("x-grok-")
            && header != "x-xai-token-auth"
            && header != "x-authenticateresponse"
    }));
}

async fn assert_no_request(listener: &TcpListener) {
    assert!(timeout(Duration::from_millis(100), listener.accept())
        .await
        .is_err());
}

#[test]
fn maps_reasoning_effort_and_context_window() {
    assert_eq!(map_grok_effort("grok-5-beta", "xhigh"), "max");
    assert_eq!(map_grok_effort("grok-4.7", "xhigh"), "xhigh");
    assert_eq!(map_grok_effort("grok-4.7", "max"), "xhigh");
    assert_eq!(map_grok_effort("grok-4.6", "medium"), "medium");
    assert_eq!(
        split_model_and_effort("grok-4.7-high"),
        ("grok-4.7", Some("high"))
    );
    assert_eq!(split_model_and_effort("grok-5-beta"), ("grok-5-beta", None));
    assert_eq!(context_window("grok-5-beta"), Some(256_000));
    assert_eq!(context_window("grok-4.7"), Some(500_000));
    assert_eq!(context_window("grok-4.6"), Some(500_000));
    assert_eq!(context_window("grok-4.5"), Some(500_000));
    assert_eq!(context_window("grok-4.3"), Some(1_000_000));
    assert_eq!(context_window("grok-4.1"), None);
}

#[tokio::test]
async fn replays_history_and_encrypted_reasoning_across_tool_rounds() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    let token_path = temp.0.join("tokens.json");
    save_credentials(&token_path);
    let adapter = adapter(&listener, token_path);
    let server = tokio::spawn(async move {
        let first = stub_request(&listener, |socket| respond_sse(socket, write_round())).await;
        let second = stub_request(&listener, |socket| {
            respond_sse(socket, completed("Wrote it."))
        })
        .await;
        (first, second)
    });

    let mut req = turn();
    req.mode = Mode::Work;
    req.reasoning_effort = Some("max".into());
    req.workspace_root = Some(temp.0.clone());
    req.sandbox_policy = Some(SandboxPolicy::WorkspaceWrite);
    req.tools = tools::builtin_specs();
    req.seed_prefix = Some("seed".into());
    req.context_delta = Some("context".into());
    req.history = vec![
        HistoryMessage {
            role: HistoryRole::User,
            content: "previous question".into(),
        },
        HistoryMessage {
            role: HistoryRole::Assistant,
            content: "previous answer".into(),
        },
    ];
    let recorded = events(adapter.send_turn(req).await.unwrap()).await;
    assert!(recorded.contains(&TurnEvent::ReasoningDelta {
        text: "Thinking...".into()
    }));
    for text in ["Let me write that.", "Wrote it."] {
        assert!(recorded.contains(&TurnEvent::TextDelta { text: text.into() }));
    }
    assert_eq!(
        recorded.iter().filter(|event| matches!(event, TurnEvent::ToolCallStart { call_id, name, is_subagent: false, .. } if call_id == "call_1" && name == "Write")).count(),
        1
    );
    assert!(recorded.iter().any(|event| matches!(event, TurnEvent::ToolCallResult { call_id, is_error: false, duration_ms: Some(_), .. } if call_id == "call_1")));
    assert!(recorded.iter().any(|event| matches!(
        event,
        TurnEvent::UsageReport {
            input: Some(100),
            output: Some(20),
            cache_read: Some(30),
            cache_write: None,
            reasoning: Some(5),
            ..
        }
    )));
    assert!(recorded
        .iter()
        .all(|event| !matches!(event, TurnEvent::SessionBound { .. })));
    assert_eq!(
        recorded.last(),
        Some(&TurnEvent::TurnComplete {
            stop_reason: Some("end_turn".into())
        })
    );
    assert_eq!(
        std::fs::read_to_string(temp.0.join("note.txt")).unwrap(),
        "hello grok"
    );

    let (first, second) = server.await.unwrap();
    assert_proxy_headers(&first, ACCESS_TOKEN);
    assert_proxy_headers(&second, ACCESS_TOKEN);
    let first = first.json();
    assert_eq!(first["model"], "grok-4.7");
    assert_eq!(first["reasoning"], json!({"effort": "xhigh"}));
    assert_eq!(first["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(first["stream"], true);
    assert!(first.get("messages").is_none());
    assert!(first.get("previous_response_id").is_none());
    assert!(first.get("max_output_tokens").is_none());
    assert_eq!(
        first["input"],
        json!([
            {"role": "system", "content": "seed"},
            {"role": "system", "content": "context"},
            {"role": "user", "content": "previous question"},
            {"role": "assistant", "content": "previous answer"},
            {"role": "user", "content": "latest user message"},
        ])
    );
    assert!(first["tools"][0]["name"].is_string());
    assert!(first["tools"][0].get("function").is_none());
    assert!(first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["type"] == "function"
            && tool["name"] == "Write"
            && tool["parameters"].is_object()));
    assert_eq!(first["tool_choice"], "auto");
    assert_eq!(first["parallel_tool_calls"], true);

    let second = second.json();
    let replay = second["input"].as_array().unwrap();
    assert_eq!(replay.len(), 8);
    assert_eq!(
        replay[5],
        json!({
            "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "ENC_BLOB_123",
        })
    );
    assert_eq!(replay[6]["type"], "function_call");
    assert_eq!(replay[6]["call_id"], "call_1");
    assert!(replay[6].get("id").is_none());
    assert_eq!(replay[7]["type"], "function_call_output");
    assert_eq!(replay[7]["call_id"], "call_1");
    assert_eq!(replay[7]["output"], "wrote 10 bytes to note.txt");
}

#[tokio::test]
async fn rejects_write_in_readonly_sandbox() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    let token_path = temp.0.join("tokens.json");
    save_credentials(&token_path);
    let adapter = adapter(&listener, token_path);
    let server = tokio::spawn(async move {
        stub_request(&listener, |socket| respond_sse(socket, write_round())).await;
        stub_request(&listener, |socket| {
            respond_sse(socket, completed("Could not write."))
        })
        .await
    });

    let mut req = turn();
    req.mode = Mode::Work;
    req.workspace_root = Some(temp.0.clone());
    req.sandbox_policy = Some(SandboxPolicy::ReadOnly);
    req.tools = tools::builtin_specs();
    let recorded = events(adapter.send_turn(req).await.unwrap()).await;
    assert!(recorded.iter().any(|event| matches!(
        event, TurnEvent::ToolCallResult { output, is_error: true, .. } if output.contains("read-only")
    )));
    assert!(!temp.0.join("note.txt").exists());

    let second = server.await.unwrap().json();
    assert_eq!(second["input"][3]["type"], "function_call_output");
    assert!(second["input"][3]["output"]
        .as_str()
        .unwrap()
        .contains("read-only"));
}

#[tokio::test]
async fn preserves_authenticated_health_when_subscription_is_restricted() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    let token_path = temp.0.join("tokens.json");
    save_credentials(&token_path);
    let adapter = adapter(&listener, token_path.clone());
    let server = tokio::spawn(async move {
        stub_request(&listener, |socket| async move {
            let body = json!({"error": {"message": format!(
                "The caller does not have permission to execute the specified operation: {ACCESS_TOKEN}"
            )}});
            respond(socket, "403 Forbidden", "application/json", &body.to_string()).await;
        }).await
    });

    assert!(matches!(
        events(adapter.send_turn(turn()).await.unwrap()).await.as_slice(),
        [TurnEvent::TurnError { code, message, retryable: false }]
        if code == "grok_tier_restricted"
            && message.contains("does not have permission")
            && message.contains("[redacted]")
            && !message.contains(ACCESS_TOKEN)
    ));
    assert_eq!(
        adapter.health_check().await.unwrap().authenticated,
        Some(true)
    );
    assert!(token_path.exists());
    server.await.unwrap();
}

#[tokio::test]
async fn refreshes_and_retries_once_after_401() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    let token_path = temp.0.join("tokens.json");
    save_credentials(&token_path);
    let adapter = adapter(&listener, token_path.clone());
    let server = tokio::spawn(async move {
        let first = stub_request(&listener, |socket| async move {
            respond(
                socket,
                "401 Unauthorized",
                "application/json",
                r#"{"error":"invalid_token"}"#,
            )
            .await;
        })
        .await;
        assert_proxy_headers(&first, ACCESS_TOKEN);
        let refresh = stub_request(&listener, |socket| async move {
            let body = json!({"access_token": NEW_ACCESS_TOKEN, "refresh_token": "new-refresh-token", "expires_in": 3600});
            respond(socket, "200 OK", "application/json", &body.to_string()).await;
        }).await;
        assert_eq!(refresh.request_line, "POST /oauth2/token HTTP/1.1");
        let form = String::from_utf8(refresh.body).unwrap();
        assert!(form.contains("grant_type=refresh_token"));
        assert!(form.contains(&format!("refresh_token={REFRESH_TOKEN}")));
        let retry = stub_request(&listener, |socket| {
            respond_sse(socket, completed("Recovered."))
        })
        .await;
        assert_proxy_headers(&retry, NEW_ACCESS_TOKEN);
        assert_eq!(first.json(), retry.json());
    });

    let recorded = events(adapter.send_turn(turn()).await.unwrap()).await;
    assert!(recorded.contains(&TurnEvent::TextDelta {
        text: "Recovered.".into()
    }));
    assert!(matches!(
        recorded.last(),
        Some(TurnEvent::TurnComplete { .. })
    ));
    assert_eq!(
        xai_oauth::load_token(&token_path)
            .unwrap()
            .unwrap()
            .access_token,
        NEW_ACCESS_TOKEN
    );
    server.await.unwrap();
}

#[tokio::test]
async fn requests_authentication_without_opening_an_inference_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    let key_path = temp.0.join("unused_api.key");
    std::fs::write(&key_path, "SHOULD_NOT_USE_API_KEY").unwrap();
    let cfg = ProviderConfig {
        api_key_file: Some(key_path.display().to_string()),
        api_key_env: Some("COCKPIT_TEST_GROK_OAUTH_UNUSED_KEY_ENV".into()),
        ..oauth_config()
    };
    let adapter = configured_adapter(&listener, temp.0.join("missing-token-file.json"), &cfg);
    assert!(matches!(
        events(adapter.send_turn(turn()).await.unwrap()).await.as_slice(),
        [TurnEvent::TurnError { code, retryable: false, .. }] if code == "grok_auth_required"
    ));
    assert_no_request(&listener).await;
}

#[tokio::test]
async fn api_key_streams_chat_and_executes_work_tools_without_oauth() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    save_unused_oauth_token(&temp, 0);
    let adapter = api_adapter(&listener, &temp, true);
    let serve = async {
        let chat = stub_request(&listener, |socket| {
            respond_sse(socket, completed("Chat response."))
        })
        .await;
        let first = stub_request(&listener, |socket| respond_sse(socket, write_round())).await;
        let second = stub_request(&listener, |socket| {
            let (prefix, suffix) = API_KEY.split_at(8);
            let mut response = String::new();
            for kind in [
                "response.output_text.delta",
                "response.reasoning_summary_text.delta",
            ] {
                for delta in [prefix, suffix] {
                    let item = json!({"type": kind, "delta": delta});
                    response.push_str(&format!("data: {item}\n\n"));
                }
            }
            response.push_str(&completed("Wrote note.txt."));
            respond_sse(socket, response)
        })
        .await;
        for request in [&chat, &first, &second] {
            assert_api_headers(request, "POST /v1/responses HTTP/1.1");
            assert_eq!(request.json()["model"], "grok-4.7");
        }
        assert!(chat.json().get("tools").is_none());
        assert_eq!(second.json()["input"][3]["type"], "function_call_output");
        assert_eq!(
            second.json()["input"][3]["output"],
            "wrote 10 bytes to note.txt"
        );
    };
    let send = async {
        let chat = events(adapter.send_turn(turn()).await.unwrap()).await;
        assert!(chat.contains(&TurnEvent::TextDelta {
            text: "Chat response.".into()
        }));
        assert!(matches!(chat.last(), Some(TurnEvent::TurnComplete { .. })));

        let mut req = turn();
        req.mode = Mode::Work;
        req.workspace_root = Some(temp.0.clone());
        req.sandbox_policy = Some(SandboxPolicy::WorkspaceWrite);
        req.tools = tools::builtin_specs();
        let work = events(adapter.send_turn(req).await.unwrap()).await;
        assert!(work.contains(&TurnEvent::TextDelta {
            text: "Wrote note.txt.".into()
        }));
        assert!(work.contains(&TurnEvent::TextDelta {
            text: "[redacted]".into()
        }));
        assert!(work.contains(&TurnEvent::ReasoningDelta {
            text: "[redacted]".into()
        }));
        assert!(matches!(
            work.last(),
            Some(TurnEvent::TurnComplete { stop_reason }) if stop_reason.as_deref() == Some("end_turn")
        ));
        for event in chat.iter().chain(&work) {
            let encoded = serde_json::to_string(event).unwrap();
            assert!(!encoded.contains(API_KEY) && !encoded.contains(UNUSED_OAUTH_TOKEN));
            assert!(!encoded.contains(&API_KEY[..8]) && !encoded.contains(&API_KEY[8..]));
        }
        assert_eq!(
            std::fs::read_to_string(temp.0.join("note.txt")).unwrap(),
            "hello grok"
        );
    };
    tokio::join!(serve, send);
    assert_no_request(&listener).await;
    assert_eq!(
        xai_oauth::load_token(&temp.0.join("grok_oauth.json"))
            .unwrap()
            .unwrap()
            .expires_at_ms,
        0
    );
}

#[test]
fn api_key_never_uses_proxy_headers_even_on_the_oauth_proxy() {
    let temp = TestDir::new();
    let cfg = api_config(&temp);
    let adapter = GrokOAuthAdapter::new("grok_api".into(), &cfg);
    assert_eq!(adapter.base_url, DEFAULT_XAI_API_BASE_URL);
    let mut adapter = GrokOAuthAdapter::new(
        "grok_api".into(),
        &ProviderConfig {
            base_url: Some(DEFAULT_XAI_OAUTH_BASE_URL.into()),
            ..cfg
        },
    );
    let request = adapter
        .request(Method::POST, "responses", API_KEY)
        .unwrap()
        .build()
        .unwrap();
    let headers = request.headers();
    assert_eq!(headers.len(), 1);
    assert!(headers[AUTHORIZATION].is_sensitive());
    adapter.base_url = "https://evil.example/v1".into();
    assert!(adapter.request(Method::POST, "responses", API_KEY).is_err());
}

#[tokio::test]
async fn api_key_missing_does_not_fall_back_to_oauth() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    save_unused_oauth_token(&temp, i64::MAX);
    let adapter = api_adapter(&listener, &temp, false);

    assert!(matches!(
        events(adapter.send_turn(turn()).await.unwrap()).await.as_slice(),
        [TurnEvent::TurnError { code, retryable: false, .. }] if code == "grok_api_key_missing"
    ));
    let health = adapter.health_check().await.unwrap();
    assert!(health.reachable);
    assert_eq!(health.authenticated, Some(false));
    assert_eq!(health.version.as_deref(), Some("grok_api"));
    let models = adapter.list_models().await.unwrap();
    for fallback in ["grok-5-beta", "grok-4.7", "grok-4.6", "grok-4.5"] {
        assert!(models.iter().any(|model| {
            model.model_id == fallback && model.provider_id == ProviderId("grok_api".into())
        }));
    }
    assert_no_request(&listener).await;
}

#[tokio::test]
async fn api_key_errors_explain_permissions_and_never_refresh_oauth() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    save_unused_oauth_token(&temp, i64::MAX);
    let adapter = api_adapter(&listener, &temp, true);
    for (status, error_code, message_fragment, can_retry) in [
        (
            "401 Unauthorized",
            "grok_api_key_invalid",
            "Replace the API key",
            false,
        ),
        (
            "403 Forbidden",
            "grok_api_permission",
            "API beta teams",
            false,
        ),
        ("404 Not Found", "model_not_found", "grok-4.7-max", false),
        (
            "429 Too Many Requests",
            "rate_limited",
            "credit balance",
            true,
        ),
    ] {
        let serve = stub_request(&listener, |socket| async move {
            let body = json!({"error": {"message": format!("Upstream echoed {API_KEY}")}});
            respond(socket, status, "application/json", &body.to_string()).await;
        });
        let send = async { events(adapter.send_turn(turn()).await.unwrap()).await };
        let (request, recorded) = tokio::join!(serve, send);
        assert_api_headers(&request, "POST /v1/responses HTTP/1.1");
        assert!(matches!(
            recorded.as_slice(),
            [TurnEvent::TurnError { code, message, retryable }]
                if code == error_code && *retryable == can_retry
                && message.contains(message_fragment) && message.contains("[redacted]")
                && !message.contains(API_KEY)
        ));
    }
    assert_no_request(&listener).await;
}

#[tokio::test]
async fn api_key_health_checks_xai_and_lists_filtered_models() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    let mut cfg = api_config(&temp);
    cfg.api_key_file = Some(write_api_key(&temp));
    cfg.model_catalog = vec![
        "custom-model".into(),
        "grok-4.7".into(),
        "custom-model".into(),
    ];
    let adapter = configured_adapter(&listener, temp.0.join("grok_oauth.json"), &cfg);
    for (status, reachable, authenticated) in [
        ("200 OK", true, Some(true)),
        ("401 Unauthorized", true, Some(false)),
        ("500 Internal Server Error", false, None),
    ] {
        let serve = stub_request(&listener, |socket| async move {
            respond(socket, status, "text/plain", API_KEY).await;
        });
        let (request, health) = tokio::join!(serve, adapter.health_check());
        assert_api_headers(&request, "GET /v1/models HTTP/1.1");
        let health = health.unwrap();
        assert_eq!(health.reachable, reachable);
        assert_eq!(health.authenticated, authenticated);
        assert!(!health.message.unwrap().contains(API_KEY));
    }

    let serve = stub_request(&listener, |socket| async move {
        let models = [
            "grok-4.7",
            "grok-4.3",
            "grok-imagine",
            "grok-voice",
            "grok-tts",
            "grok-stt",
            "default",
            "Default",
            "xai/auto",
            "claude-sonnet",
            API_KEY,
        ];
        let mut data: Vec<_> = models.into_iter().map(|id| json!({"id": id})).collect();
        data.push(json!({"id": "opaque-id", "display_name": "Retired Sonnet"}));
        let body = json!({"data": data});
        respond(socket, "200 OK", "application/json", &body.to_string()).await;
    });
    let (request, models) = tokio::join!(serve, adapter.list_models());
    assert_api_headers(&request, "GET /v1/models HTTP/1.1");
    let models = models.unwrap();
    let ids: Vec<_> = models.iter().map(|model| model.model_id.as_str()).collect();
    assert!(
        ids == [
            "custom-model",
            "grok-4.7",
            "grok-4.3",
            "grok-5-beta",
            "grok-4.6",
            "grok-4.5"
        ]
    );
    assert!(models.iter().all(|model| model.provider_id.0 == "grok_api"));
    assert!(adapter.validate_model("opaque-id").is_err());
    assert!(adapter.validate_model("opaque-id-high").is_err());
}

#[tokio::test]
async fn unreadable_api_key_file_is_reported_without_a_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    let mut cfg = api_config(&temp);
    cfg.api_key_file = Some(temp.0.join("missing.key").display().to_string());
    let adapter = configured_adapter(&listener, temp.0.join("grok_oauth.json"), &cfg);
    let health = adapter.health_check().await.unwrap();
    assert!(health.reachable);
    assert_eq!(health.authenticated, Some(false));
    assert!(health
        .message
        .unwrap()
        .starts_with("Could not read API key file "));
    assert!(matches!(
        events(adapter.send_turn(turn()).await.unwrap()).await.as_slice(),
        [TurnEvent::TurnError { code, retryable: false, .. }] if code == "grok_api_key_error"
    ));
    assert_no_request(&listener).await;
}

#[tokio::test]
async fn sends_images_and_reports_incomplete_output() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    let token_path = temp.0.join("tokens.json");
    save_credentials(&token_path);
    let adapter = adapter(&listener, token_path);
    let image = temp.0.join("image.png");
    std::fs::write(&image, [1, 2, 3, 4]).unwrap();
    let server = tokio::spawn(async move {
        stub_request(&listener, |socket| async move {
            let incomplete = json!({
                "type": "response.incomplete",
                "response": {
                    "status": "incomplete",
                    "incomplete_details": {"reason": "max_output_tokens"},
                    "output": [],
                },
            });
            respond_sse(socket, format!("data: {incomplete}\n\n")).await;
        })
        .await
    });

    let mut req = turn();
    req.model_id = "grok-5-beta".into();
    req.user_text.clear();
    req.attachments.push(Attachment {
        path: image,
        media_type: Some("image/png".into()),
        display_name: None,
    });
    assert_eq!(
        events(adapter.send_turn(req).await.unwrap()).await,
        vec![TurnEvent::TurnComplete {
            stop_reason: Some("max_tokens".into())
        }],
    );
    let request = server.await.unwrap().json();
    assert_eq!(request["model"], "grok-5-beta");
    assert_eq!(request["reasoning"], json!({"effort": "high"}));
    assert!(request.get("tools").is_none());
    assert_eq!(
        request["input"],
        json!([{"role": "user", "content": [
            {"type": "input_image", "image_url": "data:image/png;base64,AQIDBA=="},
            {"type": "input_text", "text": " "},
        ]}])
    );
}

#[tokio::test]
async fn falls_back_to_done_items_and_fails_with_only_one_terminal_event() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    let token_path = temp.0.join("tokens.json");
    save_credentials(&token_path);
    let adapter = adapter(&listener, token_path);
    let server = tokio::spawn(async move {
        stub_request(&listener, |socket| async move {
            let item_done = json!({
                "type": "response.output_item.done",
                "item": {
                    "type": "function_call",
                    "id": "item",
                    "call_id": "call_1",
                    "name": "Write",
                    "arguments": "{}",
                },
            });
            respond_sse(socket, format!("data: {item_done}\n\ndata: [DONE]\n\n")).await;
        })
        .await;
        stub_request(&listener, |socket| async move {
            let failed = json!({
                "type": "response.failed",
                "response": {"error": {"message": format!("upstream echoed {ACCESS_TOKEN}")}},
            });
            respond_sse(socket, format!("data: {failed}\n\ndata: [DONE]\n\n")).await;
        })
        .await
    });

    let recorded = events(adapter.send_turn(turn()).await.unwrap()).await;
    assert!(matches!(
        recorded.as_slice(),
        [
            TurnEvent::ToolCallStart { .. },
            TurnEvent::ToolCallResult { output, is_error: true, .. },
            TurnEvent::TurnError { code, message, retryable: true },
        ] if output.contains("tool was not offered: Write")
            && code == "grok_upstream_error"
            && message == "upstream echoed [redacted]"
    ));
    let round_two = server.await.unwrap().json();
    assert_eq!(round_two["input"][2]["type"], "function_call_output");
    assert_eq!(round_two["input"][2]["call_id"], "call_1");
}

#[tokio::test]
async fn cancellation_interrupts_a_pending_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = TestDir::new();
    let token_path = temp.0.join("tokens.json");
    save_credentials(&token_path);
    let adapter = adapter(&listener, token_path);
    let (started, response_pending) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        stub_request(&listener, |mut socket| async move {
            started.send(()).unwrap();
            let mut byte = [0];
            assert_eq!(socket.read(&mut byte).await.unwrap(), 0);
        })
        .await
    });

    let handle = adapter.send_turn(turn()).await.unwrap();
    timeout(TEST_TIMEOUT, response_pending)
        .await
        .unwrap()
        .unwrap();
    handle.cancel();
    assert_eq!(
        events(handle).await,
        vec![TurnEvent::TurnComplete {
            stop_reason: Some("cancelled".into())
        }],
    );
    server.await.unwrap();
}
