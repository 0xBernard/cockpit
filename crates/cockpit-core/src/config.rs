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
    pub providers: BTreeMap<String, ProviderConfig>,
    #[serde(default)]
    pub skill_dirs: Vec<PathBuf>,
    #[serde(default)]
    pub daemon: DaemonConfig,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderConfig {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    pub transport: String,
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
                binary: Some(PathBuf::from("agy")),
                base_url: None,
                api_key_env: None,
                api_key_file: None,
                auth_source: None,
                default_effort: Some("high".into()),
                permission_mode: None,
                allowed_tools: Vec::new(),
                model_catalog: Vec::new(),
            },
        );
        providers.insert(
            "codex".into(),
            ProviderConfig {
                enabled: true,
                transport: "codex_cli".into(),
                binary: Some(PathBuf::from("codex")),
                base_url: None,
                api_key_env: None,
                api_key_file: None,
                auth_source: None,
                default_effort: Some("high".into()),
                permission_mode: None,
                allowed_tools: Vec::new(),
                model_catalog: Vec::new(),
            },
        );
        providers.insert(
            "opencode".into(),
            ProviderConfig {
                enabled: true,
                transport: "opencode_cli".into(),
                binary: Some(PathBuf::from("opencode")),
                base_url: None,
                api_key_env: None,
                api_key_file: None,
                auth_source: None,
                default_effort: Some("medium".into()),
                permission_mode: None,
                allowed_tools: Vec::new(),
                model_catalog: Vec::new(),
            },
        );
        providers.insert(
            "ollama".into(),
            ProviderConfig {
                enabled: true,
                transport: "openai_compat".into(),
                binary: None,
                base_url: Some("http://localhost:11434/v1".into()),
                api_key_env: None,
                api_key_file: None,
                auth_source: None,
                default_effort: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                model_catalog: Vec::new(),
            },
        );
        providers.insert(
            "claude".into(),
            ProviderConfig {
                enabled: false,
                transport: "claude_cli".into(),
                binary: Some(PathBuf::from("claude")),
                base_url: None,
                api_key_env: None,
                api_key_file: None,
                auth_source: None,
                default_effort: Some("high".into()),
                permission_mode: None,
                allowed_tools: Vec::new(),
                model_catalog: Vec::new(),
            },
        );
        Self {
            providers,
            skill_dirs: Vec::new(),
            daemon: DaemonConfig::default(),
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
            for (k, v) in loaded.providers {
                base.providers.insert(k, v);
            }
            base.skill_dirs = loaded.skill_dirs;
            base.daemon = loaded.daemon;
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
        assert!(defaults.providers["opencode"].enabled);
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
}
