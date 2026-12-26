use crate::{
    adapters::{
        check_profile_enforcement, effective_permission_profile, probe_cli_version, resolve_binary,
        select_cwd, spawn_streaming_cli_with_timeout,
    },
    parsers::Cli,
    permissions::{PolicyAction, SandboxCapabilities},
    Backend, BackendCapabilities, BackendFuture, BackendHealth, Mode, ModelSpec, ProviderId,
    SandboxPolicy, TurnEvent, TurnHandle, TurnRequest, UsageGranularity,
};
use std::path::PathBuf;

const DEFAULT_WORK_TOOLS: &[&str] = &["Read", "Edit", "Write", "Glob", "Grep"];
const READONLY_TOOLS: &str = "Read,Glob,Grep";
const READONLY_DISALLOWED_TOOLS: &str = "Edit,Write,NotebookEdit,Bash";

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
        if resolve_binary(&self.binary).is_none() {
            return Vec::new();
        }
        vec![ModelSpec {
            provider_id: self.provider_id.clone(),
            model_id: "default".into(),
            display_name: "CLI default".into(),
            context_window: None,
            supports_reasoning: Some(true),
        }]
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
            let effective_profile = effective_permission_profile(
                req.permission_profile.as_ref(),
                req.permission_overrides.as_ref(),
            );
            let readonly = req.sandbox_policy == Some(SandboxPolicy::ReadOnly)
                || effective_profile
                    .as_ref()
                    .is_some_and(|p| p.workspace_write == PolicyAction::Deny);

            if readonly {
                args.push("--permission-mode".into());
                args.push("dontAsk".into());
                args.push("--tools".into());
                args.push(READONLY_TOOLS.into());
                args.push("--allowedTools".into());
                args.push(READONLY_TOOLS.into());
                args.push("--disallowedTools".into());
                args.push(READONLY_DISALLOWED_TOOLS.into());
                args.push("--strict-mcp-config".into());
            } else {
                let perm = configured_permission_mode
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("acceptEdits");
                args.push("--permission-mode".into());
                args.push(perm.into());

                if perm != "bypassPermissions" {
                    let mut tools_list: Vec<String> = if configured_allowed_tools.is_empty() {
                        DEFAULT_WORK_TOOLS.iter().map(|s| (*s).to_string()).collect()
                    } else {
                        configured_allowed_tools.to_vec()
                    };
                    let mut disallowed: Vec<&str> = Vec::new();
                    let net_allowed = if let Some(ref prof) = effective_profile {
                        match prof.network {
                            PolicyAction::Deny => false,
                            PolicyAction::Allow => true,
                            PolicyAction::Ask => req.network_access,
                        }
                    } else {
                        req.network_access
                    };
                    if !net_allowed {
                        disallowed.extend(["WebFetch", "WebSearch"]);
                    }
                    if let Some(ref prof) = effective_profile {
                        if prof.shell == PolicyAction::Allow
                            && prof.git_write == PolicyAction::Allow
                            && configured_allowed_tools.is_empty()
                            && !tools_list.iter().any(|t| t == "Bash")
                        {
                            tools_list.push("Bash".into());
                        } else if prof.shell == PolicyAction::Deny
                            || prof.git_write == PolicyAction::Deny
                        {
                            tools_list.retain(|t| t != "Bash" && !t.starts_with("Bash("));
                            disallowed.push("Bash");
                        }
                        if prof.external_mcp == PolicyAction::Deny {
                            args.push("--strict-mcp-config".into());
                        }
                    }
                    args.push("--allowedTools".into());
                    args.push(tools_list.join(","));
                    if !disallowed.is_empty() {
                        args.push("--disallowedTools".into());
                        args.push(disallowed.join(","));
                    }
                }
            }
        }
    }

    args
}

impl Backend for ClaudeCliAdapter {
    fn supports_native_workflow(&self) -> bool {
        self.permission_mode.as_deref().map(str::trim) != Some("bypassPermissions")
    }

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
            sandbox: SandboxCapabilities {
                enforces_filesystem_boundary: false,
                enforces_network_isolation: false,
                enforces_git_restrictions: false,
                enforces_shell_allowlist: false,
                enforces_protected_paths: false,
                limitations: vec![
                    "Claude CLI restricts tool categories via --allowedTools/--disallowedTools, but does not enforce OS filesystem boundaries, protected_paths globs, git read-vs-write rules, or metacharacter-safe shell allowlists.".into(),
                ],
            },
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move {
            let mut health = probe_cli_version(&self.binary, &["--version"]).await;
            if health.reachable {
                health.authenticated = super::login_status(&self.binary, &["auth", "status"]).await;
            }
            Ok(health)
        })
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
            let caps = self.capabilities().sandbox;
            check_profile_enforcement(
                req.permission_profile.as_ref(),
                req.permission_overrides.as_ref(),
                &caps,
            )
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;

            let resolved = resolve_binary(&self.binary).ok_or_else(|| {
                format!(
                    "Claude CLI not found at '{}'. Install Claude Code or configure binary path in ~/.config/cockpit/config.toml.",
                    self.binary.display()
                )
            })?;

            let prompt = req.cli_prompt();

            let args = build_claude_args(
                &req,
                self.default_effort.as_deref(),
                self.permission_mode.as_deref(),
                &self.allowed_tools,
            );
            let cwd = select_cwd(req.mode, req.workspace_root.as_ref());
            let skipped_attachments = !req.attachments.is_empty();

            let mut inner = spawn_streaming_cli_with_timeout(
                Cli::Claude,
                resolved,
                args,
                cwd,
                Some(prompt),
                req.env,
                req.timeouts,
                self.provider_id.0.clone(),
            );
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
            structured_output: false,
            workspace_root: Some(PathBuf::from("/tmp/repo")),
            seed_prefix: None,
            context_delta: None,
            history: Vec::new(),
            user_text: "hello".into(),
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

    #[tokio::test]
    async fn strict_profile_fails_closed_and_git_deny_disallows_bash() {
        let adapter = ClaudeCliAdapter::new(
            "claude".into(),
            PathBuf::from("nonexistent-claude"),
            None,
            None,
            vec![],
            vec![],
        );
        let mut req = sample_req(Mode::Work, None);
        req.permission_profile = Some(crate::permissions::PermissionProfile::read_only());
        let err = adapter.send_turn(req).await.err().expect("strict profile must fail closed");
        assert!(err.to_string().contains("Strict permission enforcement failed"));

        let mut no_git_write = crate::permissions::PermissionProfile::workspace_full();
        no_git_write.git_write = PolicyAction::Deny;
        no_git_write.strict_enforcement = false;
        let mut req2 = sample_req(Mode::Work, None);
        req2.permission_profile = Some(no_git_write);
        let args = build_claude_args(&req2, None, None, &[]);
        assert!(args
            .windows(2)
            .any(|w| w == ["--disallowedTools", "WebFetch,WebSearch,Bash"]));
    }
}
