#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use cockpit_core::{
    config::{Config, ProviderConfig},
    store::{MessageRecord, SessionRecord, UsageEventRecord, WorkflowRunRecord, WorkspaceRecord},
    workflow::default_workflows_dir,
    Attachment, BackendCapabilities, BackendHealth, BackendRegistry, CockpitDb, GateDecision, Mode,
    ModelSpec, PipelineRunner, ProviderQuota, SkillSummary, StartWorkflowRequest, TurnEvent,
    TurnEventEnvelope, TurnExecutor, TurnInput, WorkflowEvent, WorkflowEventSink, WorkflowSummary,
};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};
use tauri::{AppHandle, Emitter, Manager, State};

struct AppState {
    db: Arc<CockpitDb>,
    config_path: PathBuf,
    config: Arc<RwLock<Config>>,
    registry: Arc<RwLock<BackendRegistry>>,
    turns: Arc<TurnExecutor>,
    workflows: Arc<PipelineRunner>,
}

struct TauriWorkflowEventSink {
    app_handle: AppHandle,
}

impl WorkflowEventSink for TauriWorkflowEventSink {
    fn on_workflow_event(&self, event: WorkflowEvent) {
        let _ = self.app_handle.emit("cockpit://workflow-event", event);
    }

    fn on_turn_event(&self, envelope: TurnEventEnvelope) {
        let _ = self.app_handle.emit("cockpit://turn-event", envelope);
    }
}

#[derive(Clone, Debug, Serialize)]
struct ProviderBootstrap {
    id: String,
    enabled: bool,
    transport: String,
    binary: Option<String>,
    base_url: Option<String>,
    api_key_env: Option<String>,
    default_effort: Option<String>,
    capabilities: Option<BackendCapabilities>,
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
    workflows: Vec<WorkflowSummary>,
    workflow_runs: Vec<WorkflowRunRecord>,
    skill_dirs: Vec<String>,
    skills: Vec<SkillSummary>,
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
struct StartWorkflowArgs {
    session_id: String,
    workflow_id: String,
    provider_id: String,
    model_id: String,
    user_goal: String,
    reasoning_effort: Option<String>,
    #[serde(default)]
    check_commands: std::collections::HashMap<String, String>,
    #[serde(default)]
    skip_checks: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct ProviderConfigPatch {
    enabled: Option<bool>,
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
    let backends: Vec<(
        String,
        ProviderConfig,
        Option<Arc<dyn cockpit_core::Backend>>,
    )> = {
        let reg = state.registry.read().unwrap();
        cfg.providers
            .iter()
            .map(|(id, pcfg)| {
                let backend = reg.get(id);
                (id.clone(), pcfg.clone(), backend)
            })
            .collect()
    };

    let mut providers = Vec::with_capacity(backends.len());
    for (id, pcfg, backend) in backends {
        let capabilities = backend.as_ref().map(|b| b.capabilities());
        let (health, models) = if !pcfg.enabled {
            (
                BackendHealth {
                    reachable: false,
                    authenticated: None,
                    version: None,
                    message: Some("Provider disabled".into()),
                },
                Vec::new(),
            )
        } else {
            match backend {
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
            }
        };
        providers.push(ProviderBootstrap {
            id,
            enabled: pcfg.enabled,
            transport: pcfg.transport,
            binary: pcfg.binary.map(|p| p.display().to_string()),
            base_url: pcfg.base_url,
            api_key_env: pcfg.api_key_env,
            default_effort: pcfg.default_effort,
            capabilities,
            health,
            models,
        });
    }

    let quotas = cockpit_core::quota::check_all_provider_quotas_with_config(Some(&cfg)).await;
    let workflows = state.workflows.list_available();
    let workflow_runs = state.db.list_workflow_runs().map_err(|e| e.to_string())?;
    let skill_dirs: Vec<String> = state
        .config
        .read()
        .unwrap()
        .skill_dirs
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let first_ws_root = workspaces.first().map(|w| PathBuf::from(&w.root_path));
    let skills = state.workflows.list_skills(first_ws_root.as_deref());

    Ok(BootstrapPayload {
        workspaces,
        sessions,
        usage_events,
        providers,
        quotas,
        workflows,
        workflow_runs,
        skill_dirs,
        skills,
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
    state.workflows.stop_session_for_delete(&session_id).await;
    state.turns.cancel_session(&session_id);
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
async fn invalidate_binding(state: State<'_, AppState>, binding_id: String) -> Result<(), String> {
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
    if state
        .db
        .has_blocking_workflow_run(&args.session_id)
        .map_err(|e| e.to_string())?
    {
        return Err(
            "Session has an active workflow run or pending decision gate. Resolve or abort the workflow first."
                .into(),
        );
    }

    let is_enabled = {
        let cfg = state.config.read().unwrap();
        cfg.providers
            .get(&args.provider_id)
            .map(|p| p.enabled)
            .unwrap_or(true)
    };
    if !is_enabled {
        return Err(format!("Provider '{}' is disabled.", args.provider_id));
    }

    let backend = {
        let reg = state.registry.read().unwrap();
        reg.get(&args.provider_id).ok_or_else(|| {
            format!(
                "Provider '{}' is not yet wired for live execution.",
                args.provider_id
            )
        })?
    };

    let transport_kind = {
        let cfg = state.config.read().unwrap();
        cfg.providers
            .get(&args.provider_id)
            .map(|p| p.transport.clone())
            .unwrap_or_else(|| args.provider_id.clone())
    };

    let mut input = TurnInput::new(
        args.session_id,
        args.provider_id,
        transport_kind,
        args.model_id,
        args.mode,
        args.user_text,
    );
    input.reasoning_effort = args.reasoning_effort;
    input.attachments = args.attachments.unwrap_or_default();

    let mut started = state
        .turns
        .start_turn(backend, input)
        .map_err(|e| e.to_string())?;

    tokio::spawn(async move {
        while let Some(env) = started.events.recv().await {
            let _ = window.emit("cockpit://turn-event", env);
        }
    });

    Ok(SendTurnAck {
        session_title: started.session_title,
        user_message: started.user_message,
        assistant_message: started.assistant_message,
    })
}

#[tauri::command]
async fn cancel_turn(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    if !state.turns.cancel_session(&session_id) {
        let _ = state.db.set_session_status(&session_id, "idle");
    }
    Ok(())
}

#[tauri::command]
async fn check_provider_health(
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<BackendHealth, String> {
    let is_enabled = state
        .config
        .read()
        .unwrap()
        .providers
        .get(&provider_id)
        .map(|p| p.enabled)
        .unwrap_or(true);
    if !is_enabled {
        return Ok(BackendHealth {
            reachable: false,
            authenticated: None,
            version: None,
            message: Some("Provider disabled".into()),
        });
    }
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
                enabled: patch.enabled.unwrap_or(true),
                transport: patch.transport.clone().unwrap_or_else(|| "agy_cli".into()),
                binary: None,
                base_url: None,
                api_key_env: None,
                api_key_file: None,
                auth_source: None,
                default_effort: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                model_catalog: Vec::new(),
            });
        if let Some(en) = patch.enabled {
            entry.enabled = en;
        }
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
async fn check_provider_quotas(state: State<'_, AppState>) -> Result<Vec<ProviderQuota>, String> {
    let cfg = state.config.read().unwrap().clone();
    Ok(cockpit_core::quota::check_all_provider_quotas_with_config(Some(&cfg)).await)
}

#[tauri::command]
async fn list_workflows(state: State<'_, AppState>) -> Result<Vec<WorkflowSummary>, String> {
    Ok(state.workflows.list_available())
}

#[tauri::command]
async fn list_skills(
    state: State<'_, AppState>,
    workspace_id: Option<String>,
) -> Result<Vec<SkillSummary>, String> {
    let ws_root = match workspace_id {
        Some(id) => state
            .db
            .get_workspace(&id)
            .map_err(|e| e.to_string())?
            .map(|w| PathBuf::from(w.root_path)),
        None => None,
    };
    Ok(state.workflows.list_skills(ws_root.as_deref()))
}

#[tauri::command]
async fn update_skill_dirs(
    state: State<'_, AppState>,
    skill_dirs: Vec<String>,
    workspace_id: Option<String>,
) -> Result<Vec<SkillSummary>, String> {
    let cleaned: Vec<PathBuf> = skill_dirs
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    let updated_cfg = {
        let mut cfg = state.config.write().unwrap();
        cfg.skill_dirs = cleaned;
        cfg.clone()
    };
    updated_cfg
        .save(&state.config_path)
        .map_err(|e| e.to_string())?;

    let ws_root = match workspace_id {
        Some(id) => state
            .db
            .get_workspace(&id)
            .map_err(|e| e.to_string())?
            .map(|w| PathBuf::from(w.root_path)),
        None => None,
    };
    Ok(state.workflows.list_skills(ws_root.as_deref()))
}

#[tauri::command]
async fn start_workflow_run(
    state: State<'_, AppState>,
    args: StartWorkflowArgs,
) -> Result<WorkflowRunRecord, String> {
    state
        .workflows
        .start_run(StartWorkflowRequest {
            session_id: args.session_id,
            workflow_id: args.workflow_id,
            provider_id: args.provider_id,
            model_id: args.model_id,
            user_goal: args.user_goal,
            reasoning_effort: args.reasoning_effort,
            check_commands: args.check_commands,
            skip_checks: args.skip_checks,
        })
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn decide_gate(
    state: State<'_, AppState>,
    run_id: String,
    decision: GateDecision,
) -> Result<WorkflowRunRecord, String> {
    state
        .workflows
        .decide_gate(&run_id, decision)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn abort_workflow_run(
    state: State<'_, AppState>,
    run_id: String,
    note: Option<String>,
) -> Result<WorkflowRunRecord, String> {
    state
        .workflows
        .abort_run(&run_id, note.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn resume_workflow_run(
    state: State<'_, AppState>,
    run_id: String,
) -> Result<WorkflowRunRecord, String> {
    state
        .workflows
        .resume_interrupted_run(&run_id)
        .map_err(|e| e.to_string())
}

/// Phase 0 mock IPC smoke test retained for quick event-channel verification.
#[tauri::command]
async fn stream_mock_turn(window: tauri::WebviewWindow) -> Result<(), String> {
    for text in [
        "Hello",
        " from",
        " Cockpit.",
        " This",
        " text",
        " arrived",
        " over",
        " the",
        " event",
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
            let _ = db.recover_interrupted_sessions();
            let _ = db.recover_interrupted_workflow_runs();

            let home_dir = app.path().home_dir().unwrap_or_else(|_| PathBuf::from("."));
            let config_path = Config::default_path(&home_dir);
            let config = Arc::new(RwLock::new(Config::load_or_default(&config_path)));
            let registry = Arc::new(RwLock::new(BackendRegistry::from_config(
                &config.read().unwrap(),
            )));
            let turns = Arc::new(TurnExecutor::new(db.clone()));
            let workflows_dir = default_workflows_dir(&home_dir);
            let workflows = Arc::new(
                PipelineRunner::new(
                    db.clone(),
                    turns.clone(),
                    config.clone(),
                    registry.clone(),
                    home_dir,
                    Some(workflows_dir),
                )
                .with_event_sink(Arc::new(TauriWorkflowEventSink {
                    app_handle: app.handle().clone(),
                })),
            );

            app.manage(AppState {
                db,
                config_path,
                config,
                registry,
                turns,
                workflows,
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
            list_workflows,
            list_skills,
            update_skill_dirs,
            start_workflow_run,
            decide_gate,
            abort_workflow_run,
            resume_workflow_run,
            stream_mock_turn
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Cockpit desktop shell");
}
