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

pub struct OpenCodeCliAdapter {
    pub(super) aliases: crate::model_policy::RetiredAliases,
    provider_id: ProviderId,
    binary: PathBuf,
}

impl OpenCodeCliAdapter {
    pub fn new(provider_id: String, binary: PathBuf) -> Self {
        Self {
            aliases: Default::default(),
            provider_id: ProviderId(provider_id),
            binary,
        }
    }
}

impl Backend for OpenCodeCliAdapter {
    fn validate_model(&self, id: &str) -> Result<(), String> {
        self.aliases.validate(&self.provider_id.0, id)
    }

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
            sandbox: SandboxCapabilities::none(vec![
                "OpenCode CLI (`opencode run`) does not enforce OS filesystem boundaries, network isolation, git restrictions, shell allowlists, or protected paths.".into(),
            ]),
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move { Ok(probe_cli_version(&self.binary, &["--version"]).await) })
    }

    fn list_models(&self) -> BackendFuture<'_, Vec<ModelSpec>> {
        Box::pin(async move {
            let Some(resolved) = resolve_binary(&self.binary) else {
                return Ok(Vec::new());
            };
            let mut cmd = build_command(&resolved, &["models".into()]);
            cmd.stdout(Stdio::piped()).stderr(Stdio::null());
            if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(10), cmd.output()).await {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let parsed: Vec<ModelSpec> = stdout
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty() && l.contains('/'))
                        .map(|id| {
                            let short = id.rsplit('/').next().unwrap_or(id);
                            ModelSpec {
                                provider_id: self.provider_id.clone(),
                                model_id: id.to_string(),
                                display_name: short.to_string(),
                                context_window: None,
                                supports_reasoning: Some(true),
                            }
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

            let resolved = resolve_binary(&self.binary).ok_or_else(|| {
                format!(
                    "opencode CLI not found at '{}'. Configure the binary path in Providers or ~/.config/cockpit/config.toml.",
                    self.binary.display()
                )
            })?;

            let prompt = req.cli_prompt();

            #[cfg(windows)]
            if let Some(handle) = super::argv_limit_error(&prompt, "opencode_cli.").await {
                return Ok(handle);
            }

            let mut args: Vec<String> = vec!["run".into(), "--format".into(), "json".into()];
            args.push("-m".into());
            args.push(req.model_id);
            if let Some(sess_id) = req.provider_session_id {
                args.push("-s".into());
                args.push(sess_id);
            }
            args.push(prompt);

            let cwd = select_cwd(req.mode, req.workspace_root.as_ref());
            Ok(spawn_streaming_cli_with_timeout(
                Cli::OpenCode,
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

    #[cfg(unix)]
    #[tokio::test]
    async fn mixed_catalog_keeps_permitted_model_and_launches_it_explicitly() {
        use crate::TurnEvent;
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = std::env::temp_dir().join(format!("opencode-{}", uuid::Uuid::now_v7()));
        fs::create_dir(&dir).unwrap();
        let binary = dir.join("model");
        fs::write(
            &binary,
            r#"#!/bin/sh
if [ "$1" = models ]; then
    echo opencode-go/claude-haiku-5-5
    echo opencode-go/qwen
    exit 0
fi
[ "$4" = "-m" ] && [ "$5" = "opencode-go/qwen" ] || exit 1
echo '{"type":"text","part":{"text":"OK"}}'
echo '{"type":"step_finish","part":{"reason":"stop"}}'
"#,
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let adapter = OpenCodeCliAdapter::new("opencode".into(), binary);
        let models = adapter.list_models().await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].model_id, "opencode-go/qwen");
        let mut req = crate::adapters::codex::tests::sample_request(Mode::Chat, None, None);
        req.model_id = models[0].model_id.clone();
        let mut handle = adapter.send_turn(req).await.unwrap();
        assert!(
            matches!(handle.events.recv().await, Some(TurnEvent::TextDelta { text }) if text == "OK")
        );
        assert!(matches!(
            handle.events.recv().await,
            Some(TurnEvent::TurnComplete { .. })
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn strict_permission_profile_fails_closed_before_spawning() {
        let adapter =
            OpenCodeCliAdapter::new("opencode".into(), PathBuf::from("nonexistent-opencode"));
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
            permission_profile: Some(PermissionProfile::workspace_edit_supervised()),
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
