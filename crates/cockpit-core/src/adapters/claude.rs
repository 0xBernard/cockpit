use crate::{
    adapters::{probe_cli_version, resolve_binary, select_cwd, spawn_streaming_cli},
    parsers::Cli,
    Backend, BackendCapabilities, BackendFuture, BackendHealth, Mode, ModelSpec, ProviderId,
    SandboxPolicy, TurnEvent, TurnHandle, TurnRequest, UsageGranularity,
};
use std::path::PathBuf;

const DEFAULT_WORK_TOOLS: &[&str] = &["Read", "Edit", "Write", "Glob", "Grep"];
const READONLY_TOOLS: &str = "Read,Glob,Grep";
const READONLY_DISALLOWED_TOOLS: &str = "Edit,Write,NotebookEdit,Bash";
const NETWORK_DISALLOWED_TOOLS: &str = "WebFetch,WebSearch";

pub struct ClaudeCliAdapter {
    provider_id: ProviderId,
    binary: PathBuf,
    default_effort: Option<String>,
    permission_mode: Option<String>,
    allowed_tools: Vec<String>,
    model_catalog: Vec<String>,
}

impl ClaudeCliAdapter {
    pub fn new(
        provider_id: String,
        binary: PathBuf,
        default_effort: Option<String>,
        permission_mode: Option<String>,
        allowed_tools: Vec<String>,
        model_catalog: Vec<String>,
    ) -> Self {
        Self {
            provider_id: ProviderId(provider_id),
            binary,
            default_effort,
            permission_mode,
            allowed_tools,
            model_catalog,
        }
    }

    fn default_models(&self) -> Vec<ModelSpec> {
        vec![
            ModelSpec {
                provider_id: self.provider_id.clone(),
                model_id: "claude-opus-5-5".into(),
                display_name: "Claude Opus 5.5".into(),
                context_window: Some(1_000_000),
                supports_reasoning: Some(true),
            },
            ModelSpec {
                provider_id: self.provider_id.clone(),
                model_id: "claude-fable-5-2".into(),
                display_name: "Claude Fable 5.2".into(),
                context_window: Some(1_000_000),
                supports_reasoning: Some(true),
            },
            ModelSpec {
                provider_id: self.provider_id.clone(),
                model_id: "claude-sonnet-5-5".into(),
                display_name: "Claude Sonnet 5.5".into(),
                context_window: Some(1_000_000),
                supports_reasoning: Some(true),
            },
            ModelSpec {
                provider_id: self.provider_id.clone(),
                model_id: "claude-haiku-5-5".into(),
                display_name: "Claude Haiku 5.5".into(),
                context_window: Some(1_000_000),
                supports_reasoning: Some(true),
            },
            ModelSpec {
                provider_id: self.provider_id.clone(),
                model_id: "default".into(),
                display_name: "Claude Default".into(),
                context_window: Some(1_000_000),
                supports_reasoning: Some(true),
            },
        ]
    }
}

/// Pure argument builder for `claude -p --output-format stream-json`, verified against
/// `docs/research/slice1-claude-cli-probe.md`.
pub fn build_claude_args(
    req: &TurnRequest,
    default_effort: Option<&str>,
    configured_permission_mode: Option<&str>,
    configured_allowed_tools: &[String],
) -> Vec<String> {
    let mut args = vec![
        "-p".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--include-partial-messages".into(),
        "--permission-prompts".into(),
        "none".into(),
        "--disable-slash-commands".into(),
    ];

    if let Some(sid) = req
        .provider_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--resume".into());
        args.push(sid.into());
    }

    let model = req.model_id.trim();
    if !model.is_empty() && model != "default" {
        args.push("--model".into());
        args.push(model.into());
    }

    if let Some(effort) = req
        .reasoning_effort
        .as_deref()
        .or(default_effort)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--effort".into());
        args.push(effort.into());
    }

    match req.mode {
        Mode::Chat => {
            args.push("--permission-mode".into());
            args.push("dontAsk".into());
            args.push("--tools".into());
            args.push(String::new());
            args.push("--strict-mcp-config".into());
        }
        Mode::Work => {
            let sandbox = req.sandbox_policy.unwrap_or(SandboxPolicy::WorkspaceWrite);
            match sandbox {
                SandboxPolicy::ReadOnly => {
                    args.push("--permission-mode".into());
                    args.push("dontAsk".into());
                    args.push("--tools".into());
                    args.push(READONLY_TOOLS.into());
                    args.push("--allowedTools".into());
                    args.push(READONLY_TOOLS.into());
                    args.push("--disallowedTools".into());
                    args.push(READONLY_DISALLOWED_TOOLS.into());
                    args.push("--strict-mcp-config".into());
                }
                SandboxPolicy::WorkspaceWrite => {
                    let perm = configured_permission_mode
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("acceptEdits");
                    args.push("--permission-mode".into());
                    args.push(perm.into());

                    if perm != "bypassPermissions" {
                        let tools_csv = if configured_allowed_tools.is_empty() {
                            DEFAULT_WORK_TOOLS.join(",")
                        } else {
                            configured_allowed_tools.join(",")
                        };
                        args.push("--allowedTools".into());
                        args.push(tools_csv);

                        if !req.network_access {
                            args.push("--disallowedTools".into());
                            args.push(NETWORK_DISALLOWED_TOOLS.into());
                        }
                    }
                }
            }
        }
    }

    args
}

impl Backend for ClaudeCliAdapter {
    fn id(&self) -> ProviderId {
        self.provider_id.clone()
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            supports_resume: true,
            supports_streaming: true,
            supports_native_tools: true,
            supports_mcp_injection: false,
            supports_attachments: false,
            supports_tool_disable: true,
            supports_readonly_sandbox: true,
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
                        context_window: Some(200_000),
                        supports_reasoning: Some(true),
                    })
                    .collect());
            }
            Ok(self.default_models())
        })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        Box::pin(async move {
            let resolved = resolve_binary(&self.binary).ok_or_else(|| {
                format!(
                    "Claude CLI not found at '{}'. Install Claude Code or configure binary path in ~/.config/cockpit/config.toml.",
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

            let args = build_claude_args(
                &req,
                self.default_effort.as_deref(),
                self.permission_mode.as_deref(),
                &self.allowed_tools,
            );
            let cwd = select_cwd(req.mode, req.workspace_root.as_ref());
            let skipped_attachments = !req.attachments.is_empty();

            let mut inner =
                spawn_streaming_cli(Cli::Claude, resolved, args, cwd, Some(prompt), req.env);
            if !skipped_attachments {
                return Ok(inner);
            }

            let (handle, tx, mut cancel_rx) = TurnHandle::channel(128);
            let inner_cancel = inner.cancel_token();
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::Warning {
                        code: "attachment_skipped".into(),
                        message: "claude_cli does not forward file attachments yet; attachments were skipped.".into(),
                    })
                    .await;
                loop {
                    tokio::select! {
                        changed = cancel_rx.changed() => {
                            if changed.is_ok() && *cancel_rx.borrow() {
                                inner_cancel.cancel();
                            }
                        }
                        ev = inner.events.recv() => {
                            match ev {
                                Some(event) => {
                                    if tx.send(event).await.is_err() {
                                        inner_cancel.cancel();
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                    }
                }
            });
            Ok(handle)
        })
    }

    fn close_session<'a>(&'a self, _provider_session_id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SessionId;

    fn sample_req(mode: Mode, sandbox_policy: Option<SandboxPolicy>) -> TurnRequest {
        TurnRequest {
            session_id: SessionId("sess-1".into()),
            provider_session_id: None,
            model_id: "sonnet".into(),
            mode,
            approval_policy: crate::ApprovalPolicy::Yolo,
            sandbox_policy,
            network_access: false,
            workspace_root: Some(PathBuf::from("/tmp/repo")),
            seed_prefix: None,
            context_delta: None,
            history: Vec::new(),
            user_text: "hello".into(),
            attachments: Vec::new(),
            mcp_binding: None,
            team: None,
            tools: Vec::new(),
            reasoning_effort: None,
            env: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn chat_mode_disables_tools_and_external_mcp() {
        let req = sample_req(Mode::Chat, None);
        let args = build_claude_args(&req, Some("high"), None, &[]);
        assert!(args.contains(&"--tools".into()));
        let tools_pos = args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(args[tools_pos + 1], "");
        assert!(args.contains(&"--strict-mcp-config".into()));
        assert!(args.contains(&"dontAsk".into()));
        assert!(args.contains(&"--permission-prompts".into()));
        assert!(args.contains(&"--effort".into()));
        assert!(args.contains(&"high".into()));
    }

    #[test]
    fn work_readonly_restricts_to_read_tools_and_preserves_flags_on_resume() {
        let mut req = sample_req(Mode::Work, Some(SandboxPolicy::ReadOnly));
        req.provider_session_id = Some("sid-123".into());
        let args = build_claude_args(&req, None, None, &[]);
        assert!(args.windows(2).any(|w| w == ["--resume", "sid-123"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--permission-mode", "dontAsk"]));
        assert!(args.windows(2).any(|w| w == ["--tools", "Read,Glob,Grep"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--disallowedTools", "Edit,Write,NotebookEdit,Bash"]));
        assert!(args.contains(&"--strict-mcp-config".into()));
    }

    #[test]
    fn work_write_defaults_to_accept_edits_and_honors_custom_overrides() {
        let mut req = sample_req(Mode::Work, Some(SandboxPolicy::WorkspaceWrite));
        req.model_id = "default".into();
        let default_args = build_claude_args(&req, None, None, &[]);
        assert!(!default_args.contains(&"--model".into()));
        assert!(default_args
            .windows(2)
            .any(|w| w == ["--permission-mode", "acceptEdits"]));
        assert!(default_args
            .windows(2)
            .any(|w| w == ["--allowedTools", "Read,Edit,Write,Glob,Grep"]));
        assert!(default_args
            .windows(2)
            .any(|w| w == ["--disallowedTools", "WebFetch,WebSearch"]));

        req.network_access = true;
        let custom_tools = vec!["Read".into(), "Edit".into(), "Bash(git *)".into()];
        let custom_args = build_claude_args(&req, None, Some("acceptEdits"), &custom_tools);
        assert!(custom_args
            .windows(2)
            .any(|w| w == ["--allowedTools", "Read,Edit,Bash(git *)"]));
        assert!(!custom_args.contains(&"--disallowedTools".into()));

        let bypass_args = build_claude_args(&req, None, Some("bypassPermissions"), &custom_tools);
        assert!(bypass_args
            .windows(2)
            .any(|w| w == ["--permission-mode", "bypassPermissions"]));
        assert!(!bypass_args.contains(&"--allowedTools".into()));
    }
}
