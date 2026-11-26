#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use cockpit_core::{
    config::{Config, ProviderConfig},
    store::{MessageRecord, SessionRecord, UsageEventRecord, WorkspaceRecord},
    Attachment, BackendHealth, BackendRegistry, CancelToken, CockpitDb, Mode, ModelSpec,
    ProviderQuota, SessionId, TurnEvent, TurnRequest, UsageGranularity,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Instant,
};
use tauri::{Emitter, Manager, State};

struct AppState {
    db: Arc<CockpitDb>,
    config_path: PathBuf,
    config: RwLock<Config>,
    registry: RwLock<BackendRegistry>,
    active_cancels: Arc<Mutex<HashMap<String, CancelToken>>>,
}

#[derive(Clone, Debug, Serialize)]
struct TurnEventEnvelope {
    session_id: String,
    message_id: String,
    event: TurnEvent,
}

#[derive(Clone, Debug, Serialize)]
struct ProviderBootstrap {
    id: String,
    transport: String,
    binary: Option<String>,
    base_url: Option<String>,
    api_key_env: Option<String>,
    default_effort: Option<String>,
    health: BackendHealth,
    models: Vec<ModelSpec>,
}

#[derive(Clone, Debug, Serialize)]
struct BootstrapPayload {
    workspaces: Vec<WorkspaceRecord>,
    sessions: Vec<SessionRecord>,
    usage_events: Vec<UsageEventRecord>,
    providers: Vec<ProviderBootstrap>,
    quotas: Vec<ProviderQuota>,
}

#[derive(Clone, Debug, Serialize)]
struct SendTurnAck {
    session_title: String,
    user_message: MessageRecord,
    assistant_message: MessageRecord,
}

#[derive(Clone, Debug, Deserialize)]
struct SendTurnArgs {
    session_id: String,
    provider_id: String,
    model_id: String,
    mode: Mode,
    user_text: String,
    reasoning_effort: Option<String>,
    attachments: Option<Vec<Attachment>>,
}

#[derive(Clone, Debug, Deserialize)]
struct ProviderConfigPatch {
    transport: Option<String>,
    binary: Option<String>,
    base_url: Option<String>,
    api_key_env: Option<String>,
    default_effort: Option<String>,
}

#[tauri::command]
async fn bootstrap_state(state: State<'_, AppState>) -> Result<BootstrapPayload, String> {
    let workspaces = state.db.list_workspaces().map_err(|e| e.to_string())?;
    let sessions = state.db.list_sessions().map_err(|e| e.to_string())?;
    let usage_events = state.db.list_usage_events().map_err(|e| e.to_string())?;

    let cfg = state.config.read().unwrap().clone();
    let backends: Vec<(String, ProviderConfig, Option<Arc<dyn cockpit_core::Backend>>)> = {
        let reg = state.registry.read().unwrap();
        cfg.providers
            .into_iter()
            .map(|(id, pcfg)| {
                let backend = reg.get(&id);
                (id, pcfg, backend)
            })
            .collect()
    };

    let mut providers = Vec::with_capacity(backends.len());
    for (id, pcfg, backend) in backends {
        let (health, models) = match backend {
            Some(b) => {
                let h = b.health_check().await.unwrap_or(BackendHealth {
                    reachable: false,
                    authenticated: None,
                    version: None,
                    message: Some("Health check failed".into()),
                });
                let m = b.list_models().await.unwrap_or_default();
                (h, m)
            }
            None => (
                BackendHealth {
                    reachable: false,
                    authenticated: None,
                    version: None,
                    message: Some("Adapter not enabled in Phase 1".into()),
                },
                Vec::new(),
            ),
        };
        providers.push(ProviderBootstrap {
            id,
            transport: pcfg.transport,
            binary: pcfg.binary.map(|p| p.display().to_string()),
            base_url: pcfg.base_url,
            api_key_env: pcfg.api_key_env,
            default_effort: pcfg.default_effort,
            health,
            models,
        });
    }

    let quotas = cockpit_core::quota::check_all_provider_quotas().await;

    Ok(BootstrapPayload {
        workspaces,
        sessions,
        usage_events,
        providers,
        quotas,
    })
}

#[tauri::command]
async fn create_session(
    state: State<'_, AppState>,
    workspace_id: Option<String>,
    mode: Mode,
    title: String,
    active_provider: Option<String>,
    active_model: Option<String>,
) -> Result<SessionRecord, String> {
    state
        .db
        .create_session(
            workspace_id.as_deref(),
            mode,
            &title,
            active_provider.as_deref(),
            active_model.as_deref(),
        )
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn rename_session(
    state: State<'_, AppState>,
    session_id: String,
    title: String,
) -> Result<(), String> {
    state
        .db
        .rename_session(&session_id, &title)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_session(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    if let Some(token) = state.active_cancels.lock().unwrap().remove(&session_id) {
        token.cancel();
    }
    state
        .db
        .delete_session(&session_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn update_session_model(
    state: State<'_, AppState>,
    session_id: String,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    state
        .db
        .update_session_model(&session_id, &provider_id, &model_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn update_session_mode(
    state: State<'_, AppState>,
    session_id: String,
    mode: Mode,
    workspace_id: Option<String>,
) -> Result<(), String> {
    state
        .db
        .update_session_mode(&session_id, mode, workspace_id.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn upsert_workspace(
    state: State<'_, AppState>,
    name: String,
    root_path: String,
    default_provider: Option<String>,
    default_model: Option<String>,
) -> Result<WorkspaceRecord, String> {
    state
        .db
        .upsert_workspace(
            &name,
            &root_path,
            default_provider.as_deref(),
            default_model.as_deref(),
        )
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn invalidate_binding(
    state: State<'_, AppState>,
    binding_id: String,
) -> Result<(), String> {
    state
        .db
        .invalidate_binding(&binding_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn send_turn(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    args: SendTurnArgs,
) -> Result<SendTurnAck, String> {
    let backend = {
        let reg = state.registry.read().unwrap();
        reg.get(&args.provider_id)
            .ok_or_else(|| format!("Provider '{}' is not yet wired for live execution.", args.provider_id))?
    };

    let transport_kind = {
        let cfg = state.config.read().unwrap();
        cfg.providers
            .get(&args.provider_id)
            .map(|p| p.transport.clone())
            .unwrap_or_else(|| args.provider_id.clone())
    };

    // Look up session & workspace root
    let sessions = state.db.list_sessions().map_err(|e| e.to_string())?;
    let session = sessions
        .into_iter()
        .find(|s| s.id == args.session_id)
        .ok_or_else(|| format!("Session '{}' not found", args.session_id))?;

    let workspace_root: Option<PathBuf> = if let Some(ref ws_id) = session.workspace_id {
        state
            .db
            .list_workspaces()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|w| &w.id == ws_id)
            .map(|w| PathBuf::from(w.root_path))
    } else {
        None
    };

    // Auto-title fresh sessions from first user prompt
    let mut session_title = session.title.clone();
    if session.messages.is_empty() && !args.user_text.trim().is_empty() {
        let trimmed = args.user_text.trim();
        session_title = if trimmed.chars().count() > 54 {
            format!("{}…", trimmed.chars().take(54).collect::<String>().trim())
        } else {
            trimmed.to_string()
        };
        let _ = state.db.rename_session(&args.session_id, &session_title);
    }

    let _ = state
        .db
        .update_session_model(&args.session_id, &args.provider_id, &args.model_id);
    let _ = state.db.set_session_status(&args.session_id, "streaming");

    let attachments = args.attachments.unwrap_or_default();
    let attachments_json = serde_json::to_string(&attachments).unwrap_or_else(|_| "[]".into());

    let user_message = state
        .db
        .append_message(
            &args.session_id,
            "user",
            None,
            None,
            &args.user_text,
            &attachments_json,
        )
        .map_err(|e| e.to_string())?;

    let assistant_message = state
        .db
        .append_message(
            &args.session_id,
            "assistant",
            Some(&args.provider_id),
            Some(&args.model_id),
            "",
            "[]",
        )
        .map_err(|e| e.to_string())?;

    let existing_binding = state
        .db
        .get_active_binding(&args.session_id, &args.provider_id, &transport_kind, &args.model_id)
        .map_err(|e| e.to_string())?;

    let req = TurnRequest {
        session_id: SessionId(args.session_id.clone()),
        provider_session_id: existing_binding.as_ref().map(|b| b.provider_session_id.clone()),
        model_id: args.model_id.clone(),
        mode: args.mode,
        workspace_root,
        seed_prefix: None,
        context_delta: None,
        user_text: args.user_text.clone(),
        attachments,
        mcp_binding: None,
        tools: Vec::new(),
        reasoning_effort: args.reasoning_effort.clone(),
    };

    let db = state.db.clone();
    let active_cancels = state.active_cancels.clone();
    let session_id = args.session_id.clone();
    let message_id = assistant_message.id.clone();
    let message_seq = assistant_message.seq;
    let workspace_id = session.workspace_id.clone();
    let provider_id = args.provider_id.clone();
    let model_id = args.model_id.clone();
    let mode = args.mode;
    let usage_source = match backend.capabilities().usage_granularity {
        UsageGranularity::ExactTokens => "exact",
        UsageGranularity::EstimatedOnly => "estimated",
        UsageGranularity::None => "unavailable",
    }
    .to_string();

    tokio::spawn(async move {
        let started_at = Instant::now();
        let mut handle = match backend.send_turn(req).await {
            Ok(h) => h,
            Err(err) => {
                let err_msg = err.to_string();
                let _ = db.update_assistant_message(&message_id, "", None, Some("error"));
                let _ = db.set_session_status(&session_id, "error");
                let _ = window.emit(
                    "cockpit://turn-event",
                    TurnEventEnvelope {
                        session_id,
                        message_id,
                        event: TurnEvent::TurnError {
                            code: "adapter_error".into(),
                            message: err_msg,
                            retryable: false,
                        },
                    },
                );
                return;
            }
        };

        let token = handle.cancel_token();
        active_cancels.lock().unwrap().insert(session_id.clone(), token);

        let mut content_buf = String::new();
        let mut reasoning_buf = String::new();
        let mut stop_reason: Option<String> = None;
        let mut bound_remote_id: Option<String> =
            existing_binding.map(|b| b.provider_session_id);
        let mut had_error = false;

        while let Some(ev) = handle.events.recv().await {
            match &ev {
                TurnEvent::SessionBound {
                    provider_session_id,
                } => {
                    bound_remote_id = Some(provider_session_id.clone());
                    let _ = db.upsert_session_binding(
                        &session_id,
                        &provider_id,
                        &transport_kind,
                        &model_id,
                        provider_session_id,
                        message_seq,
                    );
                }
                TurnEvent::TextDelta { text } => {
                    content_buf.push_str(text);
                }
                TurnEvent::ReasoningDelta { text } => {
                    reasoning_buf.push_str(text);
                }
                TurnEvent::ToolCallStart {
                    call_id,
                    name,
                    args_json,
                    is_subagent,
                } => {
                    let _ = db.record_tool_start(
                        &session_id,
                        &message_id,
                        call_id,
                        name,
                        *is_subagent,
                        args_json,
                    );
                }
                TurnEvent::ToolCallResult {
                    call_id,
                    output,
                    is_error,
                    duration_ms,
                } => {
                    let _ = db.record_tool_result(
                        &session_id,
                        &message_id,
                        call_id,
                        output,
                        *is_error,
                        *duration_ms,
                    );
                }
                TurnEvent::UsageReport {
                    input,
                    output,
                    cache_read,
                    cache_write,
                    reasoning,
                    raw_json,
                } => {
                    let latency = started_at.elapsed().as_millis() as u64;
                    let _ = db.record_usage_event(
                        &session_id,
                        Some(&message_id),
                        workspace_id.as_deref(),
                        &provider_id,
                        &model_id,
                        "driver",
                        mode,
                        *input,
                        *output,
                        *cache_read,
                        *cache_write,
                        *reasoning,
                        Some(latency),
                        &usage_source,
                        raw_json.as_ref(),
                    );
                }
                TurnEvent::TurnComplete { stop_reason: sr } => {
                    stop_reason = sr.clone();
                }
                TurnEvent::TurnError { .. } => {
                    had_error = true;
                    stop_reason = Some("error".into());
                }
                TurnEvent::Warning { .. } => {}
            }

            let _ = window.emit(
                "cockpit://turn-event",
                TurnEventEnvelope {
                    session_id: session_id.clone(),
                    message_id: message_id.clone(),
                    event: ev,
                },
            );
        }

        let reasoning_opt = if reasoning_buf.is_empty() {
            None
        } else {
            Some(reasoning_buf.as_str())
        };
        let _ = db.update_assistant_message(
            &message_id,
            &content_buf,
            reasoning_opt,
            stop_reason.as_deref(),
        );
        if let Some(remote_id) = bound_remote_id {
            let _ = db.upsert_session_binding(
                &session_id,
                &provider_id,
                &transport_kind,
                &model_id,
                &remote_id,
                message_seq,
            );
        }
        let _ = db.set_session_status(&session_id, if had_error { "error" } else { "idle" });
        active_cancels.lock().unwrap().remove(&session_id);
    });

    Ok(SendTurnAck {
        session_title,
        user_message,
        assistant_message,
    })
}

#[tauri::command]
async fn cancel_turn(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    if let Some(token) = state.active_cancels.lock().unwrap().remove(&session_id) {
        token.cancel();
    }
    let _ = state.db.set_session_status(&session_id, "idle");
    Ok(())
}

#[tauri::command]
async fn check_provider_health(
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<BackendHealth, String> {
    let backend = state.registry.read().unwrap().get(&provider_id);
    match backend {
        Some(b) => b.health_check().await.map_err(|e| e.to_string()),
        None => Ok(BackendHealth {
            reachable: false,
            authenticated: None,
            version: None,
            message: Some("Adapter not enabled in Phase 1".into()),
        }),
    }
}

#[tauri::command]
async fn refresh_provider_models(
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<Vec<ModelSpec>, String> {
    let backend = state.registry.read().unwrap().get(&provider_id);
    match backend {
        Some(b) => b.list_models().await.map_err(|e| e.to_string()),
        None => Ok(Vec::new()),
    }
}

#[tauri::command]
async fn update_provider_config(
    state: State<'_, AppState>,
    provider_id: String,
    patch: ProviderConfigPatch,
) -> Result<(), String> {
    let updated_cfg = {
        let mut cfg = state.config.write().unwrap();
        let entry = cfg
            .providers
            .entry(provider_id.clone())
            .or_insert_with(|| ProviderConfig {
                transport: patch.transport.clone().unwrap_or_else(|| "agy_cli".into()),
                binary: None,
                base_url: None,
                api_key_env: None,
                auth_source: None,
                default_effort: None,
                model_catalog: Vec::new(),
            });
        if let Some(t) = patch.transport {
            entry.transport = t;
        }
        if let Some(b) = patch.binary {
            entry.binary = if b.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(b.trim()))
            };
        }
        if let Some(u) = patch.base_url {
            entry.base_url = if u.trim().is_empty() { None } else { Some(u) };
        }
        if let Some(k) = patch.api_key_env {
            entry.api_key_env = if k.trim().is_empty() { None } else { Some(k) };
        }
        if let Some(e) = patch.default_effort {
            entry.default_effort = Some(e);
        }
        cfg.clone()
    };

    let _ = updated_cfg.save(&state.config_path);
    let new_reg = BackendRegistry::from_config(&updated_cfg);
    *state.registry.write().unwrap() = new_reg;
    Ok(())
}

#[tauri::command]
async fn check_provider_quotas() -> Result<Vec<ProviderQuota>, String> {
    Ok(cockpit_core::quota::check_all_provider_quotas().await)
}

/// Phase 0 mock IPC smoke test retained for quick event-channel verification.
#[tauri::command]
async fn stream_mock_turn(window: tauri::WebviewWindow) -> Result<(), String> {
    for text in [
        "Hello", " from", " Cockpit.", " This", " text", " arrived", " over", " the", " event",
        " channel.",
    ] {
        window
            .emit(
                "cockpit://turn-event",
                TurnEvent::TextDelta { text: text.into() },
            )
            .map_err(|error| error.to_string())?;
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    }
    window
        .emit(
            "cockpit://turn-event",
            TurnEvent::TurnComplete {
                stop_reason: Some("mock_complete".into()),
            },
        )
        .map_err(|error| error.to_string())
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("cockpit"));
            let db_path = data_dir.join("cockpit.db");
            let db = Arc::new(CockpitDb::open(&db_path)?);

            let home_dir = app
                .path()
                .home_dir()
                .unwrap_or_else(|_| PathBuf::from("."));
            let config_path = Config::default_path(&home_dir);
            let config = Config::load_or_default(&config_path);
            let registry = BackendRegistry::from_config(&config);

            app.manage(AppState {
                db,
                config_path,
                config: RwLock::new(config),
                registry: RwLock::new(registry),
                active_cancels: Arc::new(Mutex::new(HashMap::new())),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap_state,
            create_session,
            rename_session,
            delete_session,
            update_session_model,
            update_session_mode,
            upsert_workspace,
            invalidate_binding,
            send_turn,
            cancel_turn,
            check_provider_health,
            refresh_provider_models,
            update_provider_config,
            check_provider_quotas,
            stream_mock_turn
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Cockpit desktop shell");
}
