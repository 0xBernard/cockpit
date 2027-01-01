pub mod agy;
pub mod agy_acp;
pub(crate) mod antigravity;
#[cfg(windows)]
pub mod chatgpt;
#[cfg(any(windows, test))]
pub mod cloud;
#[cfg(windows)]
mod cloud_legacy;
pub mod codex;
pub mod grok_acp;
pub mod grok_api;
#[cfg(target_os = "macos")]
pub(crate) mod guarded_cli;
pub mod openai_compat;
pub mod opencode;

use crate::{
    config::{Config, ProviderConfig},
    model_policy::RetiredAliases,
    parsers::{Cli, StreamParser},
    permissions::{
        self, ActionRequest, PermissionOverride, PermissionProfile, PolicyAction,
        SandboxCapabilities,
    },
    timeouts::{ActivityWatchdog, DeadlineConfig, TimeoutKind, TimeoutSource, TimeoutsConfig},
    Backend, BackendHealth, Mode, ProviderId, TurnEvent, TurnHandle, TurnRequest,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

// Index only successful tool results appended by Cockpit in this turn. Both HTTP
// adapters replay this append-only array in full. Never refer to a previous request
// outside it, a provider-supplied item, or an earlier reference (always < 512 B).
#[derive(Default)]
struct ToolReplay {
    originals: BTreeMap<String, (usize, usize)>,
    count: usize,
}

impl ToolReplay {
    fn push(
        &mut self,
        items: &mut Vec<serde_json::Value>,
        mut item: serde_json::Value,
        field: &str,
        failed: bool,
    ) {
        self.count += 1;
        if let Some(text) = item[field].as_str().filter(|s| !failed && s.len() >= 512) {
            let key = crate::store::sha256_hex(text.as_bytes());
            if let Some(&(i, n)) = self.originals.get(&key) {
                // A digest match alone must never suppress a changed result.
                if items[i][field] == item[field] {
                    item[field] = format!("[Identical to tool result #{n} in this turn.]").into();
                }
            } else {
                self.originals.insert(key, (items.len(), self.count));
            }
        }
        items.push(item);
    }
}

#[test]
fn replay_keeps_the_original_and_only_references_exact_successful_repeats() {
    use serde_json::json;
    let body = "αβ".repeat(12_000);
    for field in ["content", "output"] {
        let mut replay = ToolReplay::default();
        let mut items = vec![json!({(field):body})]; // provider item must not qualify
        for (id, text) in [&body, &body, &body, &format!("{body}!"), &body, &body]
            .into_iter()
            .enumerate()
        {
            replay.push(
                &mut items,
                json!({"id":id,(field):text}),
                field,
                id == 0 || id == 5,
            );
            let actual = items.last().unwrap();
            assert_eq!(actual["id"], id);
            if id == 2 || id == 4 {
                assert_eq!(actual[field], "[Identical to tool result #2 in this turn.]");
            } else {
                assert_eq!(actual[field], text.as_str());
            }
        }
    }
}

pub struct BackendRegistry {
    backends: BTreeMap<ProviderId, Arc<dyn Backend>>,
    aliases: BTreeMap<String, RetiredAliases>,
}

impl BackendRegistry {
    pub fn new() -> Self {
        Self {
            backends: BTreeMap::new(),
            aliases: BTreeMap::new(),
        }
    }

    pub fn from_config(config: &Config) -> Self {
        let mut reg = Self::new();
        for (id, cfg) in &config.providers {
            reg.configure(id, Some(cfg));
        }
        reg
    }

    /// Replace only the affected adapter. Preserve known blocked model IDs
    /// through edits, disable/enable cycles and deletion followed by re-add.
    pub fn configure(&mut self, id: &str, config: Option<&ProviderConfig>) {
        self.backends.remove(&ProviderId(id.to_owned()));
        if let Some(cfg) = config.filter(|c| c.enabled) {
            let aliases = self.aliases.entry(id.to_owned()).or_default().clone();
            if let Some(backend) = build_with_aliases(id, cfg, aliases) {
                self.register(backend);
            }
        }
    }

    pub fn validate_model(&self, provider: &str, model: &str) -> Result<(), String> {
        if let Some(aliases) = self.aliases.get(provider) {
            aliases.validate(provider, model)?;
        }
        match self.get(provider) {
            Some(backend) => backend.validate_model(model),
            None => crate::model_policy::validate_explicit_selection(provider, model),
        }
    }

    pub fn register(&mut self, backend: Arc<dyn Backend>) {
        let id = backend.id();
        if !crate::model_policy::retired_provider(&id.0) {
            self.backends.insert(id, backend);
        }
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Backend>> {
        self.backends.get(&ProviderId(id.to_string())).cloned()
    }

    pub fn list(&self) -> Vec<Arc<dyn Backend>> {
        self.backends.values().cloned().collect()
    }
}

impl Default for BackendRegistry {
    fn default() -> Self {
        Self::new()
    }
}

pub fn build_backend_for_config(
    provider_id: &str,
    cfg: &ProviderConfig,
) -> Option<Arc<dyn Backend>> {
    build_with_aliases(provider_id, cfg, RetiredAliases::default())
}

fn build_with_aliases(
    provider_id: &str,
    cfg: &ProviderConfig,
    aliases: RetiredAliases,
) -> Option<Arc<dyn Backend>> {
    crate::model_policy::validate_provider(provider_id, cfg).ok()?;
    let binary = |default: &str| cfg.binary.clone().unwrap_or_else(|| PathBuf::from(default));
    let codex = || {
        let mut adapter = codex::CodexCliAdapter::new(
            provider_id.to_owned(),
            binary("codex"),
            cfg.default_effort.clone(),
            cfg.model_catalog.clone(),
        );
        adapter.aliases = aliases.clone();
        adapter
    };
    match cfg.transport.as_str() {
        #[cfg(windows)]
        "chatgpt_plan" if provider_id == "chatgpt" => Some(Arc::new(chatgpt::ChatGpt { aliases })),
        "agy_acp" => {
            let mut adapter = agy_acp::AgyAcpAdapter::new(
                provider_id.to_owned(),
                binary("agy"),
                cfg.default_effort.clone(),
            );
            adapter.aliases = aliases;
            Some(Arc::new(adapter))
        }
        "agy_cli" => {
            let mut adapter = agy::AgyCliAdapter::new(
                provider_id.to_owned(),
                binary("agy"),
                cfg.default_effort.clone(),
            );
            adapter.aliases = aliases;
            Some(Arc::new(adapter))
        }
        #[cfg(unix)]
        "codex_guarded" => Some(Arc::new(codex::guarded::Guarded(codex()))),
        "codex_cli" => Some(Arc::new(codex())),
        "opencode_cli" => {
            let mut adapter =
                opencode::OpenCodeCliAdapter::new(provider_id.to_owned(), binary("opencode"));
            adapter.aliases = aliases;
            Some(Arc::new(adapter))
        }
        "openai_compat" => {
            let mut adapter = openai_compat::OpenAiCompatAdapter::new(provider_id.to_owned(), cfg);
            adapter.aliases = aliases;
            Some(Arc::new(adapter))
        }
        "grok_acp" => {
            let mut adapter = grok_acp::GrokAcpAdapter::new(
                provider_id.to_owned(),
                binary("grok"),
                cfg.default_effort.clone(),
                cfg.api_key_env.clone(),
                cfg.model_catalog.clone(),
                cfg.timeouts,
            );
            adapter.aliases = aliases;
            Some(Arc::new(adapter))
        }
        "grok_api" => {
            let mut adapter = grok_api::GrokApiAdapter::new(provider_id.to_owned(), cfg);
            adapter.aliases = aliases;
            Some(Arc::new(adapter))
        }
        _ => None,
    }
}

/// Resolves a CLI binary across explicit paths, PATH (honoring Windows PATHEXT),
/// and common local user bin directories.
pub fn resolve_binary(configured: &Path) -> Option<PathBuf> {
    if crate::model_policy::retired_binary(configured) {
        return None;
    }
    if configured.is_absolute() || configured.components().count() > 1 {
        if configured.is_file() {
            return Some(configured.to_path_buf());
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = configured.with_extension(ext);
                if with_ext.is_file() {
                    return (!crate::model_policy::retired_binary(&with_ext)).then_some(with_ext);
                }
            }
        }
        return None;
    }

    let name = configured.to_string_lossy();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(path_var) = std::env::var("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }
    let is_grok = name.eq_ignore_ascii_case("grok")
        || (cfg!(windows) && name.eq_ignore_ascii_case("grok.exe"));
    if is_grok {
        if let Some(home) = std::env::var_os("GROK_HOME").filter(|home| !home.is_empty()) {
            dirs.push(PathBuf::from(home).join("bin"));
        }
    }

    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let p = PathBuf::from(profile);
            dirs.push(p.join(".local").join("bin"));
            dirs.push(p.join(".opencode").join("bin"));
            if is_grok {
                dirs.push(p.join(".grok").join("bin"));
            }
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let l = PathBuf::from(local);
            dirs.push(l.join("Programs").join("Ollama"));
            dirs.push(l.join("agy").join("bin"));
            dirs.push(l.join("Programs").join("OpenAI").join("Codex").join("bin"));
            dirs.push(l.join("Programs").join("Antigravity").join("bin"));
            dirs.push(
                l.join("Programs")
                    .join("Antigravity")
                    .join("resources")
                    .join("app")
                    .join("bin"),
            );
        }
        dirs.push(PathBuf::from(r"C:\nvm4w\nodejs"));
    }

    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            dirs.push(h.join(".local").join("bin"));
            dirs.push(h.join(".opencode").join("bin"));
            if is_grok {
                dirs.push(h.join(".grok").join("bin"));
            }
        }
        dirs.push(PathBuf::from("/opt/node-v22/bin"));
    }

    #[cfg(windows)]
    let candidates: Vec<String> = {
        let lower = name.to_lowercase();
        if lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat") {
            vec![name.to_string()]
        } else {
            vec![
                format!("{name}.exe"),
                format!("{name}.cmd"),
                format!("{name}.bat"),
                name.to_string(),
            ]
        }
    };
    #[cfg(not(windows))]
    let candidates: Vec<String> = vec![name.to_string()];

    for dir in dirs {
        for cand in &candidates {
            let full = dir.join(cand);
            if full.is_file() {
                return (!crate::model_policy::retired_binary(&full)).then_some(full);
            }
        }
    }
    None
}

pub fn build_command(binary: &Path, args: &[String]) -> Command {
    #[cfg(windows)]
    let mut cmd = {
        let ext = binary
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        let mut c = if matches!(ext.as_deref(), Some("cmd" | "bat")) {
            let mut cmd_exe = Command::new("cmd.exe");
            cmd_exe.arg("/D").arg("/S").arg("/C").arg(binary);
            cmd_exe.args(args);
            cmd_exe
        } else {
            let mut direct = Command::new(binary);
            direct.args(args);
            direct
        };
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        c.creation_flags(CREATE_NO_WINDOW);
        c
    };

    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new(binary);
        c.args(args);
        c
    };

    cmd.kill_on_drop(true);
    cmd
}

pub fn chat_scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("cockpit-chat-scratch");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn select_cwd(mode: Mode, workspace_root: Option<&PathBuf>) -> PathBuf {
    match mode {
        Mode::Work => workspace_root
            .filter(|p| p.is_dir())
            .cloned()
            .unwrap_or_else(chat_scratch_dir),
        Mode::Chat => chat_scratch_dir(),
    }
}

// Status exit codes only. Do not collect account details or credentials.
async fn login_status(binary: &Path, args: &[&str]) -> Option<bool> {
    let path = resolve_binary(binary)?;
    let args: Vec<_> = args.iter().map(|s| s.to_string()).collect();
    let mut cmd = build_command(&path, &args);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match tokio::time::timeout(Duration::from_secs(6), cmd.status())
        .await
        .ok()?
        .ok()?
        .code()?
    {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

pub async fn probe_cli_version(configured: &Path, version_args: &[&str]) -> BackendHealth {
    let Some(resolved) = resolve_binary(configured) else {
        return BackendHealth {
            reachable: false,
            authenticated: None,
            version: None,
            message: Some(format!("Binary not found: {}", configured.display())),
        };
    };

    let args: Vec<String> = version_args.iter().map(|s| s.to_string()).collect();
    let mut cmd = build_command(&resolved, &args);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    match tokio::time::timeout(Duration::from_secs(6), cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let version = stdout
                .lines()
                .chain(stderr.lines())
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(String::from);
            BackendHealth {
                reachable: true,
                authenticated: None,
                version,
                message: Some(resolved.display().to_string()),
            }
        }
        Ok(Ok(out)) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            BackendHealth {
                reachable: false,
                authenticated: None,
                version: None,
                message: Some(if stderr.is_empty() {
                    format!("Exit {}", out.status)
                } else {
                    stderr
                }),
            }
        }
        Ok(Err(e)) => BackendHealth {
            reachable: false,
            authenticated: None,
            version: None,
            message: Some(e.to_string()),
        },
        Err(_) => BackendHealth {
            reachable: false,
            authenticated: None,
            version: None,
            message: Some("Version probe timed out".into()),
        },
    }
}

#[cfg(windows)]
async fn argv_limit_error(prompt: &str, target: &str) -> Option<TurnHandle> {
    const MAX: usize = 7_500;
    if prompt.len() <= MAX {
        return None;
    }
    let (handle, tx, _cancel_rx) = TurnHandle::channel(2);
    let _ = tx.send(TurnEvent::TurnError {
        code: "prompt_too_long_for_argv".into(),
        message: format!("Prompt ({} bytes) exceeds the safe Windows CLI argument limit ({MAX} bytes) for {target}",prompt.len()),
        retryable: false,
    }).await;
    Some(handle)
}

#[cfg(unix)]
fn child_process_group(pid: u32, our_group: libc::pid_t) -> Option<libc::pid_t> {
    let group = libc::pid_t::try_from(pid).ok()?;
    (group > 1 && group != our_group).then_some(group)
}

/// True only if the platform accepted tree cleanup or the group was already gone.
pub(crate) async fn kill_process_tree(child: &mut tokio::process::Child, pid: Option<u32>) -> bool {
    let mut signalled = false;
    if let Some(pid) = pid {
        #[cfg(windows)]
        {
            let mut tk = Command::new("taskkill");
            tk.args(["/T", "/F", "/PID", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            tk.creation_flags(CREATE_NO_WINDOW);
            signalled = tk.status().await.is_ok_and(|status| status.success());
        }
        #[cfg(unix)]
        {
            // Each Unix launcher creates a fresh process group with process_group(0).
            // Pass the positive group directly. A command-line utility can misparse
            // long negative operands and signal unrelated services on this account.
            // SAFETY: getpgrp has no preconditions. Never target reserved groups
            // or our own group. Retain the group even if its leader has exited.
            if let Some(group) = child_process_group(pid, unsafe { libc::getpgrp() }) {
                // SAFETY: both arguments are checked integer values, no pointers.
                signalled = unsafe { libc::killpg(group, libc::SIGKILL) } == 0
                    || std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            }
        }
    }
    let _ = child.kill().await;
    signalled
}

pub(crate) fn effective_permission_profile(
    profile: Option<&PermissionProfile>,
    overrides: Option<&PermissionOverride>,
) -> Option<PermissionProfile> {
    let profile = profile?;
    Some(match overrides {
        Some(ovr) => profile.with_overrides(ovr),
        None => profile.clone(),
    })
}

pub(crate) fn check_profile_enforcement(
    profile: Option<&PermissionProfile>,
    overrides: Option<&PermissionOverride>,
    caps: &SandboxCapabilities,
) -> Result<(), String> {
    let Some(effective) = effective_permission_profile(profile, overrides) else {
        return Ok(());
    };
    permissions::check_enforcement(&effective, caps).map_err(|gaps| {
        format!(
            "Strict permission enforcement failed for profile '{}': {}",
            effective.name,
            gaps.join("; ")
        )
    })
}

pub(crate) fn evaluate_builtin_tool_call(
    name: &str,
    args: &serde_json::Value,
    req: &TurnRequest,
) -> Result<(), String> {
    let Some(effective) = effective_permission_profile(
        req.permission_profile.as_ref(),
        req.permission_overrides.as_ref(),
    ) else {
        return Ok(());
    };

    if name == crate::team::TOOL {
        if effective.workspace_write == PolicyAction::Deny && effective.name == "read_only" {
            return Err(format!(
                "Tool '{}' is blocked under '{}' permission profile",
                name, effective.name
            ));
        }
        return Ok(());
    }

    let action = match name {
        "Read" => ActionRequest::WorkspaceRead {
            path: PathBuf::from(args["file_path"].as_str().unwrap_or(".")),
        },
        "Grep" | "Glob" | "CodeIndex" => ActionRequest::WorkspaceRead {
            path: PathBuf::from(args["path"].as_str().unwrap_or(".")),
        },
        "Write" | "Edit" => ActionRequest::WorkspaceWrite {
            path: PathBuf::from(args["file_path"].as_str().unwrap_or(".")),
        },
        other => ActionRequest::ExternalMcp {
            server: "cockpit".into(),
            tool: other.into(),
        },
    };

    let outcome = permissions::evaluate(
        &effective,
        None,
        req.workspace_root.as_deref(),
        None,
        &action,
    );
    match outcome.decision {
        PolicyAction::Allow => Ok(()),
        PolicyAction::Ask | PolicyAction::Deny => Err(outcome.reason),
    }
}

/// Spawns a CLI subprocess, pipes optional stdin, streams JSONL stdout through `StreamParser`,
/// and enforces cancellation + clean process termination.
pub fn spawn_streaming_cli(
    cli: Cli,
    resolved_binary: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    stdin_payload: Option<String>,
    envs: BTreeMap<String, String>,
) -> TurnHandle {
    spawn_streaming_cli_with_parser(
        StreamParser::new(cli),
        resolved_binary,
        args,
        cwd,
        stdin_payload,
        envs,
    )
}

pub(crate) fn spawn_streaming_cli_with_timeout(
    cli: Cli,
    resolved_binary: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    stdin_payload: Option<String>,
    envs: BTreeMap<String, String>,
    timeouts: Option<DeadlineConfig>,
    provider_id: String,
) -> TurnHandle {
    spawn_streaming_cli_with_parser_and_timeout(
        StreamParser::new(cli),
        resolved_binary,
        args,
        cwd,
        stdin_payload,
        envs,
        timeouts,
        provider_id,
    )
}

/// Spawn a CLI with an explicitly configured wire format, including structured reviews.
pub fn spawn_streaming_cli_with_parser(
    parser: StreamParser,
    resolved_binary: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    stdin_payload: Option<String>,
    envs: BTreeMap<String, String>,
) -> TurnHandle {
    let fallback_provider = if parser.is_agy() { "agy" } else { "cli" }.to_string();
    spawn_streaming_cli_with_parser_and_timeout(
        parser,
        resolved_binary,
        args,
        cwd,
        stdin_payload,
        envs,
        None,
        fallback_provider,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_streaming_cli_with_parser_and_timeout(
    mut parser: StreamParser,
    resolved_binary: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    stdin_payload: Option<String>,
    envs: BTreeMap<String, String>,
    timeouts: Option<DeadlineConfig>,
    provider_id: String,
) -> TurnHandle {
    let (handle, events_tx, mut cancel_rx) = TurnHandle::channel(128);
    let resolved_deadline =
        TimeoutsConfig::default().resolve_provider_deadline(&provider_id, None, timeouts.as_ref());
    let watchdog = ActivityWatchdog::from_deadline(&resolved_deadline);

    tokio::spawn(async move {
        let mut cmd = build_command(&resolved_binary, &args);
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        cmd.current_dir(&cwd)
            .envs(&envs)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin_payload.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });

        if parser.is_agy() && antigravity::LIMIT.check().is_err() {
            let _ = events_tx
                .send(antigravity::error(antigravity::PAUSED))
                .await;
            return;
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                let _ = events_tx
                    .send(TurnEvent::TurnError {
                        code: "spawn_failed".into(),
                        message: format!("Failed to start {}: {err}", resolved_binary.display()),
                        retryable: false,
                    })
                    .await;
                return;
            }
        };
        let child_pid = child.id();

        if let Some(payload) = stdin_payload {
            if let Some(mut stdin) = child.stdin.take() {
                tokio::spawn(async move {
                    let _ = stdin.write_all(payload.as_bytes()).await;
                    let _ = stdin.shutdown().await;
                });
            }
        }

        let Some(stdout) = child.stdout.take() else {
            let _ = events_tx
                .send(TurnEvent::TurnError {
                    code: "pipe_error".into(),
                    message: "Missing child stdout".into(),
                    retryable: false,
                })
                .await;
            return;
        };

        let stderr_handle = child.stderr.take().map(|mut err_pipe| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = err_pipe.read_to_end(&mut buf).await;
                String::from_utf8_lossy(&buf).into_owned()
            })
        });

        let mut lines = BufReader::new(stdout).lines();
        let mut saw_terminal = false;
        let mut rate_diagnostic = false;
        // A structured review needs both a successful turn and a successful
        // CLI exit. Hold just the final answer while tools and usage stream.
        let structured = parser.requires_explicit_completion();
        let mut answer = None;
        let mut completed = false;

        loop {
            if *cancel_rx.borrow() {
                kill_process_tree(&mut child, child_pid).await;
                let _ = events_tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("cancelled".into()),
                    })
                    .await;
                return;
            }

            tokio::select! {
                changed = cancel_rx.changed() => {
                    if changed.is_ok() && *cancel_rx.borrow() {
                        kill_process_tree(&mut child, child_pid).await;
                        let _ = events_tx.send(TurnEvent::TurnComplete {
                            stop_reason: Some("cancelled".into()),
                        }).await;
                        return;
                    }
                }
                kind = watchdog.wait_expired() => {
                    kill_process_tree(&mut child, child_pid).await;
                    let err = watchdog.to_error(kind, TimeoutSource::Provider(provider_id.clone()));
                    let code = if kind == TimeoutKind::Inactivity {
                        "provider_inactivity_timeout"
                    } else {
                        "provider_total_timeout"
                    };
                    let _ = events_tx.send(TurnEvent::TurnError {
                        code: code.into(),
                        message: err.to_string(),
                        retryable: false,
                    }).await;
                    return;
                }
                next_line = lines.next_line() => {
                    match next_line {
                        Ok(Some(line)) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            watchdog.record_progress();
                            if completed {
                                let _ = events_tx.send(TurnEvent::TurnError {
                                    code: "stream_error".into(),
                                    message: "Unexpected output after Codex turn completion".into(),
                                    retryable: false,
                                }).await;
                                kill_process_tree(&mut child, child_pid).await;
                                return;
                            }
                            match parser.feed_line(trimmed) {
                                Ok(parsed) => {
                                    for mut ev in parsed {
                                        if parser.is_agy() && !saw_terminal {
                                            match &ev {
                                                TurnEvent::TurnError { code, .. } if code == "agy_http_429" || rate_diagnostic => {
                                                    ev = antigravity::error(antigravity::LIMIT.hit());
                                                }
                                                TurnEvent::TurnComplete { .. } => antigravity::LIMIT.success(),
                                                _ => {}
                                            }
                                        }
                                        if structured {
                                            match &ev {
                                                TurnEvent::TextDelta { .. } => {
                                                    answer = Some(ev);
                                                    continue;
                                                }
                                                TurnEvent::TurnComplete { stop_reason } if stop_reason.as_deref() == Some("completed") => {
                                                    completed = true;
                                                    continue;
                                                }
                                                _ => {}
                                            }
                                        }
                                        if matches!(ev, TurnEvent::TurnComplete { .. } | TurnEvent::TurnError { .. }) {
                                            saw_terminal = true;
                                        }
                                        if events_tx.send(ev).await.is_err() || (structured && saw_terminal) {
                                            kill_process_tree(&mut child, child_pid).await;
                                            return;
                                        }
                                    }
                                }
                                Err(_) => {
                                    if parser.is_agy() && antigravity::diagnostic(trimmed) {
                                        rate_diagnostic = true;
                                    }
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            let _ = events_tx.send(TurnEvent::TurnError {
                                code: "read_error".into(),
                                message: err.to_string(),
                                retryable: false,
                            }).await;
                            saw_terminal = true;
                            break;
                        }
                    }
                }
            }
        }

        let status = tokio::select! {
            biased;
            _ = cancel_rx.changed(), if structured => {
                kill_process_tree(&mut child, child_pid).await;
                let _ = events_tx.send(TurnEvent::TurnComplete {
                    stop_reason: Some("cancelled".into()),
                }).await;
                return;
            }
            kind = watchdog.wait_expired() => {
                kill_process_tree(&mut child, child_pid).await;
                let err = watchdog.to_error(kind, TimeoutSource::Provider(provider_id.clone()));
                let code = if kind == TimeoutKind::Inactivity {
                    "provider_inactivity_timeout"
                } else {
                    "provider_total_timeout"
                };
                let _ = events_tx.send(TurnEvent::TurnError {
                    code: code.into(),
                    message: err.to_string(),
                    retryable: false,
                }).await;
                return;
            }
            status = child.wait() => status,
        };
        // A descendant can inherit stderr after the CLI exits. Never hold
        // a finished JSON step open for an unused diagnostic.
        let stderr_text = match stderr_handle {
            Some(h) if structured && status.as_ref().is_ok_and(|s| s.success()) => {
                h.abort();
                String::new()
            }
            Some(mut h) if structured => {
                match tokio::time::timeout(Duration::from_secs(1), &mut h).await {
                    Ok(result) => result.unwrap_or_default(),
                    Err(_) => {
                        h.abort();
                        String::new()
                    }
                }
            }
            Some(h) => h.await.unwrap_or_default(),
            None => String::new(),
        };

        if !saw_terminal {
            if parser.is_agy() {
                if rate_diagnostic
                    || antigravity::diagnostic(&stderr_text)
                    || serde_json::from_str(&stderr_text).is_ok_and(|v| antigravity::is_429(&v))
                {
                    let _ = events_tx
                        .send(antigravity::error(antigravity::LIMIT.hit()))
                        .await;
                    return;
                }
                if status.as_ref().is_ok_and(|s| s.success()) {
                    antigravity::LIMIT.success();
                }
            }
            match status {
                Ok(s)
                    if s.success()
                        && (structured || parser.codex_retry_pending())
                        && !completed =>
                {
                    let _ = events_tx
                        .send(TurnEvent::TurnError {
                            code: "stream_closed".into(),
                            message: "Codex exited before reporting turn completion".into(),
                            retryable: false,
                        })
                        .await;
                }
                Ok(s) if s.success() => {
                    if let Some(event) = answer {
                        let _ = events_tx.send(event).await;
                    }
                    let _ = events_tx
                        .send(TurnEvent::TurnComplete {
                            stop_reason: Some("completed".into()),
                        })
                        .await;
                }
                Ok(s) => {
                    let code = s.code().map(|c| format!("process_exit_{c}"));
                    #[cfg(unix)]
                    let code = code.or_else(|| {
                        use std::os::unix::process::ExitStatusExt;
                        s.signal().map(|n| format!("process_signal_{n}"))
                    });
                    let code = code.unwrap_or_else(|| "process_terminated".into());
                    let msg = if stderr_text.trim().is_empty() {
                        format!("{} exited with {s}", resolved_binary.display())
                    } else {
                        stderr_text.trim().to_string()
                    };
                    let _ = events_tx
                        .send(TurnEvent::TurnError {
                            code,
                            message: msg,
                            retryable: false,
                        })
                        .await;
                }
                Err(err) => {
                    let _ = events_tx
                        .send(TurnEvent::TurnError {
                            code: "wait_error".into(),
                            message: err.to_string(),
                            retryable: false,
                        })
                        .await;
                }
            }
        }
    });

    handle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn forbidden_turns_reject_before_spawn_or_authentication() {
        for transport in [
            "agy_acp",
            "agy_cli",
            "opencode_cli",
            "openai_compat",
            "codex_cli",
            #[cfg(unix)]
            "codex_guarded",
        ] {
            let cfg = ProviderConfig {
                transport: transport.into(),
                binary: Some("/nonexistent/model".into()),
                ..Default::default()
            };
            let backend = build_backend_for_config("renamed", &cfg).unwrap();
            for model in [
                "",
                "default",
                "auto",
                "opencode-go/claude-haiku-5-5",
                "anthropic/fable",
            ] {
                let mut req = codex::tests::sample_request(Mode::Chat, None, Some("stale"));
                req.model_id = model.into();
                let error = backend
                    .send_turn(req)
                    .await
                    .err()
                    .expect("rejected before launch");
                assert!(
                    error.to_string().starts_with("model_policy:"),
                    "{transport}: {error}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn binary_resolution_checks_symlinks_and_aliases() {
        let dir = std::env::temp_dir().join(format!("backend-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&dir).unwrap();
        let alias = dir.join("model");
        let binary = dir.join("claude");
        std::fs::write(&binary, "").unwrap();
        std::os::unix::fs::symlink(&binary, &alias).unwrap();
        assert!(resolve_binary(&binary).is_none());
        assert!(resolve_binary(&alias).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_preserves_long_group_ids_and_rejects_unsafe_targets() {
        assert_eq!(child_process_group(1_182_841, 501), Some(1_182_841));
        for pid in [0, 1, 501, i32::MAX as u32 + 1, u32::MAX] {
            assert_eq!(child_process_group(pid, 501), None);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cleanup_closes_descendant_pipe_and_spares_an_unrelated_group() {
        // The background sleep inherits stdout. Killing only the shell leaves the
        // pipe open. Wait for its ready message to avoid racing process setup.
        let mut child = Command::new("sh")
            .args(["-c", "sleep 15 & echo ready; wait"])
            .process_group(0)
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut other = Command::new("sleep")
            .arg("15")
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        let pid = child.id();
        let limit = Duration::from_secs(4);
        assert_eq!(
            tokio::time::timeout(limit, out.next_line())
                .await
                .unwrap()
                .unwrap()
                .as_deref(),
            Some("ready")
        );
        assert!(kill_process_tree(&mut child, pid).await);
        assert!(tokio::time::timeout(limit, out.next_line())
            .await
            .expect("descendant still holds the pipe")
            .unwrap()
            .is_none());
        assert!(other.try_wait().unwrap().is_none());
        other.kill().await.unwrap();
    }

    #[tokio::test]
    async fn cancelling_streaming_cli_terminates_process_and_emits_cancelled() {
        #[cfg(windows)]
        let (bin, args) = (
            PathBuf::from("cmd.exe"),
            vec![
                "/D".into(),
                "/S".into(),
                "/C".into(),
                "ping -n 30 127.0.0.1 >nul".into(),
            ],
        );
        #[cfg(not(windows))]
        let (bin, args) = (PathBuf::from("sh"), vec!["-c".into(), "sleep 30".into()]);

        let mut handle = spawn_streaming_cli(
            Cli::Codex,
            bin,
            args,
            chat_scratch_dir(),
            None,
            BTreeMap::new(),
        );
        tokio::time::sleep(Duration::from_millis(60)).await;
        handle.cancel();

        let ev = tokio::time::timeout(Duration::from_secs(5), handle.events.recv())
            .await
            .expect("cancel timed out")
            .expect("missing terminal event");
        assert!(matches!(
            ev,
            TurnEvent::TurnComplete {
                stop_reason: Some(ref r)
            } if r == "cancelled"
        ));
    }

    #[cfg(unix)]
    async fn structured_cli(after_reply: &str) -> TurnHandle {
        let reply = r#"
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"{\"items\":[]}"}}'
printf '%s\n' '{"type":"turn.completed","usage":{"input_tokens":1}}'
"#;
        let mut handle = spawn_streaming_cli_with_parser(
            StreamParser::codex(true),
            PathBuf::from("sh"),
            vec!["-c".into(), format!("{reply}{after_reply}")],
            chat_scratch_dir(),
            None,
            BTreeMap::new(),
        );
        // Synchronize on the actual completion event before testing process exit.
        assert!(matches!(
            next_event(&mut handle).await,
            TurnEvent::UsageReport { .. }
        ));
        handle
    }

    #[cfg(unix)]
    async fn next_event(handle: &mut TurnHandle) -> TurnEvent {
        tokio::time::timeout(Duration::from_secs(2), handle.events.recv())
            .await
            .expect("timed out waiting for CLI event")
            .expect("CLI stream closed early")
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_reconnect_requires_turn_completion_even_when_exit_is_zero() {
        for structured in [false, true] {
            let mut handle = spawn_streaming_cli_with_parser(
                StreamParser::codex(structured),
                PathBuf::from("sh"),
                vec![
                    "-c".into(),
                    r#"printf '%s\n' '{"type":"error","message":"Reconnecting... 1/5"}'"#.into(),
                ],
                chat_scratch_dir(),
                None,
                BTreeMap::new(),
            );
            assert!(matches!(
                next_event(&mut handle).await,
                TurnEvent::Warning { .. }
            ));
            assert!(matches!(
                next_event(&mut handle).await,
                TurnEvent::TurnError { code, .. } if code == "stream_closed"
            ));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn structured_cli_finishes_while_grandchild_holds_stderr() {
        let mut handle = structured_cli("sleep 5 >/dev/null &").await;
        assert!(matches!(
            next_event(&mut handle).await,
            TurnEvent::TextDelta { text } if text == r#"{"items":[]}"#
        ));
        assert!(matches!(
            next_event(&mut handle).await,
            TurnEvent::TurnComplete { stop_reason } if stop_reason.as_deref() == Some("completed")
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn structured_cli_can_cancel_after_stdout_closes() {
        let mut handle = structured_cli("exec sleep 5 >&-").await;
        // EOF alone must not release the answer while the process is still alive.
        assert!(
            tokio::time::timeout(Duration::from_millis(100), handle.events.recv())
                .await
                .is_err()
        );
        handle.cancel();
        assert!(matches!(
            next_event(&mut handle).await,
            TurnEvent::TurnComplete { stop_reason } if stop_reason.as_deref() == Some("cancelled")
        ));
    }

    #[tokio::test]
    async fn streaming_cli_watchdog_preserves_partial_output_on_inactivity_timeout() {
        #[cfg(windows)]
        let (bin, args) = (
            PathBuf::from("powershell.exe"),
            vec![
                "-NoProfile".into(),
                "-Command".into(),
                r#"Write-Output '{"type":"item.completed","item":{"type":"agent_message","text":"partial cli"}}'; Start-Sleep -Seconds 10"#.into(),
            ],
        );
        #[cfg(not(windows))]
        let (bin, args) = (
            PathBuf::from("sh"),
            vec![
                "-c".into(),
                r#"printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"partial cli"}}'; sleep 10"#.into(),
            ],
        );

        let mut handle = spawn_streaming_cli_with_parser_and_timeout(
            StreamParser::codex(false),
            bin,
            args,
            chat_scratch_dir(),
            None,
            BTreeMap::new(),
            Some(DeadlineConfig::new(Some(1), Some(30))),
            "codex".into(),
        );

        let mut seen = Vec::new();
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), handle.events.recv())
            .await
            .expect("timed out waiting for cli watchdog")
        {
            seen.push(ev);
        }

        assert!(seen
            .iter()
            .any(|e| matches!(e, TurnEvent::TextDelta { text } if text == "partial cli")));
        assert!(matches!(
            seen.last(),
            Some(TurnEvent::TurnError { code, message, retryable: false })
                if code == "provider_inactivity_timeout" && message.contains("codex")
        ));
    }
}
