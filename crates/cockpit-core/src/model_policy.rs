//! Selection policy for provider and model identifiers. Never apply this to
//! message contents, historical usage, filenames in a workspace, or prompts.
use crate::{config::ProviderConfig, ModelSpec};
use std::path::Path;

const RETIRED: &str =
    "model_policy: this provider or model has been retired. Choose a supported provider and model.";
const EXPLICIT: &str = "model_policy: choose an explicit provider and model.";

fn retired_identifier(value: &str) -> bool {
    // Test every namespace component, including family/version combinations
    // such as us.anthropic.claude-… and provider/sonnet4-high.
    let lower = value.to_ascii_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| {
            matches!(
                part,
                "claudecli"
                    | "claudecode"
                    | "claudework"
                    | "claudepersonal"
                    | "personalclaude"
                    | "workclaude"
                    | "anthropicclaude"
                    | "anthropiccli"
            ) || ["claude", "anthropic", "opus", "sonnet", "haiku", "fable"]
                .iter()
                .any(|prefix| {
                    part.strip_prefix(prefix).is_some_and(|suffix| {
                        suffix.is_empty() || suffix.as_bytes()[0].is_ascii_digit()
                    })
                })
        })
}

pub fn retired_provider(id: &str) -> bool {
    retired_identifier(id)
}

pub fn retired_model(id: &str) -> bool {
    retired_identifier(id)
}

/// For partially resolved choices, such as workflow pins before tier resolution.
pub fn validate_selection(provider: &str, model: &str) -> Result<(), String> {
    if retired_provider(provider) || retired_model(model) {
        return Err(RETIRED.into());
    }
    Ok(())
}

/// For resolved requests. Never let a CLI or remote session choose its own model.
pub fn validate_explicit_selection(provider: &str, model: &str) -> Result<(), String> {
    validate_selection(provider, model)?;
    let model = model.trim();
    let leaf = model.rsplit('/').next().unwrap_or_default().trim();
    if provider.trim().is_empty()
        || leaf.is_empty()
        || model.starts_with('-')
        || leaf.eq_ignore_ascii_case("default")
        || leaf.eq_ignore_ascii_case("auto")
    {
        return Err(EXPLICIT.into());
    }
    Ok(())
}

pub fn allowed_model(spec: &ModelSpec) -> bool {
    validate_explicit_selection(&spec.provider_id.0, &spec.model_id).is_ok()
        && !retired_model(&spec.display_name)
}

/// An opaque model ID may have a recognizable display label. Remember
/// disallowed aliases across catalog outages and provider edits. Only adapters
/// registered under the same provider ID share these observations.
#[derive(Clone, Default)]
pub(crate) struct RetiredAliases(
    std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
);

impl RetiredAliases {
    pub(crate) fn observe(&self, id: &str, label: &str) {
        if retired_model(label) && !retired_model(id) {
            self.0
                .lock()
                .unwrap()
                .insert(id.trim().to_ascii_lowercase());
        }
    }

    pub(crate) fn validate(&self, provider: &str, model: &str) -> Result<(), String> {
        validate_explicit_selection(provider, model)?;
        if self
            .0
            .lock()
            .unwrap()
            .contains(&model.trim().to_ascii_lowercase())
        {
            return Err(RETIRED.into());
        }
        Ok(())
    }

    pub(crate) fn filter(&self, mut models: Vec<ModelSpec>) -> Vec<ModelSpec> {
        for model in &models {
            self.observe(&model.model_id, &model.display_name);
        }
        models.retain(|m| self.validate(&m.provider_id.0, &m.model_id).is_ok());
        models
    }
}

fn retired_executable_name(path: &Path) -> bool {
    // Check both platforms' spellings when reading a portable config. Check
    // known install directories too, since native releases use version filenames.
    let path = path.to_string_lossy();
    let mut parts = path.rsplit(['/', '\\']);
    parts.next().is_some_and(retired_provider)
        || parts.any(|dir| {
            matches!(
                dir.to_ascii_lowercase().as_str(),
                ".claude" | "claude" | "claude-code" | "@anthropic-ai"
            )
        })
}

pub(crate) fn retired_binary(path: &Path) -> bool {
    retired_executable_name(path)
        || (path.components().count() > 1
            && path
                .canonicalize()
                .is_ok_and(|p| retired_executable_name(&p)))
}

pub(crate) fn validate_endpoint(provider: &str, url: Option<&str>) -> Result<(), String> {
    if retired_provider(provider)
        || url.is_some_and(|u| {
            retired_provider(u)
                || reqwest::Url::parse(u)
                    .ok()
                    .is_some_and(|url| url.host_str().is_some_and(retired_provider))
        })
    {
        return Err(RETIRED.into());
    }
    Ok(())
}

/// Validate a whole provider entry before registration or committing a patch.
/// Errors deliberately omit binary paths and URLs, which may contain secrets.
pub fn validate_provider(id: &str, config: &ProviderConfig) -> Result<(), String> {
    validate_endpoint(id, config.base_url.as_deref())?;
    if retired_provider(&config.transport)
        || config.display_name.as_deref().is_some_and(retired_provider)
        || config.binary.as_deref().is_some_and(retired_binary)
    {
        return Err(RETIRED.into());
    }
    for model in config.model_catalog.iter().map(String::as_str).chain(
        ["heavy", "medium", "light"]
            .into_iter()
            .filter_map(|tier| config.tiers.resolve(tier)),
    ) {
        validate_explicit_selection(id, model)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_qualified_routes_and_aliases_without_substring_matching() {
        for name in [
            "claude_cli",
            "Claude-Work",
            "personal_claude",
            "claudeCode",
            "bedrock/us.anthropic.model",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "opencode-go/claude-haiku-5-5",
            "openrouter/vendor/FABLE:high",
            "SONNET4",
            "Opus 4.8 (Thinking)",
            "Haiku",
            "github-copilot/claude-3.5-sonnet",
        ] {
            assert!(validate_selection(name, "gpt").is_err(), "{name}");
            assert!(validate_selection("gemini", name).is_err(), "{name}");
        }
        for name in [
            "octopus",
            "fabled",
            "gemini-4-neon-high",
            "openai/gpt-6.3-astra",
        ] {
            assert!(validate_explicit_selection("opencode", name).is_ok());
        }
        for unresolved in ["", "  ", "Default", "openrouter/auto", "--help"] {
            assert!(validate_explicit_selection("gemini", unresolved).is_err());
        }
        assert!(validate_selection("", "").is_ok());
    }

    #[test]
    fn checks_provider_identity_endpoint_binary_catalog_and_tiers() {
        let cfg = ProviderConfig {
            transport: "openai_compat".into(),
            ..Default::default()
        };
        for bad in [
            ProviderConfig {
                binary: Some(r"C:\Tools\Claude.EXE".into()),
                ..cfg.clone()
            },
            ProviderConfig {
                binary: Some("/opt/.claude/local/cli".into()),
                ..cfg.clone()
            },
            ProviderConfig {
                display_name: Some("Claude Code".into()),
                ..cfg.clone()
            },
            ProviderConfig {
                transport: "claude_cli".into(),
                ..cfg.clone()
            },
            ProviderConfig {
                base_url: Some("https://api.anthropic.com/v1".into()),
                ..cfg.clone()
            },
            ProviderConfig {
                model_catalog: vec!["ok".into(), "anthropic/alias".into()],
                ..cfg.clone()
            },
            ProviderConfig {
                tiers: crate::config::ModelTiersConfig {
                    medium: Some("haiku".into()),
                    ..Default::default()
                },
                ..cfg.clone()
            },
        ] {
            assert!(validate_provider("renamed", &bad).is_err());
            assert!(crate::adapters::build_backend_for_config("renamed", &bad).is_none());
        }
    }
}
