use crate::{
    adapters::{probe_cli_version, resolve_binary, select_cwd, spawn_streaming_cli},
    parsers::Cli,
    ApprovalPolicy, Backend, BackendCapabilities, BackendFuture, BackendHealth, Mode, ModelSpec,
    ProviderId, SandboxPolicy, TurnHandle, TurnRequest, UsageGranularity,
};
use std::path::{Path, PathBuf};

pub fn build_codex_args(req: &TurnRequest, cwd: &Path) -> Vec<String> {
    build_codex_args_with_effort(req, cwd, None)
}

pub fn build_codex_args_with_effort(
    req: &TurnRequest,
    cwd: &Path,
    default_effort: Option<&str>,
) -> Vec<String> {
    let effective_sandbox = match req.mode {
        Mode::Chat => SandboxPolicy::ReadOnly,
        Mode::Work => req.sandbox_policy.unwrap_or(match req.approval_policy {
            ApprovalPolicy::Yolo => SandboxPolicy::WorkspaceWrite,
            ApprovalPolicy::Manual => SandboxPolicy::ReadOnly,
        }),
    };
    let sandbox_str = match effective_sandbox {
        SandboxPolicy::ReadOnly => "read-only",
        SandboxPolicy::WorkspaceWrite => "workspace-write",
    };

    let mut args: Vec<String> = vec!["exec".into()];

    let explicit_model =
        (!req.model_id.is_empty() && req.model_id != "default").then_some(req.model_id.as_str());
    let explicit_effort = req
        .reasoning_effort
        .as_deref()
        .or(default_effort)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(thread_id) = &req.provider_session_id {
        args.push("resume".into());
        args.push(thread_id.clone());
        args.push("-".into());
        args.push("--json".into());
        args.push("--skip-git-repo-check".into());
        args.push("-c".into());
        args.push(format!("sandbox_mode=\"{sandbox_str}\""));
        args.push("-c".into());
        args.push("approval_policy=\"never\"".into());
        if let Some(effort) = explicit_effort {
            args.push("-c".into());
            args.push(format!("model_reasoning_effort=\"{effort}\""));
        }
        if effective_sandbox == SandboxPolicy::WorkspaceWrite && req.network_access {
            args.push("-c".into());
            args.push("sandbox_workspace_write.network_access=true".into());
        }
        if let Some(m) = explicit_model {
            args.push("-m".into());
            args.push(m.to_string());
        }
    } else {
        args.push("--json".into());
        if let Some(m) = explicit_model {
            args.push("-m".into());
            args.push(m.to_string());
        }
        args.push("-C".into());
        args.push(cwd.display().to_string());
        args.push("--skip-git-repo-check".into());
        args.push("-s".into());
        args.push(sandbox_str.into());
        args.push("-c".into());
        args.push("approval_policy=\"never\"".into());
        if let Some(effort) = explicit_effort {
            args.push("-c".into());
            args.push(format!("model_reasoning_effort=\"{effort}\""));
        }
        if effective_sandbox == SandboxPolicy::WorkspaceWrite && req.network_access {
            args.push("-c".into());
            args.push("sandbox_workspace_write.network_access=true".into());
        }
        args.push("-".into());
    }

    args
}

/// Reads the non-secret top-level `model = "..."` preference from `$CODEX_HOME/config.toml`
/// or `~/.codex/config.toml` so ChatGPT-account Codex setups surface their active model first.
fn read_codex_configured_model() -> Option<String> {
    let codex_home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".codex"))
        })?;
    let raw = std::fs::read_to_string(codex_home.join("config.toml")).ok()?;
    let parsed: toml::Value = toml::from_str(&raw).ok()?;
    parsed
        .get("model")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

pub struct CodexCliAdapter {
    provider_id: ProviderId,
    binary: PathBuf,
    default_effort: Option<String>,
    model_catalog: Vec<String>,
}

impl CodexCliAdapter {
    pub fn new(
        provider_id: String,
        binary: PathBuf,
        default_effort: Option<String>,
        model_catalog: Vec<String>,
    ) -> Self {
        Self {
            provider_id: ProviderId(provider_id),
            binary,
            default_effort,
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
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move {
            let mut health = probe_cli_version(&self.binary, &["--version"]).await;
            if health.reachable {
                if let Some(binary) = resolve_binary(&self.binary) {
                    // Never capture the account name, key fragment or CLI diagnostics.
                    use std::process::Stdio;
                    let mut cmd = super::build_command(&binary, &["login".into(), "status".into()]);
                    cmd.stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    if let Ok(Ok(status)) =
                        tokio::time::timeout(std::time::Duration::from_secs(4), cmd.status()).await
                    {
                        health.authenticated = match status.code() {
                            Some(0) => Some(true),
                            Some(1) => Some(false),
                            _ => None,
                        };
                    }
                }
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
                        context_window: Some(400_000),
                        supports_reasoning: Some(true),
                    })
                    .collect());
            }
            let mut specs: Vec<ModelSpec> = Vec::new();
            if let Some(configured) = read_codex_configured_model() {
                specs.push(ModelSpec {
                    provider_id: self.provider_id.clone(),
                    model_id: configured.clone(),
                    display_name: format!("{configured} (CLI default)"),
                    context_window: Some(400_000),
                    supports_reasoning: Some(true),
                });
            }
            for (id, name, ctx) in [
                ("gpt-6.3-astra", "GPT-6.3 Astra", 1_000_000),
                ("gpt-6.2-astra", "GPT-6.2 Astra", 1_000_000),
                ("gpt-6.2-sol", "GPT-6.2 Sol", 400_000),
                ("gpt-6.1-sol", "GPT-6.1 Sol", 400_000),
                ("gpt-6-luna", "GPT-6 Luna", 256_000),
            ] {
                if !specs.iter().any(|m| m.model_id == id) {
                    specs.push(ModelSpec {
                        provider_id: self.provider_id.clone(),
                        model_id: id.into(),
                        display_name: name.into(),
                        context_window: Some(ctx),
                        supports_reasoning: Some(true),
                    });
                }
            }
            Ok(specs)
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
            let args = build_codex_args_with_effort(&req, &cwd, self.default_effort.as_deref());

            Ok(spawn_streaming_cli(
                Cli::Codex,
                resolved,
                args,
                cwd,
                Some(prompt),
                req.env,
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
    use crate::SessionId;

    fn sample_request(
        mode: Mode,
        sandbox_policy: Option<SandboxPolicy>,
        remote: Option<&str>,
    ) -> TurnRequest {
        TurnRequest {
            session_id: SessionId("s1".into()),
            provider_session_id: remote.map(String::from),
            model_id: "gpt-5.3-codex".into(),
            mode,
            approval_policy: ApprovalPolicy::Yolo,
            sandbox_policy,
            network_access: false,
            workspace_root: Some(PathBuf::from("/repo")),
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
    fn work_readonly_new_turn_keeps_workspace_cwd_and_enforces_read_only_sandbox() {
        let req = sample_request(Mode::Work, Some(SandboxPolicy::ReadOnly), None);
        let args = build_codex_args(&req, Path::new("/repo"));
        assert_eq!(
            args,
            vec![
                "exec",
                "--json",
                "-m",
                "gpt-5.3-codex",
                "-C",
                "/repo",
                "--skip-git-repo-check",
                "-s",
                "read-only",
                "-c",
                "approval_policy=\"never\"",
                "-",
            ]
        );
    }

    #[test]
    fn resume_turn_passes_explicit_sandbox_and_approval_config_overrides() {
        let rw_req = sample_request(
            Mode::Work,
            Some(SandboxPolicy::WorkspaceWrite),
            Some("thr_123"),
        );
        let rw_args = build_codex_args(&rw_req, Path::new("/repo"));
        assert!(rw_args.starts_with(&[
            "exec".to_string(),
            "resume".into(),
            "thr_123".into(),
            "-".into()
        ]));
        assert!(rw_args
            .windows(2)
            .any(|w| w == ["-c", "sandbox_mode=\"workspace-write\""]));
        assert!(rw_args
            .windows(2)
            .any(|w| w == ["-c", "approval_policy=\"never\""]));

        let ro_req = sample_request(Mode::Work, Some(SandboxPolicy::ReadOnly), Some("thr_plan"));
        let ro_args = build_codex_args(&ro_req, Path::new("/repo"));
        assert!(ro_args
            .windows(2)
            .any(|w| w == ["-c", "sandbox_mode=\"read-only\""]));
    }

    #[test]
    fn reasoning_effort_overrides_emit_codex_config_flag() {
        let mut req = sample_request(Mode::Work, Some(SandboxPolicy::WorkspaceWrite), None);
        let default_args = build_codex_args_with_effort(&req, Path::new("/repo"), Some("high"));
        assert!(default_args
            .windows(2)
            .any(|w| w == ["-c", "model_reasoning_effort=\"high\""]));

        req.reasoning_effort = Some("xhigh".into());
        let override_args = build_codex_args_with_effort(&req, Path::new("/repo"), Some("high"));
        assert!(override_args
            .windows(2)
            .any(|w| w == ["-c", "model_reasoning_effort=\"xhigh\""]));
    }

    #[test]
    fn manual_work_mode_defaults_to_readonly_while_yolo_enables_workspace_write() {
        let mut manual_req = sample_request(Mode::Work, None, None);
        manual_req.approval_policy = ApprovalPolicy::Manual;
        let manual_args = build_codex_args(&manual_req, Path::new("/repo"));
        assert!(manual_args.windows(2).any(|w| w == ["-s", "read-only"]));

        let mut yolo_req = sample_request(Mode::Work, None, None);
        yolo_req.approval_policy = ApprovalPolicy::Yolo;
        let yolo_args = build_codex_args(&yolo_req, Path::new("/repo"));
        assert!(yolo_args.windows(2).any(|w| w == ["-s", "workspace-write"]));
    }
}
