use crate::{
    adapters::{
        check_profile_enforcement, effective_permission_profile, probe_cli_version, resolve_binary,
        select_cwd, spawn_streaming_cli_with_parser_and_timeout,
    },
    parsers::StreamParser,
    permissions::{PolicyAction, SandboxCapabilities},
    ApprovalPolicy, Backend, BackendCapabilities, BackendFuture, BackendHealth, Mode, ModelSpec,
    ProviderId, SandboxPolicy, TurnHandle, TurnRequest, UsageGranularity,
};
use std::path::{Path, PathBuf};

mod app_server;
mod fast;
#[cfg(unix)]
pub(super) mod guarded;

fn sandbox_and_network(req: &TurnRequest) -> (&'static str, bool) {
    let effective_profile = effective_permission_profile(
        req.permission_profile.as_ref(),
        req.permission_overrides.as_ref(),
    );
    let effective_sandbox = match req.mode {
        Mode::Chat => SandboxPolicy::ReadOnly,
        Mode::Work => {
            if req.sandbox_policy == Some(SandboxPolicy::ReadOnly) {
                SandboxPolicy::ReadOnly
            } else if let Some(ref prof) = effective_profile {
                if prof.workspace_write == PolicyAction::Deny {
                    SandboxPolicy::ReadOnly
                } else {
                    SandboxPolicy::WorkspaceWrite
                }
            } else {
                req.sandbox_policy.unwrap_or(match req.approval_policy {
                    ApprovalPolicy::Yolo => SandboxPolicy::WorkspaceWrite,
                    ApprovalPolicy::Manual => SandboxPolicy::ReadOnly,
                })
            }
        }
    };
    let effective_network = if effective_sandbox != SandboxPolicy::WorkspaceWrite {
        false
    } else if let Some(ref prof) = effective_profile {
        match prof.network {
            PolicyAction::Deny => false,
            PolicyAction::Allow => true,
            PolicyAction::Ask => req.network_access,
        }
    } else {
        req.network_access
    };
    let sandbox_str = match effective_sandbox {
        SandboxPolicy::ReadOnly => "read-only",
        SandboxPolicy::WorkspaceWrite => "workspace-write",
    };
    (sandbox_str, effective_network)
}

pub fn build_codex_args(req: &TurnRequest, cwd: &Path) -> Vec<String> {
    build_codex_args_with_effort(req, cwd, None)
}

pub fn build_codex_args_with_effort(
    req: &TurnRequest,
    cwd: &Path,
    default_effort: Option<&str>,
) -> Vec<String> {
    let (sandbox_str, effective_network) = sandbox_and_network(req);
    let mut args: Vec<String> = vec!["exec".into()];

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
        if effective_network {
            args.push("-c".into());
            args.push("sandbox_workspace_write.network_access=true".into());
        }
        args.push("-m".into());
        args.push(req.model_id.clone());
    } else {
        args.push("--json".into());
        args.push("-m".into());
        args.push(req.model_id.clone());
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
        if effective_network {
            args.push("-c".into());
            args.push("sandbox_workspace_write.network_access=true".into());
        }
    }

    // exec resume ignores a service_tier override on a priority thread.
    // Disable speed features for this process only when Standard is requested.
    if req.codex_service_tier() == Some("default") {
        args.extend([
            "--disable".into(),
            "fast_mode".into(),
            "--disable".into(),
            "ultrafast_mode".into(),
        ]);
    }
    if req.provider_session_id.is_none() {
        args.push("-".into());
    }

    args
}

/// Reads the non-secret top-level `model = "..."` preference from `$CODEX_HOME/config.toml`
/// or `~/.codex/config.toml` so ChatGPT-account Codex setups surface their active model first.
fn codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".codex"))
        })
}

fn read_codex_configured_model() -> Option<String> {
    let raw = std::fs::read_to_string(codex_home()?.join("config.toml")).ok()?;
    let parsed: toml::Value = toml::from_str(&raw).ok()?;
    parsed
        .get("model")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

pub struct CodexCliAdapter {
    pub(super) aliases: crate::model_policy::RetiredAliases,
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
            aliases: Default::default(),
            provider_id: ProviderId(provider_id),
            binary,
            default_effort,
            model_catalog,
        }
    }
}

impl Backend for CodexCliAdapter {
    fn supports_native_workflow(&self) -> bool {
        true
    }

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
            supports_tool_disable: false,
            supports_readonly_sandbox: true,
            usage_granularity: UsageGranularity::ExactTokens,
            sandbox: SandboxCapabilities {
                enforces_filesystem_boundary: true,
                enforces_network_isolation: true,
                enforces_git_restrictions: false,
                enforces_shell_allowlist: false,
                enforces_protected_paths: false,
                limitations: vec![
                    "Codex CLI OS sandbox confines workspace writes and network access, but under approval_policy=\"never\" Cockpit cannot intercept individual git subcommands, enforce shell command allowlists, or protect .git/** and protected_paths globs.".into(),
                ],
            },
        }
    }

    fn health_check(&self) -> BackendFuture<'_, BackendHealth> {
        Box::pin(async move {
            let mut health = probe_cli_version(&self.binary, &["--version"]).await;
            if health.reachable {
                health.authenticated = super::login_status(&self.binary, &["login", "status"]).await;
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
                        context_window: None,
                        supports_reasoning: Some(true),
                    })
                    .filter(crate::model_policy::allowed_model)
                    .collect());
            }
            if resolve_binary(&self.binary).is_none() {
                return Ok(Vec::new());
            }
            let mut specs = Vec::new();
            if let Some(configured) = read_codex_configured_model() {
                specs.push(ModelSpec {
                    provider_id: self.provider_id.clone(),
                    display_name: format!("{configured} (CLI default)"),
                    model_id: configured,
                    context_window: None,
                    supports_reasoning: Some(true),
                });
            }
            let cache = codex_home()
                .and_then(|home| std::fs::read(home.join("models_cache.json")).ok())
                .and_then(|data| serde_json::from_slice::<serde_json::Value>(&data).ok());
            if let Some(models) = cache.as_ref().and_then(|v| v["models"].as_array()) {
                for model in models {
                    let Some(id) = model["slug"].as_str() else {
                        continue;
                    };
                    if let Some(name) = model["display_name"].as_str() {
                        self.aliases.observe(id, name);
                    }
                    if model["visibility"] != "list"
                        || id.is_empty()
                        || specs.iter().any(|m| m.model_id == id)
                    {
                        continue;
                    }
                    specs.push(ModelSpec {
                        provider_id: self.provider_id.clone(),
                        model_id: id.into(),
                        display_name: model["display_name"].as_str().unwrap_or(id).into(),
                        context_window: model["context_window"]
                            .as_u64()
                            .and_then(|n| n.try_into().ok()),
                        supports_reasoning: model["supported_reasoning_levels"]
                            .as_array()
                            .map(|v| !v.is_empty()),
                    });
                }
            }
            Ok(self.aliases.filter(specs))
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
                    "codex CLI not found at '{}'. Configure the binary path in Providers or ~/.config/cockpit/config.toml.",
                    self.binary.display()
                )
            })?;

            let cwd = select_cwd(req.mode, req.workspace_root.as_ref());
            // `exec -c service_tier=...` persists on the thread, and `exec resume`
            // ignores later overrides. Only turn/start can scope Fast to one turn.
            if req.codex_service_tier() == Some("priority") {
                return Ok(fast::launch(
                    resolved,
                    cwd,
                    req,
                    self.default_effort.clone(),
                    self.provider_id.0.clone(),
                    self.aliases.clone(),
                ));
            }
            let prompt = req.cli_prompt();
            let args = build_codex_args_with_effort(&req, &cwd, self.default_effort.as_deref());

            Ok(spawn_streaming_cli_with_parser_and_timeout(
                StreamParser::codex(req.structured_output),
                resolved,
                args,
                cwd,
                Some(prompt),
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
pub(super) mod tests {
    use super::*;
    use crate::SessionId;

    pub(in crate::adapters) fn sample_request(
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
        assert!(!rw_args.iter().any(|a| a == "--disable"));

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

    #[tokio::test]
    async fn strict_permission_profile_fails_closed_and_non_strict_maps_flags() {
        let adapter = CodexCliAdapter::new("codex".into(), PathBuf::from("nonexistent-codex"), None, vec![]);
        let mut req = sample_request(Mode::Work, None, None);
        req.permission_profile = Some(crate::permissions::PermissionProfile::workspace_edit_supervised());
        let err = adapter.send_turn(req).await.err().expect("strict profile must fail closed");
        assert!(err.to_string().contains("Strict permission enforcement failed"));

        let mut relaxed = crate::permissions::PermissionProfile::read_only();
        relaxed.strict_enforcement = false;
        let mut req2 = sample_request(Mode::Work, None, None);
        req2.permission_profile = Some(relaxed);
        let args = build_codex_args(&req2, Path::new("/repo"));
        assert!(args.windows(2).any(|w| w == ["-s", "read-only"]));
    }
}
