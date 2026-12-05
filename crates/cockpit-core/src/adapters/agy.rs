#[cfg(windows)]
use crate::{adapters::MAX_WINDOWS_ARGV_PROMPT_BYTES, TurnEvent};
use crate::{
    adapters::{build_command, probe_cli_version, resolve_binary, select_cwd, spawn_streaming_cli},
    parsers::Cli,
    Backend, BackendCapabilities, BackendFuture, BackendHealth, ModelSpec, ProviderId, TurnHandle,
    TurnRequest, UsageGranularity,
};
use std::{path::PathBuf, process::Stdio, time::Duration};

pub struct AgyCliAdapter {
    provider_id: ProviderId,
    binary: PathBuf,
    default_effort: Option<String>,
}

impl AgyCliAdapter {
    pub fn new(provider_id: String, binary: PathBuf, default_effort: Option<String>) -> Self {
        Self {
            provider_id: ProviderId(provider_id),
            binary,
            default_effort,
        }
    }

    fn fallback_models(&self) -> Vec<ModelSpec> {
        vec![
            ModelSpec {
                provider_id: self.provider_id.clone(),
                model_id: "gemini-4-neon-high".into(),
                display_name: "Gemini 4 Neon".into(),
                context_window: Some(1_000_000),
                supports_reasoning: Some(true),
            },
            ModelSpec {
                provider_id: self.provider_id.clone(),
                model_id: "gemini-4-carbon-high".into(),
                display_name: "Gemini 4 Carbon".into(),
                context_window: Some(1_000_000),
                supports_reasoning: Some(true),
            },
            ModelSpec {
                provider_id: self.provider_id.clone(),
                model_id: "gemini-4-argon-high".into(),
                display_name: "Gemini 4 Argon".into(),
                context_window: Some(1_000_000),
                supports_reasoning: Some(true),
            },
            ModelSpec {
                provider_id: self.provider_id.clone(),
                model_id: "gemini-3.8-flash-high".into(),
                display_name: "Gemini 3.8 Flash".into(),
                context_window: Some(1_000_000),
                supports_reasoning: Some(true),
            },
        ]
    }
}

impl Backend for AgyCliAdapter {
    fn id(&self) -> ProviderId {
        self.provider_id.clone()
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            supports_resume: true,
            supports_streaming: true,
            supports_native_tools: true,
            supports_mcp_injection: true,
            supports_attachments: true,
            supports_tool_disable: true,
            supports_readonly_sandbox: false,
            usage_granularity: UsageGranularity::ExactTokens,
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move { Ok(probe_cli_version(&self.binary, &["--version"]).await) })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        Box::pin(async move {
            let Some(resolved) = resolve_binary(&self.binary) else {
                return Ok(self.fallback_models());
            };
            let mut cmd = build_command(&resolved, &["models".into()]);
            cmd.stdout(Stdio::piped()).stderr(Stdio::null());
            if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(8), cmd.output()).await {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let parsed: Vec<ModelSpec> = stdout
                        .lines()
                        .filter_map(|line| {
                            let line = line.trim();
                            if line.is_empty() {
                                return None;
                            }
                            let mut parts = line.splitn(2, '\t');
                            let id = parts.next()?.trim();
                            let name = parts.next().map(str::trim).unwrap_or(id);
                            Some(ModelSpec {
                                provider_id: self.provider_id.clone(),
                                model_id: id.to_string(),
                                display_name: name.to_string(),
                                context_window: Some(1_000_000),
                                supports_reasoning: Some(true),
                            })
                        })
                        .collect();
                    if !parsed.is_empty() {
                        return Ok(parsed);
                    }
                }
            }
            Ok(self.fallback_models())
        })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        Box::pin(async move {
            let resolved = resolve_binary(&self.binary).ok_or_else(|| {
                format!(
                    "agy CLI not found at '{}'. Configure the binary path in Providers or ~/.config/cockpit/config.toml.",
                    self.binary.display()
                )
            })?;

            let mut prompt = String::new();
            if let Some(seed) = &req.seed_prefix {
                prompt.push_str(seed);
                prompt.push_str("\n\n");
            }
            if let Some(delta) = &req.context_delta {
                prompt.push_str(delta);
                prompt.push_str("\n\n");
            }
            prompt.push_str(&req.user_text);

            #[cfg(windows)]
            if prompt.len() > MAX_WINDOWS_ARGV_PROMPT_BYTES {
                let (handle, tx, _cancel_rx) = TurnHandle::channel(2);
                let _ = tx
                    .send(TurnEvent::TurnError {
                        code: "prompt_too_long_for_argv".into(),
                        message: format!(
                            "Prompt ({} bytes) exceeds the safe Windows CLI argument limit ({MAX_WINDOWS_ARGV_PROMPT_BYTES} bytes) for agy_cli. Use agy_acp instead.",
                            prompt.len()
                        ),
                        retryable: false,
                    })
                    .await;
                return Ok(handle);
            }

            let mut args: Vec<String> = vec![
                "-p".into(),
                prompt,
                "--output-format".into(),
                "stream-json".into(),
                "--disable-slash-commands".into(),
            ];

            if !req.model_id.is_empty() {
                args.push("--model".into());
                args.push(req.model_id);
            }

            if let Some(effort) = req.reasoning_effort.or_else(|| self.default_effort.clone()) {
                args.push("--effort".into());
                args.push(effort);
            }

            if let Some(conv_id) = req.provider_session_id {
                args.push("--conversation".into());
                args.push(conv_id);
            }

            let cwd = select_cwd(req.mode, req.workspace_root.as_ref());
            Ok(spawn_streaming_cli(
                Cli::Agy,
                resolved,
                args,
                cwd,
                None,
                req.env,
            ))
        })
    }

    fn close_session<'a>(&'a self, _provider_session_id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move { Ok(()) })
    }
}
