use serde::Deserialize;
use std::{collections::BTreeMap, path::{Path, PathBuf}};

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct ProviderConfig {
    pub transport: String,
    pub binary: Option<PathBuf>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub auth_source: Option<String>,
    pub default_effort: Option<String>,
    #[serde(default)]
    pub model_catalog: Vec<String>,
}
impl Config {
    /// Resolves the architecture's path without reading the environment or disk.
    pub fn default_path(home: impl AsRef<Path>) -> PathBuf {
        home.as_ref().join(".config/cockpit/config.toml")
    }
    /// Explicit opt-in disk access; callers decide when to load user configuration.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_logical_provider_transport_without_secrets() {
        let config: Config = toml::from_str("[providers.gemini]\ntransport = 'agy_cli'\nbinary = 'agy'\ndefault_effort = 'high'\n").unwrap();
        assert_eq!(config.providers["gemini"].transport, "agy_cli");
        assert_eq!(Config::default_path("home"), PathBuf::from("home/.config/cockpit/config.toml"));
    }
}
