use crate::store::WorkspaceRecord;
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
    #[serde(default)]
    pub root_path: Option<PathBuf>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonConfig {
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Config {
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
        if let Some(name) = self.display_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return name.to_string();
        }
        match id {
            "gemini" => "Gemini".into(),
            "codex" => "Codex".into(),
            "opencode" | "opencode-go" => "OpenCode Go".into(),
            "ollama-cloud" => "Ollama Cloud".into(),
            "ollama" => "Ollama".into(),
            "claude" => "Claude".into(),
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
    matches!(
        id,
        "gemini" | "codex" | "opencode" | "ollama" | "claude" | "ollama-cloud"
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
        providers.insert(
            "opencode".into(),
            ProviderConfig {
                enabled: true,
                transport: "openai_compat".into(),
                display_name: Some("OpenCode Go".into()),
                base_url: Some("https://opencode.ai/inference/go/v1".into()),
                api_key_env: Some("OPENCODE_API_KEY".into()),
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
        providers.insert(
            "ollama-cloud".into(),
            ProviderConfig {
                enabled: true,
                transport: "openai_compat".into(),
                display_name: Some("Ollama Cloud".into()),
                base_url: Some("https://ollama.com/v1".into()),
                api_key_env: Some("OLLAMA_API_KEY".into()),
                billing_mode: Some("subscription".into()),
                ..Default::default()
            },
        );
        providers.insert(
            "claude".into(),
            ProviderConfig {
                enabled: false,
                transport: "claude_cli".into(),
                display_name: Some("Claude".into()),
                binary: Some(PathBuf::from("claude")),
                default_effort: Some("high".into()),
                tiers: ModelTiersConfig {
                    heavy: Some("claude-opus-5-5".into()),
                    medium: Some("claude-sonnet-5-5".into()),
                    light: Some("claude-sonnet-5-5".into()),
                },
                billing_mode: Some("subscription".into()),
                ..Default::default()
            },
        );
        Self {
            providers,
            consultation: BTreeMap::new(),
            skill_dirs: Vec::new(),
            daemon: DaemonConfig::default(),
            worktrees: WorktreesConfig::default(),
            workspace_defaults: WorkspaceDefaultsConfig::default(),
            workspaces: BTreeMap::new(),
        }
    }

    /// Explicit opt-in disk access; callers decide when to load user configuration.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }

    /// Loads user config if present and merges missing default providers.
    pub fn load_or_default(path: impl AsRef<Path>) -> Self {
        let mut base = Self::default_providers();
        if let Ok(loaded) = Self::load(path) {
            // Keep the ID and credentials used by Register-CloudProviders.ps1.
            let separate_go = loaded.providers.contains_key("opencode-go");
            if separate_go {
                base.providers.remove("opencode");
            }
            for (k, mut v) in loaded.providers {
                if v.transport == "chatgpt_plan" {
                    continue;
                }
                // Migrate the old auto-saved CLI preset. Respect explicit CLI configurations.
                if k == "opencode" && v.transport == "opencode_cli"
                    && v.display_name.as_deref() == Some("opencode Go")
                    && v.binary.as_deref() == Some(Path::new("opencode"))
                    && v.base_url.is_none() && v.api_key_env.is_none() && v.api_key_file.is_none()
                    && v.model_catalog.is_empty()
                {
                    if !separate_go {
                        let go = base.providers.get_mut("opencode").unwrap();
                        go.enabled = v.enabled;
                        go.tiers = v.tiers;
                    }
                    continue;
                }
                if let Some(default_prov) = base.providers.get(&k) {
                    v.tiers.merge_defaults(&default_prov.tiers);
                }
                base.providers.insert(k, v);
            }
            base.skill_dirs = loaded.skill_dirs;
            base.consultation = loaded.consultation;
            base.daemon = loaded.daemon;
            base.worktrees = loaded.worktrees;
            base.workspace_defaults = loaded.workspace_defaults;
            base.workspaces = loaded.workspaces;
        }
        base
    }

    pub fn save(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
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
    fn upgrade_preserves_cloud_profiles_and_custom_cli_settings() {
        let path = std::env::temp_dir().join(format!("cockpit-{}.toml", crate::store::new_id()));
        let old = r#"
[providers.chatgpt]
transport = "chatgpt_plan"
[providers.opencode]
transport = "opencode_cli"
display_name = "opencode Go"
binary = "opencode"
"#;
        std::fs::write(&path, old).unwrap();
        let upgraded = Config::load_or_default(&path);
        assert!(!upgraded.providers.contains_key("chatgpt"));
        assert_eq!(upgraded.providers["opencode"].transport, "openai_compat");
        std::fs::write(&path, format!(r#"{old}
[providers.opencode-go]
transport = "openai_compat"
base_url = "https://opencode.ai/inference/go/v1"
api_key_file = "/keys/existing"
"#)).unwrap();
        let separate = Config::load_or_default(&path);
        assert!(!separate.providers.contains_key("opencode"));
        assert_eq!(separate.providers["opencode-go"].api_key_file.as_deref(), Some("/keys/existing"));
        std::fs::write(&path, old.replace("binary = \"opencode\"", "binary = \"custom\"")).unwrap();
        assert_eq!(Config::load_or_default(&path).providers["opencode"].transport, "opencode_cli");
        std::fs::remove_file(path).unwrap();
    }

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
        assert!(defaults.providers["opencode"].enabled);
        assert_eq!(defaults.providers["opencode"].transport, "openai_compat");
        assert_eq!(defaults.providers["opencode"].api_key_env.as_deref(), Some("OPENCODE_API_KEY"));
        assert_eq!(defaults.providers["ollama-cloud"].api_key_env.as_deref(), Some("OLLAMA_API_KEY"));
        assert!(!defaults.providers.contains_key("chatgpt"));
        assert!(defaults.providers["ollama"].enabled);
        assert!(!defaults.providers["claude"].enabled);
        assert_eq!(defaults.providers["claude"].transport, "claude_cli");
        let reg = crate::BackendRegistry::from_config(&defaults);
        assert!(reg.get("gemini").is_some());
        assert!(reg.get("codex").is_some());
        assert!(reg.get("opencode").is_some());
        assert!(reg.get("ollama").is_some());
        assert!(reg.get("claude").is_none());

        let mut with_claude = defaults.clone();
        with_claude.providers.get_mut("claude").unwrap().enabled = true;
        let reg2 = crate::BackendRegistry::from_config(&with_claude);
        assert!(reg2.get("claude").is_some());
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
}
