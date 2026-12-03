use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
    #[serde(default)]
    pub skill_dirs: Vec<PathBuf>,
}

fn default_enabled() -> bool {
    true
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
    pub model_catalog: Vec<String>,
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
            "opencode" => "opencode Go".into(),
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
    matches!(id, "gemini" | "codex" | "opencode" | "ollama")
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
                billing_mode: Some("subscription".into()),
                ..Default::default()
            },
        );
        providers.insert(
            "opencode".into(),
            ProviderConfig {
                enabled: true,
                transport: "opencode_cli".into(),
                display_name: Some("opencode Go".into()),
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
            skill_dirs: Vec::new(),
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
        let reg = crate::BackendRegistry::from_config(&defaults);
        assert!(reg.get("gemini").is_some());
        assert!(reg.get("codex").is_some());
        assert!(reg.get("opencode").is_some());
        assert!(reg.get("ollama").is_some());
    }
}
