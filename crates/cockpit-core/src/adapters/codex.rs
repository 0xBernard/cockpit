use crate::{
    adapters::{probe_cli_version, resolve_binary, select_cwd, spawn_streaming_cli},
    parsers::Cli,
    Backend, BackendCapabilities, BackendFuture, BackendHealth, Mode, ModelSpec, ProviderId,
    TurnHandle, TurnRequest, UsageGranularity,
};
use std::path::PathBuf;

pub struct CodexCliAdapter {
    provider_id: ProviderId,
    binary: PathBuf,
    model_catalog: Vec<String>,
}

impl CodexCliAdapter {
    pub fn new(provider_id: String, binary: PathBuf, model_catalog: Vec<String>) -> Self {
        Self {
            provider_id: ProviderId(provider_id),
            binary,
            model_catalog,
        }
    }
}

impl Backend for CodexCliAdapter {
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
            supports_tool_disable: false,
            usage_granularity: UsageGranularity::ExactTokens,
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move { Ok(probe_cli_version(&self.binary, &["--version"]).await) })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        Box::pin(async move {
            if !self.model_catalog.is_empty() {
                return Ok(self
                    .model_catalog
                    .iter()
                    .map(|m| ModelSpec {
                        provider_id: self.provider_id.clone(),
                        model_id: m.clone(),
                        display_name: m.clone(),
                        context_window: Some(400_000),
                        supports_reasoning: Some(true),
                    })
                    .collect());
            }
            Ok(vec![
                ModelSpec {
                    provider_id: self.provider_id.clone(),
                    model_id: "gpt-5.3-codex".into(),
                    display_name: "GPT-5.3 Codex".into(),
                    context_window: Some(400_000),
                    supports_reasoning: Some(true),
                },
                ModelSpec {
                    provider_id: self.provider_id.clone(),
                    model_id: "gpt-5.3-codex-spark".into(),
                    display_name: "GPT-5.3 Codex Spark".into(),
                    context_window: Some(256_000),
                    supports_reasoning: Some(true),
                },
                ModelSpec {
                    provider_id: self.provider_id.clone(),
                    model_id: "gpt-6.1-sol".into(),
                    display_name: "GPT-6.1 Sol".into(),
                    context_window: Some(400_000),
                    supports_reasoning: Some(true),
                },
            ])
        })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        Box::pin(async move {
            let resolved = resolve_binary(&self.binary).ok_or_else(|| {
                format!(
                    "codex CLI not found at '{}'. Configure the binary path in Providers or ~/.config/cockpit/config.toml.",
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

            let cwd = select_cwd(req.mode, req.workspace_root.as_ref());
            let mut args: Vec<String> = vec!["exec".into()];

            if let Some(thread_id) = req.provider_session_id {
                args.push("resume".into());
                args.push(thread_id);
                args.push("-".into());
                args.push("--json".into());
                if !req.model_id.is_empty() {
                    args.push("-m".into());
                    args.push(req.model_id);
                }
            } else {
                args.push("--json".into());
                if !req.model_id.is_empty() {
                    args.push("-m".into());
                    args.push(req.model_id);
                }
                args.push("-C".into());
                args.push(cwd.display().to_string());
                match req.mode {
                    Mode::Chat => {
                        args.push("--skip-git-repo-check".into());
                        args.push("-s".into());
                        args.push("read-only".into());
                    }
                    Mode::Work => {
                        args.push("--skip-git-repo-check".into());
                        args.push("-s".into());
                        args.push("workspace-write".into());
                    }
                }
                args.push("-".into());
            }

            Ok(spawn_streaming_cli(
                Cli::Codex,
                resolved,
                args,
                cwd,
                Some(prompt),
            ))
        })
    }

    fn close_session<'a>(&'a self, _provider_session_id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move { Ok(()) })
    }
}
