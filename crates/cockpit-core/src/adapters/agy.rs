use super::antigravity;
use crate::{
    adapters::{
        build_command, check_profile_enforcement, probe_cli_version, resolve_binary, select_cwd,
        spawn_streaming_cli_with_timeout,
    },
    parsers::Cli,
    permissions::SandboxCapabilities,
    Backend, BackendCapabilities, BackendFuture, BackendHealth, ModelSpec, ProviderId, TurnHandle,
    TurnRequest, UsageGranularity,
};
use std::{path::PathBuf, process::Stdio, time::Duration};

pub struct AgyCliAdapter {
    pub(super) aliases: crate::model_policy::RetiredAliases,
    provider_id: ProviderId,
    binary: PathBuf,
    default_effort: Option<String>,
}

impl AgyCliAdapter {
    pub fn new(provider_id: String, binary: PathBuf, default_effort: Option<String>) -> Self {
        Self {
            aliases: Default::default(),
            provider_id: ProviderId(provider_id),
            binary,
            default_effort,
        }
    }
}

impl Backend for AgyCliAdapter {
    fn id(&self) -> ProviderId {
        self.provider_id.clone()
    }

    fn validate_model(&self, id: &str) -> Result<(), String> {
        self.aliases.validate(&self.provider_id.0, id)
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
            sandbox: SandboxCapabilities::none(vec![
                "agy_cli (-p) runs non-interactively without ACP permission callbacks or OS sandbox isolation; use agy_acp for strict sandbox enforcement.".into(),
            ]),
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move {
            if antigravity::LIMIT.check().is_err() {
                return Ok(antigravity::paused_health());
            }
            let mut health = probe_cli_version(&self.binary, &["--version"]).await;
            if health.reachable {
                health.authenticated =
                    super::login_status(&self.binary, &["login", "--status"]).await;
            }
            Ok(health)
        })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        Box::pin(async move {
            antigravity::LIMIT.check()?;
            let Some(resolved) = resolve_binary(&self.binary) else {
                return Ok(Vec::new());
            };
            let mut cmd = build_command(&resolved, &["models".into()]);
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(8), cmd.output()).await {
                if !out.status.success()
                    && antigravity::diagnostic(&String::from_utf8_lossy(&out.stderr))
                {
                    return Err(antigravity::LIMIT.hit().into());
                }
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
                        return Ok(self.aliases.filter(parsed));
                    }
                }
            }
            Ok(Vec::new())
        })
    }

    fn send_turn(&self, req: TurnRequest) -> BackendFuture<'_, TurnHandle> {
        Box::pin(async move {
            self.validate_model(&req.model_id)?;
            let caps = self.capabilities().sandbox;
            check_profile_enforcement(
                req.permission_profile.as_ref(),
                req.permission_overrides.as_ref(),
                &caps,
            )
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;

            antigravity::LIMIT.check()?;
            let resolved = resolve_binary(&self.binary).ok_or_else(|| {
                format!(
                    "agy CLI not found at '{}'. Configure the binary path in Providers or ~/.config/cockpit/config.toml.",
                    self.binary.display()
                )
            })?;

            let prompt = antigravity::prompt(req.cli_prompt(), req.provider_session_id.is_none());

            #[cfg(windows)]
            if let Some(handle) = super::argv_limit_error(&prompt, "agy_cli. Use agy_acp instead.").await {
                return Ok(handle);
            }

            let mut args: Vec<String> = vec![
                "-p".into(),
                prompt,
                "--output-format".into(),
                "stream-json".into(),
                "--disable-slash-commands".into(),
            ];

            args.push("--model".into());
            args.push(req.model_id);

            if let Some(effort) = req.reasoning_effort.or_else(|| self.default_effort.clone()) {
                args.push("--effort".into());
                args.push(effort);
            }

            if let Some(conv_id) = req.provider_session_id {
                args.push("--conversation".into());
                args.push(conv_id);
            }

            let cwd = select_cwd(req.mode, req.workspace_root.as_ref());
            Ok(spawn_streaming_cli_with_timeout(
                Cli::Agy,
                resolved,
                args,
                cwd,
                None,
                req.env,
                req.timeouts,
                self.provider_id.0.clone(),
            ))
        })
    }

    fn close_session<'a>(&'a self, _provider_session_id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{permissions::PermissionProfile, ApprovalPolicy, Mode, SessionId};

    #[tokio::test]
    async fn strict_permission_profile_fails_closed_before_spawning() {
        let adapter = AgyCliAdapter::new("agy".into(), PathBuf::from("nonexistent-agy"), None);
        let req = TurnRequest {
            session_id: SessionId("s1".into()),
            provider_session_id: None,
            model_id: "test-model".into(),
            mode: Mode::Work,
            approval_policy: ApprovalPolicy::Manual,
            sandbox_policy: None,
            network_access: false,
            structured_output: false,
            workspace_root: Some(PathBuf::from("/repo")),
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
            env: Default::default(),
            timeouts: None,
            review_checks: Default::default(),
            tool_limits: None,
            permission_profile: Some(PermissionProfile::read_only()),
            permission_overrides: None,
            milestone_id: None,
            delegation_id: None,
            delegation_depth: 0,
        };
        let err = adapter
            .send_turn(req)
            .await
            .err()
            .expect("strict profile must fail closed");
        assert!(err
            .to_string()
            .contains("Strict permission enforcement failed"));
    }
}
