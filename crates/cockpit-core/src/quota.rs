use crate::{
    adapters::{build_command, resolve_binary},
    config::Config,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaWindowKind {
    FiveHour,
    Weekly,
    Monthly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaStatus {
    Available,
    Partial,
    Unavailable,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub kind: QuotaWindowKind,
    pub label: String,
    pub used_percent: Option<f32>,
    pub used_label: Option<String>,
    pub limit_label: Option<String>,
    pub resets_at: Option<String>,
    pub resets_in: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderQuota {
    pub provider_id: String,
    pub provider_name: String,
    pub status: QuotaStatus,
    pub source: String,
    pub windows: Vec<QuotaWindow>,
    pub checked_at: String,
    pub note: Option<String>,
}

impl QuotaWindow {
    pub fn empty(kind: QuotaWindowKind) -> Self {
        let label = match kind {
            QuotaWindowKind::FiveHour => "5h",
            QuotaWindowKind::Weekly => "Weekly",
            QuotaWindowKind::Monthly => "Monthly",
        };
        Self {
            kind,
            label: label.to_string(),
            used_percent: None,
            used_label: None,
            limit_label: None,
            resets_at: None,
            resets_in: None,
        }
    }
}

pub fn default_windows() -> Vec<QuotaWindow> {
    vec![
        QuotaWindow::empty(QuotaWindowKind::FiveHour),
        QuotaWindow::empty(QuotaWindowKind::Weekly),
        QuotaWindow::empty(QuotaWindowKind::Monthly),
    ]
}

fn now_unix_secs() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    secs.to_string()
}

/// Normalizes a provider's JSON rate-limit / usage payload into 5h, Weekly, and Monthly windows.
/// Recognizes common CLI / HTTP quota shapes (`five_hour`, `5h`, `primary`, `weekly`, `7d`, `secondary`, `monthly`, `30d`).
pub fn parse_quota_json(
    provider_id: &str,
    provider_name: &str,
    source: &str,
    raw: &Value,
) -> ProviderQuota {
    let mut windows = default_windows();
    let mut found_any = false;

    let extract_window = |obj: &Value, target: &mut QuotaWindow| -> bool {
        if !obj.is_object() {
            return false;
        }
        let pct = obj
            .get("used_percent")
            .or_else(|| obj.get("percent_used"))
            .or_else(|| obj.get("utilization"))
            .and_then(|v| v.as_f64())
            .map(|p| {
                if p <= 1.0 && obj.get("utilization").is_some() {
                    (p * 100.0) as f32
                } else {
                    p as f32
                }
            });

        let used_tokens = obj
            .get("total_tokens")
            .or_else(|| obj.get("tokens"))
            .or_else(|| obj.get("used"))
            .and_then(|v| v.as_u64());

        let limit_tokens = obj.get("limit").and_then(|v| v.as_u64());

        let computed_pct = pct.or_else(|| match (used_tokens, limit_tokens) {
            (Some(u), Some(l)) if l > 0 => Some(((u as f64 / l as f64) * 100.0) as f32),
            _ => None,
        });

        let used_label = obj
            .get("used_label")
            .and_then(|v| v.as_str())
            .map(String::from)
            .or_else(|| used_tokens.map(format_compact_count));

        let limit_label = obj
            .get("limit_label")
            .and_then(|v| v.as_str())
            .map(String::from)
            .or_else(|| limit_tokens.map(format_compact_count));

        let resets_at = obj
            .get("resets_at")
            .or_else(|| obj.get("reset_at"))
            .and_then(|v| v.as_str())
            .map(String::from);

        let resets_in = obj
            .get("resets_in")
            .or_else(|| obj.get("reset_in"))
            .and_then(|v| v.as_str())
            .map(String::from);

        if computed_pct.is_some() || used_label.is_some() || resets_in.is_some() {
            target.used_percent = computed_pct.map(|v| v.clamp(0.0, 100.0));
            target.used_label = used_label;
            target.limit_label = limit_label;
            target.resets_at = resets_at;
            target.resets_in = resets_in;
            true
        } else {
            false
        }
    };

    let root = raw.get("rate_limits").or_else(|| raw.get("limits")).unwrap_or(raw);

    if let Some(w) = root
        .get("five_hour")
        .or_else(|| root.get("5h"))
        .or_else(|| root.get("primary"))
    {
        if extract_window(w, &mut windows[0]) {
            found_any = true;
        }
    }
    if let Some(w) = root
        .get("weekly")
        .or_else(|| root.get("7d"))
        .or_else(|| root.get("secondary"))
    {
        if extract_window(w, &mut windows[1]) {
            found_any = true;
        }
    }
    if let Some(w) = root.get("monthly").or_else(|| root.get("30d")) {
        if extract_window(w, &mut windows[2]) {
            found_any = true;
        }
    }

    let populated = windows
        .iter()
        .filter(|w| w.used_percent.is_some() || w.used_label.is_some())
        .count();

    let status = if populated == windows.len() {
        QuotaStatus::Available
    } else if found_any {
        QuotaStatus::Partial
    } else {
        QuotaStatus::Unavailable
    };

    ProviderQuota {
        provider_id: provider_id.to_string(),
        provider_name: provider_name.to_string(),
        status,
        source: source.to_string(),
        windows,
        checked_at: now_unix_secs(),
        note: None,
    }
}

fn format_compact_count(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    }
}

async fn run_cli_json(binary: &Path, args: &[&str], timeout_secs: u64) -> Option<Value> {
    let resolved = resolve_binary(binary)?;
    let owned_args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut cmd = build_command(&resolved, &owned_args);
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());

    let output = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice::<Value>(&output.stdout).ok()
}

/// Probes locally available quota/usage surfaces for all configured providers.
/// Never fabricates percentages: providers without an exposed cap return `Unavailable`.
pub async fn check_all_provider_quotas() -> Vec<ProviderQuota> {
    check_all_provider_quotas_with_config(None).await
}

/// Probes locally available quota/usage surfaces using configured binary paths when available.
pub async fn check_all_provider_quotas_with_config(config: Option<&Config>) -> Vec<ProviderQuota> {
    let checked_at = now_unix_secs();
    let opencode_bin = config
        .and_then(|c| c.providers.get("opencode"))
        .and_then(|p| p.binary.as_deref())
        .unwrap_or_else(|| Path::new("opencode"));

    // Probe opencode stats (1d, 7d, and 30d) if the configured opencode binary is resolvable.
    let opencode_quota = {
        let mut windows = default_windows();
        let mut has_data = false;

        if let Some(day_json) =
            run_cli_json(opencode_bin, &["stats", "--json", "--days", "1"], 3).await
        {
            if let Some(tok) = extract_opencode_tokens(&day_json) {
                windows[0].used_label = Some(format!("{} tok (24h)", format_compact_count(tok)));
                has_data = true;
            }
        }
        if let Some(week_json) =
            run_cli_json(opencode_bin, &["stats", "--json", "--days", "7"], 3).await
        {
            if let Some(tok) = extract_opencode_tokens(&week_json) {
                windows[1].used_label = Some(format!("{} tok", format_compact_count(tok)));
                has_data = true;
            }
        }
        if let Some(month_json) =
            run_cli_json(opencode_bin, &["stats", "--json", "--days", "30"], 3).await
        {
            if let Some(tok) = extract_opencode_tokens(&month_json) {
                windows[2].used_label = Some(format!("{} tok", format_compact_count(tok)));
                has_data = true;
            }
        }

        ProviderQuota {
            provider_id: "opencode".into(),
            provider_name: "opencode Go".into(),
            status: if has_data {
                QuotaStatus::Partial
            } else {
                QuotaStatus::Unavailable
            },
            source: "opencode stats".into(),
            windows,
            checked_at: checked_at.clone(),
            note: if has_data {
                None
            } else {
                Some("No limit header reported".into())
            },
        }
    };

    vec![
        ProviderQuota {
            provider_id: "gemini".into(),
            provider_name: "Gemini".into(),
            status: QuotaStatus::Unavailable,
            source: "agy_acp".into(),
            windows: default_windows(),
            checked_at: checked_at.clone(),
            note: Some("agy does not report quota headroom".into()),
        },
        ProviderQuota {
            provider_id: "codex".into(),
            provider_name: "Codex".into(),
            status: QuotaStatus::Unavailable,
            source: "codex_cli".into(),
            windows: default_windows(),
            checked_at: checked_at.clone(),
            note: Some("Captured from codex rate_limits events".into()),
        },
        opencode_quota,
        ProviderQuota {
            provider_id: "ollama".into(),
            provider_name: "Ollama".into(),
            status: QuotaStatus::Unavailable,
            source: "openai_compat".into(),
            windows: default_windows(),
            checked_at: checked_at.clone(),
            note: Some("No cap on local; cloud limits via HTTP headers".into()),
        },
        ProviderQuota {
            provider_id: "claude".into(),
            provider_name: "Claude".into(),
            status: QuotaStatus::Unavailable,
            source: "claude_cli".into(),
            windows: default_windows(),
            checked_at,
            note: Some("Claude CLI does not expose quota windows locally".into()),
        },
    ]
}

fn extract_opencode_tokens(val: &Value) -> Option<u64> {
    val.get("totalTokens")
        .or_else(|| val.get("total_tokens"))
        .or_else(|| val.get("tokens").and_then(|t| t.get("total")))
        .and_then(|v| v.as_u64())
        .or_else(|| {
            let input = val
                .get("inputTokens")
                .or_else(|| val.get("input_tokens"))
                .and_then(|v| v.as_u64())?;
            let output = val
                .get("outputTokens")
                .or_else(|| val.get("output_tokens"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            Some(input + output)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProviderConfig;
    use serde_json::json;
    use std::path::PathBuf;

    #[tokio::test]
    async fn missing_configured_opencode_binary_returns_unavailable_cleanly() {
        let mut cfg = Config::default();
        cfg.providers.insert(
            "opencode".into(),
            ProviderConfig {
                enabled: true,
                transport: "opencode_cli".into(),
                binary: Some(PathBuf::from("nonexistent-opencode-binary-xyz-999")),
                base_url: None,
                api_key_env: None,
                api_key_file: None,
                auth_source: None,
                default_effort: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                model_catalog: Vec::new(),
                tiers: Default::default(),
            },
        );
        let quotas = check_all_provider_quotas_with_config(Some(&cfg)).await;
        let opencode = quotas
            .iter()
            .find(|q| q.provider_id == "opencode")
            .expect("opencode quota entry");
        assert_eq!(opencode.status, QuotaStatus::Unavailable);
    }

    #[test]
    fn normalizes_five_hour_weekly_and_monthly_windows() {
        let payload = json!({
            "rate_limits": {
                "primary": { "used_percent": 38.5, "resets_in": "2h 15m" },
                "secondary": { "used_percent": 61.0, "resets_in": "4d 3h" },
                "monthly": { "used": 250000, "limit": 1000000 }
            }
        });
        let q = parse_quota_json("codex", "Codex", "codex_cli", &payload);
        assert_eq!(q.status, QuotaStatus::Available);
        assert_eq!(q.windows[0].kind, QuotaWindowKind::FiveHour);
        assert_eq!(q.windows[0].used_percent, Some(38.5));
        assert_eq!(q.windows[0].resets_in.as_deref(), Some("2h 15m"));
        assert_eq!(q.windows[1].used_percent, Some(61.0));
        assert_eq!(q.windows[2].used_percent, Some(25.0));
    }

    #[test]
    fn preserves_unavailable_when_no_limits_exist() {
        let q = parse_quota_json("gemini", "Gemini", "agy_cli", &json!({}));
        assert_eq!(q.status, QuotaStatus::Unavailable);
        assert!(q.windows.iter().all(|w| w.used_percent.is_none()));
    }
}
