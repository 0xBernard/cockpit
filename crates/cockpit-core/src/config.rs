use crate::{
    permissions::PermissionProfile,
    store::WorkspaceRecord,
    timeouts::{DeadlineConfig, TimeoutsConfig},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

fn default_daemon_bind() -> String {
    "127.0.0.1:7420".into()
}

fn default_webhook_timeout_secs() -> u64 {
    5
}

fn default_worktree_branch_prefix() -> String {
    "cockpit".into()
}

fn default_worktree_ttl_hours() -> u64 {
    24
}

fn default_worktree_reaper_interval_mins() -> u64 {
    15
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeCleanupPolicy {
    #[default]
    OnFinish,
    Ttl,
    Keep,
}

impl WorktreeCleanupPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OnFinish => "on_finish",
            Self::Ttl => "ttl",
            Self::Keep => "keep",
        }
    }

    pub fn from_str_lossy(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("ttl") => Self::Ttl,
            Some("keep") => Self::Keep,
            _ => Self::OnFinish,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorktreesConfig {
    #[serde(default)]
    pub root_dir: Option<PathBuf>,
    #[serde(default = "default_worktree_branch_prefix")]
    pub branch_prefix: String,
    #[serde(default)]
    pub default_cleanup: WorktreeCleanupPolicy,
    #[serde(default = "default_worktree_ttl_hours")]
    pub default_ttl_hours: u64,
    #[serde(default = "default_worktree_reaper_interval_mins")]
    pub reaper_interval_mins: u64,
}

impl Default for WorktreesConfig {
    fn default() -> Self {
        Self {
            root_dir: None,
            branch_prefix: default_worktree_branch_prefix(),
            default_cleanup: WorktreeCleanupPolicy::OnFinish,
            default_ttl_hours: default_worktree_ttl_hours(),
            reaper_interval_mins: default_worktree_reaper_interval_mins(),
        }
    }
}

impl WorktreesConfig {
    pub fn resolve_root_dir(&self, data_dir: &Path, home_dir: &Path) -> PathBuf {
        match &self.root_dir {
            Some(p) => {
                let raw = p.to_string_lossy();
                let expanded = expand_tilde(&raw, home_dir);
                if expanded.trim().is_empty() {
                    data_dir.join("worktrees")
                } else {
                    PathBuf::from(expanded)
                }
            }
            None => data_dir.join("worktrees"),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceDefaultsConfig {
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceOverrideConfig {
    /// Host-approved name to exact argv for read-only guarded reviewers.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub review_checks: BTreeMap<String, Vec<String>>,
    /// Trusted manual workflows may rely on these providers' native controls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub native_workflow_providers: Vec<String>,
    /// Exact project-relative CI workflow files a guarded writer may edit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guarded_ci_files: Vec<String>,
    /// Optional additional writer exclusion across independent clones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    /// Use host-mediated file operations for these Codex CLI workflows on macOS.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guarded_cli_workflows: Vec<String>,
    #[serde(default)]
    pub root_path: Option<PathBuf>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub permission_profile: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebhookConfig {
    pub url: String,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub secret_env: Option<String>,
    #[serde(default = "default_webhook_timeout_secs")]
    pub timeout_secs: u64,
}

fn default_local_run_capacity() -> usize {
    2
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonConfig {
    /// Parallel local run repositories. Zero suspends new admissions.
    #[serde(default = "default_local_run_capacity")]
    pub local_run_capacity: usize,
    #[serde(default = "default_daemon_bind")]
    pub bind: String,
    #[serde(default)]
    pub auth_token_env: Option<String>,
    #[serde(default)]
    pub auth_token_file: Option<String>,
    #[serde(default)]
    pub remote_url: Option<String>,
    #[serde(default)]
    pub remote_token_file: Option<String>,
    #[serde(default)]
    pub remote_token_env: Option<String>,
    #[serde(default)]
    pub persist_on_close: bool,
    #[serde(default)]
    pub webhooks: Vec<WebhookConfig>,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            local_run_capacity: default_local_run_capacity(),
            bind: default_daemon_bind(),
            auth_token_env: None,
            auth_token_file: None,
            remote_url: None,
            remote_token_file: None,
            remote_token_env: None,
            persist_on_close: false,
            webhooks: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContinuationDefaultsConfig {
    pub enabled: bool,
    pub max_iterations: u32,
    pub max_duration_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_usd: Option<f64>,
    pub max_consecutive_failures: u32,
    pub pause_on_human_decision: bool,
}

impl Default for ContinuationDefaultsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_iterations: 5,
            max_duration_secs: 3600,
            max_tokens: None,
            max_cost_usd: None,
            max_consecutive_failures: 2,
            pause_on_human_decision: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BudgetDefaultsConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_elapsed_secs: Option<u64>,
    pub warning_threshold_pct: u32,
    pub stop_threshold_pct: u32,
    pub unavailable_telemetry_policy: String,
}

impl Default for BudgetDefaultsConfig {
    fn default() -> Self {
        Self {
            max_tokens: None,
            max_cost_usd: None,
            max_elapsed_secs: None,
            warning_threshold_pct: 80,
            stop_threshold_pct: 100,
            unavailable_telemetry_policy: "allow_with_warning".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolLimitBehavior {
    #[default]
    FinalSynthesis,
    Fail,
    WarnOnly,
}

impl ToolLimitBehavior {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FinalSynthesis => "final_synthesis",
            Self::Fail => "fail",
            Self::WarnOnly => "warn_only",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolLimitPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_limit: Option<ToolLimitBehavior>,
}

impl ToolLimitPolicy {
    pub fn is_empty(&self) -> bool {
        self.max_rounds.is_none() && self.on_limit.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedToolLimit {
    pub max_rounds: usize,
    pub on_limit: ToolLimitBehavior,
}

fn default_tool_default_max_rounds() -> usize {
    32
}

fn default_guarded_workflow_max_rounds() -> usize {
    128
}

fn default_tool_consultation_max_rounds() -> usize {
    24
}

fn default_tool_swarm_worker_max_rounds() -> usize {
    40
}

fn default_tool_swarm_verifier_max_rounds() -> usize {
    32
}

fn default_require_explicit_worker_status() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolLimitsConfig {
    #[serde(default = "default_tool_default_max_rounds")]
    pub default_max_rounds: usize,
    #[serde(default = "default_guarded_workflow_max_rounds")]
    pub guarded_workflow_max_rounds: usize,
    #[serde(default = "default_tool_consultation_max_rounds")]
    pub board_consultation_max_rounds: usize,
    #[serde(default = "default_tool_swarm_worker_max_rounds")]
    pub swarm_worker_max_rounds: usize,
    #[serde(default = "default_tool_swarm_verifier_max_rounds")]
    pub swarm_verifier_max_rounds: usize,
    #[serde(default)]
    pub on_limit: ToolLimitBehavior,
    #[serde(default = "default_require_explicit_worker_status")]
    pub require_explicit_worker_status: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, ToolLimitPolicy>,
}

impl Default for ToolLimitsConfig {
    fn default() -> Self {
        Self {
            default_max_rounds: default_tool_default_max_rounds(),
            guarded_workflow_max_rounds: default_guarded_workflow_max_rounds(),
            board_consultation_max_rounds: default_tool_consultation_max_rounds(),
            swarm_worker_max_rounds: default_tool_swarm_worker_max_rounds(),
            swarm_verifier_max_rounds: default_tool_swarm_verifier_max_rounds(),
            on_limit: ToolLimitBehavior::FinalSynthesis,
            require_explicit_worker_status: true,
            providers: BTreeMap::new(),
        }
    }
}

impl ToolLimitsConfig {
    pub fn resolve_policy(
        &self,
        provider_id: &str,
        stage: &str,
        provider_override: Option<&ToolLimitPolicy>,
        request_override: Option<&ToolLimitPolicy>,
    ) -> ResolvedToolLimit {
        let stage_rounds = match stage {
            "guarded_workflow" => self.guarded_workflow_max_rounds,
            "consultation" | "board_consultation" => self.board_consultation_max_rounds,
            "implementation" | "correction" | "swarm_worker" => self.swarm_worker_max_rounds,
            "review" | "recheck" | "swarm_verifier" => self.swarm_verifier_max_rounds,
            _ => self.default_max_rounds,
        };
        let cfg_provider = self.providers.get(provider_id);
        let max_rounds = request_override
            .and_then(|p| p.max_rounds)
            .or_else(|| provider_override.and_then(|p| p.max_rounds))
            .or_else(|| cfg_provider.and_then(|p| p.max_rounds))
            .unwrap_or(stage_rounds)
            .max(1);
        let on_limit = request_override
            .and_then(|p| p.on_limit)
            .or_else(|| provider_override.and_then(|p| p.on_limit))
            .or_else(|| cfg_provider.and_then(|p| p.on_limit))
            .unwrap_or(self.on_limit);
        ResolvedToolLimit {
            max_rounds,
            on_limit,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeIndexConfig {
    pub enabled: bool,
    pub persist: bool,
    pub background: bool,
    pub auto_context: bool,
    pub context_tokens: usize,
}

impl Default for CodeIndexConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            persist: true,
            background: true,
            auto_context: true,
            context_tokens: 1000,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub code_index: CodeIndexConfig,
    #[serde(default)]
    pub consultation: BTreeMap<String, crate::store::consultations::Tuning>,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
    #[serde(default)]
    pub skill_dirs: Vec<PathBuf>,
    #[serde(default)]
    pub daemon: DaemonConfig,
    #[serde(default)]
    pub worktrees: WorktreesConfig,
    #[serde(default)]
    pub workspace_defaults: WorkspaceDefaultsConfig,
    #[serde(default)]
    pub workspaces: BTreeMap<String, WorkspaceOverrideConfig>,
    /// Operator-owned commands keyed by workflow ID. Applies to already parked triggers too.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub trigger_resume_checks: BTreeMap<String, String>,
    #[serde(default)]
    pub timeouts: TimeoutsConfig,
    #[serde(default)]
    pub permission_profiles: BTreeMap<String, PermissionProfile>,
    #[serde(default)]
    pub default_permission_profile: Option<String>,
    #[serde(default)]
    pub continuation: ContinuationDefaultsConfig,
    #[serde(default)]
    pub budgets: BudgetDefaultsConfig,
    #[serde(default)]
    pub tool_limits: ToolLimitsConfig,
}

/// Validates user-supplied workspace environment key/value pairs.
/// Rejects reserved `COCKPIT_*` keys, empty/whitespace/malformed keys, and NUL bytes.
pub fn validate_env_map(env: &BTreeMap<String, String>) -> Result<(), String> {
    for (k, v) in env {
        if k.is_empty() {
            return Err("Environment variable name must not be empty.".into());
        }
        if k.chars()
            .any(|c| c == '=' || c == '\0' || c.is_whitespace())
        {
            return Err(format!(
                "Environment variable name '{k}' contains invalid characters (whitespace, '=', or NUL)."
            ));
        }
        if k.to_ascii_uppercase().starts_with("COCKPIT_") {
            return Err(format!(
                "Environment variable '{k}' uses the reserved 'COCKPIT_' prefix."
            ));
        }
        if v.contains('\0') {
            return Err(format!(
                "Environment variable '{k}' value must not contain NUL bytes."
            ));
        }
    }
    Ok(())
}

fn expand_tilde(raw: &str, home_dir: &Path) -> String {
    if raw == "~" {
        return home_dir.display().to_string();
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return home_dir.join(rest).display().to_string();
    }
    raw.to_string()
}

/// Expands safe literal tokens (`~/`, `${COCKPIT_DATA_DIR}`, `${WORKSPACE_ROOT}`, `${BASE_REPO_ROOT}`).
/// Never performs shell evaluation or arbitrary host env interpolation.
pub fn expand_env_value(
    raw: &str,
    home_dir: &Path,
    data_dir: &Path,
    workspace_root: &Path,
    base_repo_root: &Path,
) -> String {
    let with_home = expand_tilde(raw, home_dir);
    with_home
        .replace("${COCKPIT_DATA_DIR}", &data_dir.display().to_string())
        .replace("${WORKSPACE_ROOT}", &workspace_root.display().to_string())
        .replace("${BASE_REPO_ROOT}", &base_repo_root.display().to_string())
}

fn normalize_path_key(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canonical.to_string_lossy().replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

/// Resolves the effective user-configured environment for a workspace.
/// Precedence (lowest to highest):
/// 1. `config.workspace_defaults.env`
/// 2. Matching `config.workspaces.<key>.env` (exact `id` or normalized `root_path` beats `name`)
/// 3. `workspace.env` persisted in SQLite (`workspaces.env_json`)
/// Invalid or reserved `COCKPIT_*` entries are skipped defensively.
pub fn resolve_workspace_env(
    config: &Config,
    workspace: &WorkspaceRecord,
    home_dir: &Path,
    data_dir: &Path,
    effective_workspace_root: &Path,
) -> BTreeMap<String, String> {
    let mut merged = BTreeMap::new();
    let base_repo_root = Path::new(&workspace.root_path);
    let ws_norm = normalize_path_key(base_repo_root);

    let insert_valid = |target: &mut BTreeMap<String, String>, src: &BTreeMap<String, String>| {
        for (k, v) in src {
            let mut single = BTreeMap::new();
            single.insert(k.clone(), v.clone());
            if validate_env_map(&single).is_ok() {
                target.insert(k.clone(), v.clone());
            }
        }
    };

    insert_valid(&mut merged, &config.workspace_defaults.env);

    // First check exact ID or normalized root_path match, falling back to name match.
    let mut exact_match: Option<&WorkspaceOverrideConfig> = None;
    let mut name_match: Option<&WorkspaceOverrideConfig> = None;
    for (key, entry) in &config.workspaces {
        if key == &workspace.id {
            exact_match = Some(entry);
            break;
        }
        if let Some(ref cfg_root) = entry.root_path {
            let expanded = expand_tilde(&cfg_root.to_string_lossy(), home_dir);
            if normalize_path_key(Path::new(&expanded)) == ws_norm {
                exact_match = Some(entry);
                break;
            }
        }
        let expanded_key = expand_tilde(key, home_dir);
        if (key.contains('/') || key.contains('\\'))
            && normalize_path_key(Path::new(&expanded_key)) == ws_norm
        {
            exact_match = Some(entry);
            break;
        }
        if key == &workspace.name && name_match.is_none() {
            name_match = Some(entry);
        }
    }
    if let Some(entry) = exact_match.or(name_match) {
        insert_valid(&mut merged, &entry.env);
    }

    insert_valid(&mut merged, &workspace.env);

    merged
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                expand_env_value(
                    &v,
                    home_dir,
                    data_dir,
                    effective_workspace_root,
                    base_repo_root,
                ),
            )
        })
        .collect()
}

/// Resolves Cockpit's default application data directory matching Tauri's `com.cockpit.desktop`
/// bundle identifier, overrideable via `COCKPIT_DATA_DIR`.
pub fn default_data_dir() -> PathBuf {
    if let Ok(ovr) = std::env::var("COCKPIT_DATA_DIR") {
        let trimmed = ovr.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("com.cockpit.desktop");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("com.cockpit.desktop");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("com.cockpit.desktop");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("com.cockpit.desktop");
        }
    }
    std::env::temp_dir().join("com.cockpit.desktop")
}

fn default_enabled() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelTiersConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heavy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub medium: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<String>,
}

impl ModelTiersConfig {
    pub fn resolve(&self, tier: &str) -> Option<&str> {
        let pick = match tier {
            "heavy" => self.heavy.as_deref(),
            "medium" => self.medium.as_deref(),
            "light" => self.light.as_deref(),
            _ => None,
        };
        pick.map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn merge_defaults(&mut self, defaults: &ModelTiersConfig) {
        if self
            .heavy
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            self.heavy = defaults.heavy.clone();
        }
        if self
            .medium
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            self.medium = defaults.medium.clone();
        }
        if self
            .light
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            self.light = defaults.light.clone();
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProviderConfig {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    pub transport: String,
    #[serde(default)]
    pub display_name: Option<String>,
    pub binary: Option<PathBuf>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub api_key_file: Option<String>,
    pub auth_source: Option<String>,
    pub default_effort: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub model_catalog: Vec<String>,
    #[serde(default)]
    pub tiers: ModelTiersConfig,
    #[serde(default)]
    pub billing_mode: Option<String>,
    #[serde(default)]
    pub credits_balance_usd: Option<f64>,
    #[serde(default)]
    pub input_price_per_mtok: Option<f64>,
    #[serde(default)]
    pub output_price_per_mtok: Option<f64>,
    #[serde(default)]
    pub timeouts: Option<DeadlineConfig>,
    #[serde(default)]
    pub tool_limits: Option<ToolLimitPolicy>,
}

impl ProviderConfig {
    /// Resolves whether a provider uses subscription rate limits, PAYG API credits/spend, or local inference.
    pub fn resolved_billing_mode(&self) -> &'static str {
        match self.billing_mode.as_deref() {
            Some("subscription") => "subscription",
            Some("payg") => "payg",
            Some("local") => "local",
            _ => {
                if self.transport == "openai_compat" {
                    let has_key = self
                        .api_key_env
                        .as_deref()
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
                        || self
                            .api_key_file
                            .as_deref()
                            .map(|s| !s.trim().is_empty())
                            .unwrap_or(false);
                    let is_local_url = self
                        .base_url
                        .as_deref()
                        .map(|u| {
                            let lower = u.to_ascii_lowercase();
                            lower.contains("localhost")
                                || lower.contains("127.0.0.1")
                                || lower.contains("[::1]")
                        })
                        .unwrap_or(false);
                    if has_key || !is_local_url {
                        "payg"
                    } else {
                        "local"
                    }
                } else {
                    "subscription"
                }
            }
        }
    }

    pub fn display_label(&self, id: &str) -> String {
        if id == "opencode" && self.transport == "opencode_cli" && self.display_name.as_deref() == Some("opencode Go") {
            return "OpenCode CLI".into();
        }
        if let Some(name) = self.display_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return name.to_string();
        }
        match id {
            "gemini" => "Gemini".into(),
            "codex" => "Codex".into(),
            "chatgpt" => "ChatGPT".into(),
            "opencode" => "OpenCode CLI".into(),
            "ollama" => "Ollama".into(),
            other => other
                .split(['-', '_'])
                .filter(|part| !part.is_empty())
                .map(|part| {
                    let mut chars = part.chars();
                    match chars.next() {
                        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                        None => String::new(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        }
    }
}

pub fn is_builtin_provider(id: &str) -> bool {
    #[cfg(windows)]
    if id == "chatgpt" || crate::adapters::cloud::Cloud::from_id(id).is_some() {
        return true;
    }
    matches!(
        id,
        "gemini" | "codex" | "opencode" | "ollama" | "grok" | "grok_api"
    )
}

impl Config {
    /// Resolves the architecture's path without reading the environment or disk.
    pub fn default_path(home: impl AsRef<Path>) -> PathBuf {
        home.as_ref().join(".config/cockpit/config.toml")
    }

    /// Default provider definitions matching `config.example.toml`.
    pub fn default_providers() -> Self {
        let mut providers = BTreeMap::new();
        #[cfg(windows)]
        for cloud in crate::adapters::cloud::Cloud::ALL {
            providers.insert(
                cloud.id().into(),
                ProviderConfig {
                    enabled: false,
                    transport: "openai_compat".into(),
                    display_name: Some(cloud.label().into()),
                    base_url: Some(cloud.base().into()),
                    billing_mode: Some("subscription".into()),
                    ..Default::default()
                },
            );
        }
        providers.insert(
            "gemini".into(),
            ProviderConfig {
                // Gemini rides the official Antigravity harness over ACP (ToS-sanctioned).
                enabled: true,
                transport: "agy_acp".into(),
                display_name: Some("Gemini".into()),
                binary: Some(PathBuf::from("agy")),
                default_effort: Some("high".into()),
                tiers: ModelTiersConfig {
                    heavy: Some("gemini-4-neon".into()),
                    medium: Some("gemini-4-neon".into()),
                    light: Some("gemini-4-neon".into()),
                },
                billing_mode: Some("subscription".into()),
                ..Default::default()
            },
        );
        #[cfg(windows)]
        providers.insert(
            "chatgpt".into(),
            ProviderConfig {
                enabled: true,
                transport: "chatgpt_plan".into(),
                display_name: Some("ChatGPT".into()),
                billing_mode: Some("subscription".into()),
                ..Default::default()
            },
        );
        providers.insert(
            "codex".into(),
            ProviderConfig {
                enabled: true,
                transport: "codex_cli".into(),
                display_name: Some("Codex".into()),
                binary: Some(PathBuf::from("codex")),
                default_effort: Some("high".into()),
                tiers: ModelTiersConfig {
                    heavy: Some("gpt-6.3-astra".into()),
                    medium: Some("gpt-6.3-astra".into()),
                    light: Some("gpt-6.2-sol".into()),
                },
                billing_mode: Some("subscription".into()),
                ..Default::default()
            },
        );
        let grok_tiers = ModelTiersConfig {
            heavy: Some("grok-5-beta".into()),
            medium: Some("grok-4.7".into()),
            light: Some("grok-4.6".into()),
        };
        providers.insert(
            "grok".into(),
            ProviderConfig {
                enabled: true,
                transport: "grok_acp".into(),
                display_name: Some("Grok".into()),
                binary: Some(PathBuf::from("grok")),
                default_effort: Some("high".into()),
                tiers: grok_tiers.clone(),
                billing_mode: Some("subscription".into()),
                ..Default::default()
            },
        );
        providers.insert(
            "grok_api".into(),
            ProviderConfig {
                enabled: true,
                transport: "grok_api".into(),
                display_name: Some("Grok API".into()),
                base_url: Some("https://api.grok.com/v1".into()),
                api_key_env: Some("XAI_API_KEY".into()),
                default_effort: Some("high".into()),
                tiers: grok_tiers,
                billing_mode: Some("payg".into()),
                ..Default::default()
            },
        );
        providers.insert(
            "opencode".into(),
            ProviderConfig {
                enabled: false,
                transport: "opencode_cli".into(),
                display_name: Some("OpenCode CLI".into()),
                binary: Some(PathBuf::from("opencode")),
                default_effort: Some("medium".into()),
                billing_mode: Some("subscription".into()),
                ..Default::default()
            },
        );
        providers.insert(
            "ollama".into(),
            ProviderConfig {
                enabled: true,
                transport: "openai_compat".into(),
                display_name: Some("Ollama".into()),
                base_url: Some("http://localhost:11434/v1".into()),
                billing_mode: Some("local".into()),
                ..Default::default()
            },
        );
        Self {
            providers,
            code_index: CodeIndexConfig::default(),
            consultation: BTreeMap::new(),
            skill_dirs: Vec::new(),
            daemon: DaemonConfig::default(),
            worktrees: WorktreesConfig::default(),
            workspace_defaults: WorkspaceDefaultsConfig::default(),
            workspaces: BTreeMap::new(),
            trigger_resume_checks: BTreeMap::new(),
            timeouts: TimeoutsConfig::default(),
            permission_profiles: PermissionProfile::builtins(),
            default_permission_profile: Some("workspace_edit_supervised".into()),
            continuation: ContinuationDefaultsConfig::default(),
            budgets: BudgetDefaultsConfig::default(),
            tool_limits: ToolLimitsConfig::default(),
        }
    }

    /// Returns built-in permission profiles merged with user-configured `[permission_profiles.*]`.
    pub fn effective_permission_profiles(&self) -> BTreeMap<String, PermissionProfile> {
        let mut profiles = PermissionProfile::builtins();
        for (name, mut profile) in self.permission_profiles.clone() {
            if profile.name.trim().is_empty() {
                profile.name = name.clone();
            }
            profiles.insert(name, profile);
        }
        profiles
    }

    /// Resolves a permission profile by explicit name, default config, or `workspace_edit_supervised`.
    pub fn resolve_permission_profile(&self, name: Option<&str>) -> PermissionProfile {
        let profiles = self.effective_permission_profiles();
        if let Some(requested) = name.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(found) = profiles.get(requested) {
                return found.clone();
            }
        }
        if let Some(default_name) = self
            .default_permission_profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(found) = profiles.get(default_name) {
                return found.clone();
            }
        }
        profiles
            .get("workspace_edit_supervised")
            .cloned()
            .unwrap_or_else(PermissionProfile::workspace_edit_supervised)
    }

    /// Explicit opt-in disk access; callers decide when to load user configuration.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }

    /// Loads user config if present and merges missing default providers.
    pub fn load_or_default(path: impl AsRef<Path>) -> Self {
        let mut base = Self::default_providers();
        if let Ok(loaded) = Self::load(path) {
            for (k, mut v) in loaded.providers {
                if v.transport == "chatgpt_plan" && (!cfg!(windows) || k != "chatgpt") {
                    continue;
                }
                // The retired transport spelling is only used to recognize saved configs.
                if k == "grok" && v.transport == concat!("grok", "_oauth") {
                    let mut migrated = base.providers[&k].clone();
                    migrated.enabled = v.enabled;
                    if v.default_effort.is_some() {
                        migrated.default_effort = v.default_effort;
                    }
                    v = migrated;
                }
                if k == "opencode" && v.transport == "opencode_cli"
                    && v.display_name.as_deref() == Some("opencode Go")
                    && v.binary.as_deref() == Some(Path::new("opencode"))
                    && v.model_catalog.is_empty() && v.base_url.is_none()
                {
                    v.display_name = Some("OpenCode CLI".into());
                    v.enabled = false;
                }
                if let Some(default_prov) = base.providers.get(&k) {
                    v.tiers.merge_defaults(&default_prov.tiers);
                }
                // Prune mixed catalogs without affecting permitted models. A
                // forbidden routing pin must not silently select another model.
                v.model_catalog.retain(|model| {
                    crate::model_policy::validate_explicit_selection(&k, model).is_ok()
                });
                for tier in [&mut v.tiers.heavy, &mut v.tiers.medium, &mut v.tiers.light] {
                    if tier.as_deref().is_some_and(|model| {
                        !model.trim().is_empty()
                            && crate::model_policy::validate_explicit_selection(&k, model).is_err()
                    }) {
                        *tier = None;
                        v.enabled = false;
                    }
                }
                if crate::model_policy::validate_provider(&k, &v).is_err() {
                    // An invalid override must not turn the default back on.
                    base.providers.remove(&k);
                    continue;
                }
                base.providers.insert(k, v);
            }
            base.skill_dirs = loaded.skill_dirs;
            base.consultation = loaded.consultation;
            base.daemon = loaded.daemon;
            base.worktrees = loaded.worktrees;
            base.workspace_defaults = loaded.workspace_defaults;
            base.workspaces = loaded.workspaces;
            base.trigger_resume_checks = loaded.trigger_resume_checks;
            base.timeouts = loaded.timeouts;
            for (name, mut profile) in loaded.permission_profiles {
                if profile.name.trim().is_empty() {
                    profile.name = name.clone();
                }
                base.permission_profiles.insert(name, profile);
            }
            if loaded.default_permission_profile.is_some() {
                base.default_permission_profile = loaded.default_permission_profile;
            }
            base.continuation = loaded.continuation;
            base.budgets = loaded.budgets;
            base.tool_limits = loaded.tool_limits;
            base.code_index = loaded.code_index;
            base.consultation
                .retain(|id, _| !crate::model_policy::retired_provider(id));
            base.tool_limits
                .providers
                .retain(|id, _| !crate::model_policy::retired_provider(id));
            for workspace in base.workspaces.values_mut() {
                workspace
                    .native_workflow_providers
                    .retain(|id| !crate::model_policy::retired_provider(id));
            }
        }
        base
    }

    pub fn save(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        for (id, cfg) in &self.providers {
            crate::model_policy::validate_provider(id, cfg)?;
        }
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self)?;
        std::fs::write(path, body)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_logical_provider_transport_without_secrets() {
        let config: Config = toml::from_str(
            "[providers.gemini]\ntransport = 'agy_cli'\nbinary = 'agy'\ndefault_effort = 'high'\n",
        )
        .unwrap();
        assert_eq!(config.providers["gemini"].transport, "agy_cli");
        assert!(config.providers["gemini"].enabled);
        assert_eq!(
            Config::default_path("home"),
            PathBuf::from("home/.config/cockpit/config.toml")
        );
    }

    #[test]
    fn default_providers_enable_gemini_via_agy_acp() {
        let defaults = Config::default_providers();
        assert!(defaults.providers["gemini"].enabled);
        assert_eq!(defaults.providers["gemini"].transport, "agy_acp");
        assert!(defaults.providers["codex"].enabled);
        assert_eq!(defaults.providers["codex"].transport, "codex_cli");
        assert!(!defaults.providers["opencode"].enabled);
        assert_eq!(defaults.providers.contains_key("chatgpt"), cfg!(windows));
        #[cfg(windows)]
        {
            assert_eq!(defaults.providers["opencode-go"].transport, "openai_compat");
            assert_eq!(defaults.providers["ollama-cloud"].transport, "openai_compat");
        }
        assert!(defaults.providers["ollama"].enabled);
        assert!(!defaults.providers.contains_key("claude"));
        assert!(!is_builtin_provider("claude"));
        let reg = crate::BackendRegistry::from_config(&defaults);
        assert_eq!(reg.get("chatgpt").is_some(), cfg!(windows));
        assert!(reg.get("gemini").is_some());
        assert!(reg.get("codex").is_some());
        assert!(reg.get("opencode").is_none());
        assert!(reg.get("ollama").is_some());
        assert!(reg.get("claude").is_none());

        let mut legacy = defaults;
        legacy
            .providers
            .insert("claude".into(), legacy.providers["codex"].clone());
        assert!(crate::BackendRegistry::from_config(&legacy)
            .get("claude")
            .is_none());
    }

    #[test]
    fn grok_defaults_and_example_config_pass_model_policy() {
        let defaults = Config::default_providers();
        let example_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config.example.toml");
        let raw_example = Config::load(&example_path).unwrap();
        let example = Config::load_or_default(example_path);
        let registry = crate::BackendRegistry::from_config(&defaults);
        for (id, transport, label, billing) in [
            ("grok", "grok_acp", "Grok", "subscription"),
            ("grok_api", "grok_api", "Grok API", "payg"),
        ] {
            assert!(is_builtin_provider(id));
            assert!(registry.get(id).is_some());
            let provider = &raw_example.providers[id];
            assert_eq!(provider.transport, transport);
            crate::model_policy::validate_provider(id, provider).unwrap();
            for config in [&defaults, &example] {
                let provider = &config.providers[id];
                crate::model_policy::validate_provider(id, provider).unwrap();
                assert!(provider.enabled);
                if id == "grok" {
                    assert_eq!(provider.binary.as_deref(), Some(Path::new("grok")));
                    assert!(provider.base_url.is_none());
                    assert!(provider.api_key_env.is_none());
                    assert!(provider.api_key_file.is_none());
                    assert!(provider.auth_source.is_none());
                } else {
                    assert!(provider.binary.is_none());
                    assert_eq!(provider.base_url.as_deref(), Some("https://api.grok.com/v1"));
                    assert_eq!(provider.api_key_env.as_deref(), Some("XAI_API_KEY"));
                }
                assert_eq!(provider.transport, transport);
                assert_eq!(provider.display_label(id), label);
                assert_eq!(provider.resolved_billing_mode(), billing);
                assert_eq!(provider.default_effort.as_deref(), Some("high"));
                assert_eq!(provider.tiers.resolve("heavy"), Some("grok-5-beta"));
                assert_eq!(provider.tiers.resolve("medium"), Some("grok-4.7"));
                assert_eq!(provider.tiers.resolve("light"), Some("grok-4.6"));
            }
        }
    }

    #[test]
    fn migrates_saved_grok_subscription_to_acp() {
        let path = std::env::temp_dir().join(format!("config-{}.toml", uuid::Uuid::now_v7()));
        let retired_transport = ["grok", "oauth"].join("_");
        for (effort_config, expected_effort) in [("", "high"), ("default_effort = 'low'", "low")] {
            std::fs::write(
                &path,
                format!(
                    "[providers.grok]\nenabled = false\ntransport = '{retired_transport}'\n\
                     auth_source = 'stale-token.json'\nbase_url = 'https://legacy.example'\n\
                     api_key_env = 'XAI_API_KEY'\n{effort_config}\n"
                ),
            )
            .unwrap();
            let config = Config::load_or_default(&path);
            let provider = &config.providers["grok"];
            assert_eq!(provider.transport, "grok_acp");
            assert!(!provider.enabled);
            assert_eq!(provider.default_effort.as_deref(), Some(expected_effort));
            assert_eq!(provider.binary.as_deref(), Some(Path::new("grok")));
            assert!(provider.base_url.is_none());
            assert!(provider.auth_source.is_none());
            assert!(provider.api_key_env.is_none());
            crate::model_policy::validate_provider("grok", provider).unwrap();
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn retired_entries_cannot_reactivate_a_builtin_or_leak_into_catalogs() {
        let path = std::env::temp_dir().join(format!("config-{}.toml", uuid::Uuid::now_v7()));
        std::fs::write(
            &path,
            r#"
[providers.claude]
transport = "claude_cli"
[providers.codex]
transport = "codex_cli"
binary = "/opt/bin/claude"
[providers.gemini]
transport = "agy_acp"
model_catalog = ["claude-sonnet-5-5", "gemini-4-neon"]
[providers.opencode]
transport = "opencode_cli"
tiers.medium = "opencode-go/claude-haiku-5-5"
"#,
        )
        .unwrap();
        let cfg = Config::load_or_default(&path);
        std::fs::remove_file(path).unwrap();
        assert!(!cfg.providers.contains_key("claude"));
        assert!(!cfg.providers.contains_key("codex"));
        assert_eq!(cfg.providers["gemini"].model_catalog, ["gemini-4-neon"]);
        assert!(!cfg.providers["opencode"].enabled);
        assert_eq!(cfg.providers["opencode"].tiers.medium, None);
    }

    #[test]
    fn workspace_env_precedence_expansion_and_validation() {
        let mut bad_cockpit = BTreeMap::new();
        bad_cockpit.insert("COCKPIT_RUN_ID".into(), "evil".into());
        assert!(validate_env_map(&bad_cockpit).is_err());

        let mut bad_case = BTreeMap::new();
        bad_case.insert("cockpit_out".into(), "evil".into());
        assert!(validate_env_map(&bad_case).is_err());

        let mut bad_eq = BTreeMap::new();
        bad_eq.insert("FOO=BAR".into(), "1".into());
        assert!(validate_env_map(&bad_eq).is_err());

        let cfg: Config = toml::from_str(
            r#"
[worktrees]
root_dir = "~/wt-root"
default_cleanup = "ttl"
default_ttl_hours = 12

[workspace_defaults.env]
CARGO_TARGET_DIR = "${COCKPIT_DATA_DIR}/shared-target"
SCCACHE_DIR = "~/sccache"
SHARED_KEY = "from-default"
COCKPIT_FORBIDDEN = "ignored"

[workspaces.demo.env]
SHARED_KEY = "from-config-ws"
WS_ONLY = "${WORKSPACE_ROOT}/sub"
"#,
        )
        .unwrap();

        let home = PathBuf::from("/Users/test");
        let data = PathBuf::from("/Users/test/data");
        let base_repo = PathBuf::from("/Users/test/repo");
        let eff_wt = PathBuf::from("/Users/test/wt-root/ws1/runs/r1");

        assert_eq!(
            cfg.worktrees.resolve_root_dir(&data, &home),
            PathBuf::from("/Users/test/wt-root")
        );

        let mut db_env = BTreeMap::new();
        db_env.insert("SHARED_KEY".into(), "from-sqlite".into());
        db_env.insert("BASE_REF".into(), "${BASE_REPO_ROOT}".into());
        let ws = WorkspaceRecord {
            id: "ws1".into(),
            name: "demo".into(),
            root_path: base_repo.display().to_string(),
            memory_rel_path: None,
            default_provider: None,
            default_model: None,
            env: db_env,
            created_at: "now".into(),
            last_opened_at: None,
        };

        let resolved = resolve_workspace_env(&cfg, &ws, &home, &data, &eff_wt);
        assert!(!resolved.contains_key("COCKPIT_FORBIDDEN"));
        assert_eq!(
            resolved.get("CARGO_TARGET_DIR").map(String::as_str),
            Some("/Users/test/data/shared-target")
        );
        assert_eq!(
            resolved.get("SCCACHE_DIR").map(PathBuf::from),
            Some(home.join("sccache"))
        );
        assert_eq!(
            resolved.get("SHARED_KEY").map(String::as_str),
            Some("from-sqlite")
        );
        assert_eq!(
            resolved.get("WS_ONLY").map(String::as_str),
            Some("/Users/test/wt-root/ws1/runs/r1/sub")
        );
        assert_eq!(
            resolved.get("BASE_REF").map(String::as_str),
            Some("/Users/test/repo")
        );
    }

    #[test]
    fn parses_and_merges_orchestration_config_sections() {
        let dir = std::env::temp_dir().join(format!(
            "cockpit-cfg-test-{}",
            uuid::Uuid::now_v7()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            r#"
default_permission_profile = "custom_strict"

[code_index]
persist = false
background = false
context_tokens = 640

[timeouts.swarm_worker]
inactivity_secs = 420
total_secs = 1200

[providers.codex]
transport = "codex_cli"
binary = "codex"
[providers.codex.timeouts]
inactivity_secs = 150

[permission_profiles.custom_strict]
description = "Custom strict profile"
workspace_read = "allow"
workspace_write = "ask"
workspace_delete_move = "deny"
out_of_workspace = "deny"
shell = "deny"
network = "deny"
external_mcp = "deny"
git_read = "allow"
git_write = "deny"
strict_enforcement = true

[workspaces.demo]
permission_profile = "read_only"

[continuation]
enabled = true
max_iterations = 8

[budgets]
max_tokens = 250000
max_cost_usd = 4.5
warning_threshold_pct = 75
"#,
        )
        .unwrap();

        let cfg = Config::load_or_default(&path);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(cfg.code_index.enabled && cfg.code_index.auto_context);
        assert!(!cfg.code_index.persist && !cfg.code_index.background);
        assert_eq!(cfg.code_index.context_tokens, 640);

        assert_eq!(cfg.timeouts.swarm_worker.inactivity_secs, Some(420));
        assert_eq!(cfg.timeouts.swarm_worker.total_secs, Some(1200));
        // Unspecified stages retain defaults.
        assert_eq!(cfg.timeouts.swarm_planning.total_secs, Some(90));
        assert_eq!(
            cfg.providers["codex"].timeouts.and_then(|t| t.inactivity_secs),
            Some(150)
        );
        assert!(cfg.permission_profiles.contains_key("workspace_edit_supervised"));
        assert!(cfg.permission_profiles.contains_key("custom_strict"));
        assert_eq!(cfg.resolve_permission_profile(None).name, "custom_strict");
        assert_eq!(
            cfg.workspaces["demo"].permission_profile.as_deref(),
            Some("read_only")
        );
        assert!(cfg.continuation.enabled);
        assert_eq!(cfg.continuation.max_iterations, 8);
        assert_eq!(cfg.budgets.max_tokens, Some(250000));
        assert_eq!(cfg.budgets.max_cost_usd, Some(4.5));
        assert_eq!(cfg.budgets.warning_threshold_pct, 75);
    }
}
