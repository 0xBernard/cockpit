mod cache;
pub use cache::{QuotaCache, Refresh};
use std::sync::atomic::AtomicU64;
mod live;
#[cfg(windows)]
pub use live::local_go_usage;
use crate::{
    adapters::{build_command, resolve_binary},
    config::{Config, ProviderConfig},
    xai_oauth::{self, DEFAULT_XAI_OAUTH_BASE_URL},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillingMode {
    #[default]
    Subscription,
    Payg,
    Local,
}

impl BillingMode {
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw {
            "payg" => Self::Payg,
            "local" => Self::Local,
            _ => Self::Subscription,
        }
    }
}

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
    #[serde(default)]
    pub billing_mode: BillingMode,
    pub status: QuotaStatus,
    pub source: String,
    pub windows: Vec<QuotaWindow>,
    #[serde(default)]
    pub spend_usd: Option<f64>,
    #[serde(default)]
    pub credits_remaining_usd: Option<f64>,
    #[serde(default)]
    pub credits_total_usd: Option<f64>,
    #[serde(default)]
    pub credit_units: Option<String>,
    #[serde(default)]
    pub usage_usd_24h: Option<f64>,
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
            .or_else(|| obj.get("usedPercent"))
            .or_else(|| obj.get("percent"))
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

        let pct = pct
            .or_else(|| {
                obj["remaining_fraction"]
                    .as_f64()
                    .map(|v| ((1.0 - v) * 100.0) as f32)
            })
            .or_else(|| {
                obj["remaining_percent"]
                    .as_f64()
                    .map(|v| (100.0 - v) as f32)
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
            .or_else(|| used_tokens.map(format_compact_count))
            .or_else(|| obj["remaining_count"].as_u64().map(|n| format!("{n} left")));

        let limit_label = obj
            .get("limit_label")
            .and_then(|v| v.as_str())
            .map(String::from)
            .or_else(|| limit_tokens.map(format_compact_count));

        let resets_at = obj
            .get("resets_at")
            .or_else(|| obj.get("reset_at"))
            .or_else(|| obj.get("resetsAt"))
            .or_else(|| obj.get("reset_time"))
            .and_then(|v| {
                v.as_str()
                    .map(String::from)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            });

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

    let root = raw
        .get("rate_limits")
        .or_else(|| raw.get("rateLimits"))
        .or_else(|| raw.get("limits"))
        .unwrap_or(raw);

    if let Some(w) = root
        .get("five_hour")
        .or_else(|| root.get("5h"))
        .or_else(|| root.get("rolling"))
        .or_else(|| root.get("session"))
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
        billing_mode: BillingMode::Subscription,
        status,
        source: source.to_string(),
        windows,
        spend_usd: None,
        credits_remaining_usd: None,
        credits_total_usd: None,
        credit_units: None,
        usage_usd_24h: None,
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
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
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

fn read_provider_api_key(cfg: &ProviderConfig) -> Option<String> {
    if let Some(file_path) = cfg
        .api_key_file
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let path = PathBuf::from(file_path);
        if path.is_absolute() {
            if let Ok(raw) = std::fs::read_to_string(path) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    if let Some(env_name) = cfg
        .api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(raw) = std::env::var(env_name) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Parses OpenRouter `/api/v1/credits` response `{ data: { total_credits, total_usage } }`.
pub fn parse_openrouter_credits_json(raw: &Value) -> Option<(f64, f64, f64)> {
    let data = raw.get("data").unwrap_or(raw);
    let total_credits = data.get("total_credits").and_then(|v| v.as_f64())?;
    let total_usage = data
        .get("total_usage")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let remaining = (total_credits - total_usage).max(0.0);
    Some((total_usage, remaining, total_credits))
}

async fn probe_openrouter_credits(
    base_url: &str,
    api_key: &str,
    retry: &AtomicU64,
) -> Option<(f64, f64, f64)> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let url = format!("{}/credits", base_url.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {api_key}"))
        .send()
        .await
        .ok()?;
    cache::retry_after(
        resp.status(),
        resp.headers()
            .get("retry-after")
            .and_then(|h| h.to_str().ok()),
        retry,
    );
    if !resp.status().is_success() {
        return None;
    }
    let json = resp.json::<Value>().await.ok()?;
    parse_openrouter_credits_json(&json)
}

/// Probes locally available quota/usage surfaces for all configured providers.
/// Never fabricates percentages: providers without an exposed cap return `Unavailable`.
pub async fn check_all_provider_quotas() -> Vec<ProviderQuota> {
    check_all_provider_quotas_with_config(None).await
}

/// Probes locally available quota/usage surfaces using configured binary paths when available.
pub async fn check_all_provider_quotas_with_config(config: Option<&Config>) -> Vec<ProviderQuota> {
    match config {
        Some(cfg) => check_all_provider_quotas_for_config(cfg).await,
        None => check_all_provider_quotas_for_config(&Config::default_providers()).await,
    }
}

/// Probes quota limits (subscriptions) and live credit balances (PAYG API keys) for all providers in `config`.
pub async fn check_all_provider_quotas_for_config(config: &Config) -> Vec<ProviderQuota> {
    QuotaCache::default().refresh(config, Refresh::Manual).await
}
fn ordered_ids(config: &Config) -> Vec<&String> {
    // Keep well-known built-in providers in a stable order first, then any custom providers alphabetically.
    let mut ordered_ids: Vec<&String> = Vec::with_capacity(config.providers.len());
    for builtin in ["gemini", "codex", "opencode", "ollama"] {
        if let Some((k, _)) = config.providers.get_key_value(builtin) {
            ordered_ids.push(k);
        }
    }
    for k in config.providers.keys() {
        if !matches!(k.as_str(), "gemini" | "codex" | "opencode" | "ollama") {
            ordered_ids.push(k);
        }
    }

    ordered_ids.retain(|id| {
        let cfg = &config.providers[*id];
        cfg.enabled && crate::model_policy::validate_provider(id, cfg).is_ok()
    });
    ordered_ids
}
async fn probe(id: &str, pcfg: &ProviderConfig, retry: &AtomicU64) -> ProviderQuota {
    let provider_name = pcfg.display_label(id);
    let billing_mode = BillingMode::from_str_lossy(pcfg.resolved_billing_mode());
    let mut quota = parse_quota_json(id, &provider_name, &pcfg.transport, &Value::Null);
    quota.billing_mode = billing_mode;
    if pcfg.transport == "grok_oauth" {
        let mut weekly = QuotaWindow::empty(QuotaWindowKind::Weekly);
        match grok_weekly_usage(pcfg).await {
            Ok(percent) => {
                weekly.used_percent = Some(percent);
                weekly.used_label = Some(format!("{percent:.1}% of weekly pool used"));
                quota.status = QuotaStatus::Partial;
                quota.note = Some("Weekly pool shared across Grok and Grok Build".into());
            }
            Err(note) => quota.note = Some(note.into()),
        }
        quota.windows = vec![weekly];
        return quota;
    }
    if pcfg.transport == "grok_api" {
        if let Some(balance) = pcfg.credits_balance_usd {
            quota.status = QuotaStatus::Partial;
            quota.credits_remaining_usd = Some(balance);
            quota.credits_total_usd = Some(balance);
        }
        quota.note = Some("Metered API credits; manage billing in console.x.ai".into());
        return quota;
    }
    if live::probe(&mut quota, pcfg, retry).await {
        return quota;
    }
    if billing_mode == BillingMode::Payg {
        // Live-probe OpenRouter credits if base_url points to openrouter.ai and a key is available.
        let mut spend_usd = None;
        let mut credits_remaining_usd = pcfg.credits_balance_usd;
        let mut credits_total_usd = pcfg.credits_balance_usd;
        let mut status = if pcfg.credits_balance_usd.is_some() {
            QuotaStatus::Partial
        } else {
            QuotaStatus::Unavailable
        };
        let mut source = "payg".to_string();
        let mut note =
            Some("Spend tracked locally; set credit balance or use live billing API".into());

        if let Some(base_url) = pcfg.base_url.as_deref() {
            if base_url.trim_end_matches('/') == "https://openrouter.ai/api/v1" {
                if let Some(key) = read_provider_api_key(pcfg) {
                    if let Some((spent, rem, total)) =
                        probe_openrouter_credits(base_url, &key, retry).await
                    {
                        spend_usd = Some(spent);
                        credits_remaining_usd = Some(rem);
                        credits_total_usd = Some(total);
                        status = QuotaStatus::Available;
                        source = "openrouter credits".into();
                        note = None;
                    }
                }
            }
        }

        return ProviderQuota {
            status,
            source,
            spend_usd,
            credits_remaining_usd,
            credits_total_usd,
            note,
            ..quota
        };
    }
    quota.note = Some(
        match billing_mode {
            BillingMode::Local => "Local inference has no cloud limits.",
            _ => "No account limits reported.",
        }
        .into(),
    );
    quota
}

async fn grok_weekly_usage(config: &ProviderConfig) -> Result<f32, &'static str> {
    let client = xai_oauth::http_client();
    let token = xai_oauth::ensure_fresh_token(
        &client,
        &xai_oauth::issuer_from_env(),
        &xai_oauth::token_path_for(config),
        false,
    )
    .await
    .map_err(|_| "Sign in with Grok OAuth to read weekly pool usage")?;
    let base = config
        .base_url
        .as_deref()
        .unwrap_or(DEFAULT_XAI_OAUTH_BASE_URL)
        .trim_end_matches('/');
    let mut headers = xai_oauth::oauth_headers(base, &token.access_token)
        .map_err(|_| "Invalid Grok OAuth billing endpoint configuration")?;
    headers.insert(
        "x-xai-token-auth",
        reqwest::header::HeaderValue::from_static("xai-grok-cli"),
    );
    let response = client
        .get(format!("{base}/billing"))
        .query(&[("format", "credits")])
        .headers(headers)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| "Weekly pool quota endpoint unavailable; see grok.com/dashboard")?;
    let body: Value = response
        .json()
        .await
        .map_err(|_| "Could not read weekly pool quota; see grok.com/dashboard")?;
    grok_weekly_percent(&body)
        .ok_or("Weekly pool quota response has no usage percentage; see grok.com/dashboard")
}

fn grok_weekly_percent(body: &Value) -> Option<f32> {
    [
        &body["config"]["creditUsagePercent"],
        &body["creditUsagePercent"],
    ]
    .into_iter()
    .find_map(|value| {
        value
            .as_f64()
            .or_else(|| value.as_str()?.trim().parse().ok())
            .filter(|percent| percent.is_finite())
    })
    .map(|percent| percent.clamp(0.0, 100.0) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProviderConfig;
    use serde_json::json;
    use std::path::PathBuf;

    #[test]
    fn grok_weekly_usage_accepts_numeric_and_string_percentages() {
        assert_eq!(
            grok_weekly_percent(&json!({"config": {"creditUsagePercent": 42.5}})),
            Some(42.5)
        );
        assert_eq!(
            grok_weekly_percent(&json!({"creditUsagePercent": "37"})),
            Some(37.0)
        );
        assert_eq!(grok_weekly_percent(&json!({"creditUsagePercent": "NaN"})), None);
        assert_eq!(grok_weekly_percent(&Value::Null), None);
    }

    #[tokio::test]
    async fn grok_quota_reports_unavailable_without_credentials() {
        let missing = std::env::temp_dir()
            .join(crate::store::new_id())
            .join("grok_oauth.json");
        let mut config = Config::default_providers();
        config.providers.get_mut("grok").unwrap().auth_source =
            Some(missing.to_string_lossy().into_owned());
        let retry = AtomicU64::new(0);
        let oauth = probe("grok", &config.providers["grok"], &retry).await;
        assert_eq!(oauth.status, QuotaStatus::Unavailable);
        assert_eq!(oauth.billing_mode, BillingMode::Subscription);
        assert_eq!(oauth.windows, [QuotaWindow::empty(QuotaWindowKind::Weekly)]);
        assert_eq!(
            oauth.note.as_deref(),
            Some("Sign in with Grok OAuth to read weekly pool usage")
        );
        let api = probe("grok_api", &config.providers["grok_api"], &retry).await;
        assert_eq!(api.status, QuotaStatus::Unavailable);
        assert_eq!(api.billing_mode, BillingMode::Payg);
        assert_eq!(
            api.note.as_deref(),
            Some("Metered API credits; manage billing in console.x.ai")
        );
    }

    #[tokio::test]
    async fn missing_configured_opencode_binary_returns_unavailable_cleanly() {
        let mut cfg = Config::default();
        cfg.providers.insert(
            "opencode".into(),
            ProviderConfig {
                enabled: true,
                transport: "opencode_cli".into(),
                binary: Some(PathBuf::from("nonexistent-opencode-binary-xyz-999")),
                ..Default::default()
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

    #[test]
    fn parses_openrouter_credits_payload() {
        let payload = json!({
            "data": {
                "total_credits": 25.0,
                "total_usage": 3.75
            }
        });
        let (spent, rem, total) = parse_openrouter_credits_json(&payload).unwrap();
        assert!((spent - 3.75).abs() < 1e-6);
        assert!((rem - 21.25).abs() < 1e-6);
        assert!((total - 25.0).abs() < 1e-6);
    }
}
