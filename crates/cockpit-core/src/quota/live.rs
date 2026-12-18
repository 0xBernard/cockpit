//! Read-only account probes. Never include provider responses or CLI stderr in UI errors.
use super::*;
use serde_json::json;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|v| v.is_finite())
}

fn windows(raw: &Value) -> Vec<QuotaWindow> {
    parse_quota_json("", "", "", raw).windows
}

fn group(q: &mut ProviderQuota, label: &str, mut rows: Vec<QuotaWindow>) {
    let first = !q.windows.iter().any(populated);
    if !first {
        rows.retain(populated);
    }
    for row in &mut rows {
        if !label.is_empty() {
            row.label = format!(
                "{} · {}",
                label.chars().take(50).collect::<String>(),
                row.label
            );
        }
    }
    if first {
        q.windows = rows;
    } else {
        q.windows.extend(rows);
    }
}

fn populated(w: &QuotaWindow) -> bool {
    w.used_percent.is_some() || w.used_label.is_some()
}

fn agy(q: &mut ProviderQuota, raw: &Value) {
    let data = raw.pointer("/command/data").unwrap_or(raw);
    if let Some(groups) = data["groups"].as_array() {
        for g in groups {
            let mut by_period = json!({});
            for b in g["buckets"].as_array().into_iter().flatten() {
                if let Some(period) = b["window"].as_str() {
                    by_period[period] = b.clone();
                }
            }
            group(q, g["name"].as_str().unwrap_or(""), windows(&by_period));
        }
    } else {
        q.windows = windows(data);
    }
    q.credit_units = number(&data["credits"]["balance"])
        .or_else(|| number(&data["credits_remaining"]))
        .map(|v| v.to_string());
    q.credits_remaining_usd = number(&data["credits_remaining_usd"]);
}

fn codex_windows(value: &Value) -> Vec<QuotaWindow> {
    let mut rows = windows(value);
    for (idx, key) in ["primary", "secondary"].iter().enumerate() {
        if let Some(minutes) = value[*key]["windowDurationMins"].as_u64() {
            rows[idx].label = match minutes {
                10080 => "Weekly".into(),
                1440 => "Daily".into(),
                n if n > 0 && n % 60 == 0 => format!("{}h", n / 60),
                n => format!("{n} min"),
            };
        }
    }
    rows
}

fn codex(q: &mut ProviderQuota, raw: &Value) {
    let main = raw
        .get("rateLimits")
        .or_else(|| raw.get("rate_limits"))
        .unwrap_or(raw);
    let credits = &main["credits"];
    q.credit_units = if credits["unlimited"] == true {
        Some("Unlimited".into())
    } else {
        number(&credits["balance"]).map(|v| v.to_string())
    };
    q.credits_remaining_usd = number(&credits["balance_usd"]);
    let label = main["limitName"].as_str().unwrap_or("");
    group(q, label, codex_windows(main));
    if let Some(limits) = raw["rateLimitsByLimitId"].as_object() {
        for (id, other) in limits {
            if id == main["limitId"].as_str().unwrap_or("codex") || other == main {
                continue;
            }
            group(
                q,
                other["limitName"].as_str().unwrap_or(id),
                codex_windows(other),
            );
        }
    }
    if raw["ordinaryUsageAllowed"] == false {
        q.note = Some("Included usage is currently blocked.".into());
    }
}

fn ollama(q: &mut ProviderQuota, balance: &Value, usage: &Value) {
    let included = &balance["included"];
    q.windows = windows(included);
    if included.get("session").is_some() {
        q.windows[0].label = "Session".into();
    }
    if let (Some(left), Some(total)) = (
        number(&included["balance_usd"]),
        number(&included["allowance_usd"]),
    ) {
        if total > 0.0 {
            let month = &mut q.windows[2];
            month.used_percent = Some(((1.0 - left / total) * 100.0).clamp(0.0, 100.0) as f32);
            month.used_label = Some(format!("${:.2}", (total - left).max(0.0)));
            month.limit_label = Some(format!("${:.2}", total));
            month.resets_at = included["period"]["until"].as_str().map(String::from);
        }
    }
    q.credits_remaining_usd = number(&balance["purchased"]["balance_usd"]);
    q.usage_usd_24h = number(&usage["totals"]["usage_usd"]);
}

fn opencode(q: &mut ProviderQuota, raw: &Value, billing: &Value) {
    let raw = raw.get("data").unwrap_or(raw);
    let report = raw.get("go").or_else(|| raw.get("usage")).unwrap_or(raw);
    q.windows = windows(report);

    for (idx, budget) in raw["budgets"].as_array().into_iter().flatten().enumerate() {
        if let (Some(spent), Some(limit)) = (number(&budget["spent"]), number(&budget["limit"])) {
            let mut row = default_windows().remove(2);
            row.label = format!("Monthly budget {}", idx + 1);
            row.used_label = Some(format!("${spent:.2}"));
            row.limit_label = Some(format!("${limit:.2}"));
            if limit > 0.0 {
                row.used_percent = Some((100.0 * spent / limit).clamp(0.0, 100.0) as f32);
            }
            row.resets_at = budget["resetsAt"].as_u64().map(|v| v.to_string());
            q.windows.push(row);
        }
    }
    if billing["billingMode"] == "prepaid" && billing["mode"] == "pay-as-you-go" {
        q.credits_remaining_usd = number(&billing["balanceMicroCents"]).map(|v| v / 100_000_000.0);
    }
}

// The documented Codex app-server protocol does not require reading auth.json.
// An unknown bare 'codex usage' could be treated as an actual user prompt.
async fn codex_read(binary: &Path) -> Option<Value> {
    let mut cmd = build_command(&resolve_binary(binary)?, &["app-server".into()]);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let mut output = BufReader::new(child.stdout.take()?).lines();
    let init = json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"cockpit","version":"0.1.0"}}});
    input.write_all(format!("{init}\n").as_bytes()).await.ok()?;
    for _ in 0..64 {
        let line = output.next_line().await.ok()??;
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Use a native account snapshot when it arrives on the short-lived
        // connection. Never keep a separate Codex process alive while idle.
        if msg["method"] == "account/rateLimits/updated" {
            let rate = &msg["params"]["rateLimits"];
            if rate["limitId"].as_str().unwrap_or("codex") == "codex"
                && (rate["primary"].is_object() || rate["secondary"].is_object())
            {
                return Some(msg["params"].clone());
            }
        }
        if msg.get("error").is_some() {
            return None;
        }
        if msg["id"] == 1 {
            let ack = json!({"method":"initialized"});
            let request = json!({"id":2,"method":"account/rateLimits/read","params":{}});
            input
                .write_all(format!("{ack}\n{request}\n").as_bytes())
                .await
                .ok()?;
        } else if msg["id"] == 2 {
            drop(input);
            let _ = tokio::time::timeout(Duration::from_millis(350), child.wait()).await;
            return msg.get("result").cloned();
        }
    }
    None
}

async fn request_json(
    client: &reqwest::Client,
    url: &'static str,
    key: &str,
    retry: &AtomicU64,
) -> Result<Value, u16> {
    let resp = client
        .get(url)
        .bearer_auth(key)
        .send()
        .await
        .map_err(|_| 0u16)?;
    cache::retry_after(
        resp.status(),
        resp.headers()
            .get("retry-after")
            .and_then(|h| h.to_str().ok()),
        retry,
    );
    if !resp.status().is_success() {
        return Err(resp.status().as_u16());
    }
    resp.json().await.map_err(|_| 200)
}

async fn get(client: &reqwest::Client, url: &'static str, key: &str, retry: &AtomicU64) -> Value {
    request_json(client, url, key, retry)
        .await
        .unwrap_or_default()
}

fn go_report(q: &mut ProviderQuota, response: Result<Value, u16>) {
    q.source = "OpenCode Go API".into();
    let note = match response {
        Ok(raw) => {
            opencode(q, &raw, &Value::Null);
            if q.windows.iter().any(populated) {
                return;
            }
            "OpenCode returned no Go usage meters."
        }
        Err(401) => "OpenCode rejected the key. Reconnect OpenCode Go API in Providers.",
        Err(403) => "This key has no Go access. Check its workspace and Go subscription.",
        Err(429) => "OpenCode rate limited the usage request. Retry later.",
        Err(0) => "Could not reach OpenCode. Check the connection and retry.",
        Err(200) => "OpenCode returned an invalid usage response.",
        Err(_) => "OpenCode usage is temporarily unavailable. Retry later.",
    };
    q.note = Some(note.into());
}

async fn go_usage(client: &reqwest::Client, key: &str, retry: &AtomicU64, q: &mut ProviderQuota) {
    // Subscription meters need only the Go key. Console billing is separately permissioned.
    go_report(
        q,
        request_json(
            client,
            "https://opencode.ai/inference/go/v1/usage",
            key,
            retry,
        )
        .await,
    );
}

async fn cloud_read(q: &mut ProviderQuota, config: &ProviderConfig, retry: &AtomicU64) {
    let id = &q.provider_id;
    let url = config.base_url.as_deref().map(|u| u.trim_end_matches('/'));
    let key = read_provider_api_key(config);
    #[cfg(windows)]
    let key = if config.api_key_file.is_none() && config.api_key_env.is_none() {
        crate::adapters::cloud::Cloud::bound(id, url).and_then(|p| p.read().ok())
    } else {
        key
    };
    let Some(key) = key else {
        if id == "opencode-go" {
            q.note = Some("Connect your Go key in Providers → OpenCode Go API.".into());
        }
        return;
    };
    let Ok(client) = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return;
    };
    match (id.as_str(), url) {
        ("ollama-cloud", Some("https://ollama.com/v1")) => {
            let (balance, usage) = tokio::join!(
                get(&client, "https://ollama.com/api/balance", &key, retry),
                get(
                    &client,
                    "https://ollama.com/api/usage?range=24h",
                    &key,
                    retry
                )
            );
            q.source = "Ollama Cloud".into();
            ollama(q, &balance, &usage);
        }
        ("opencode-go", Some("https://opencode.ai/inference/go/v1")) => {
            go_usage(&client, &key, retry, q).await;
        }
        _ => (),
    }
}

pub(super) async fn probe(
    q: &mut ProviderQuota,
    config: &ProviderConfig,
    retry: &AtomicU64,
) -> bool {
    let bin = |name| config.binary.as_deref().unwrap_or_else(|| Path::new(name));
    match config.transport.as_str() {
        "agy_cli" | "agy_acp" => {
            q.source = "agy usage".into();
            if let Err(message) = crate::adapters::antigravity::LIMIT.check() {
                q.note = Some(message.into());
                finish(q);
                return true;
            }
            if let Some(raw) = run_cli_json(bin("agy"), &["usage", "--json"], 6).await {
                agy(q, &raw);
            }
        }
        "chatgpt_plan" => {
            // Direct OAuth grants inference. Codex may be signed into another workspace.
            q.source = "ChatGPT plan".into();
            q.note = Some("Review plan and app limits in ChatGPT settings.".into());
        }
        "codex_cli" => {
            q.source = "Codex account".into();
            if let Ok(Some(raw)) =
                tokio::time::timeout(Duration::from_secs(7), codex_read(bin("codex"))).await
            {
                codex(q, &raw);
            }
        }
        "opencode_cli" => {
            q.source = "OpenCode CLI".into();
            if let Some(raw) =
                run_cli_json(bin("opencode"), &["api", "experimental.usage.limits"], 6).await
            {
                opencode(q, &raw, &raw["billing"]);
            }
            if !q.windows.iter().any(populated) && q.credits_remaining_usd.is_none() {
                q.note = Some(
                    "No CLI limits reported. Go API keys use the separate OpenCode Go API profile."
                        .into(),
                );
            }
        }
        "openai_compat" if matches!(q.provider_id.as_str(), "ollama-cloud" | "opencode-go") => {
            cloud_read(q, config, retry).await
        }
        _ => return false,
    }
    finish(q);
    true
}

fn finish(q: &mut ProviderQuota) {
    let count = q.windows.iter().filter(|w| populated(w)).count();
    q.status = if count >= 2 {
        QuotaStatus::Available
    } else if count > 0
        || q.credit_units.is_some()
        || q.credits_remaining_usd.is_some()
        || q.usage_usd_24h.is_some()
    {
        QuotaStatus::Partial
    } else {
        q.note.get_or_insert_with(|| {
            "Account usage unavailable. Check sign-in and permissions.".into()
        });
        QuotaStatus::Unavailable
    };
}

// Explicit local desktop lookup without activating a provider or migrating its key.
#[cfg(windows)]
pub async fn local_go_usage(home: &Path) -> Result<ProviderQuota, &'static str> {
    let cloud = crate::adapters::cloud::Cloud::Go;
    let key = cloud.read().or_else(|_| cloud.legacy_go_key(home))?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| "Could not start the usage check.")?;
    let mut q = parse_quota_json(cloud.id(), cloud.label(), "openai_compat", &Value::Null);
    go_usage(&client, &key, &AtomicU64::new(0), &mut q).await;
    finish(&mut q);
    Ok(q)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> ProviderQuota {
        parse_quota_json("test", "test", "test", &Value::Null)
    }

    #[test]
    fn agy_groups_keep_zero_exhaustion_and_resets() {
        let mut q = empty();
        agy(
            &mut q,
            &json!({"command":{"data":{"groups":[
                {"name":"Gemini","buckets":[{"window":"5h","remaining_fraction":1.0},{"window":"weekly","remaining_fraction":0.86,"reset_time":"2026-09-17T18:40:27Z"}]},
                {"name":"Other","buckets":[{"window":"5h","remaining_fraction":0}]}
            ]}}}),
        );
        assert_eq!(q.windows[0].used_percent, Some(0.));
        assert_eq!(q.windows[1].used_percent, Some(14.));
        assert_eq!(
            q.windows[1].resets_at.as_deref(),
            Some("2026-09-17T18:40:27Z")
        );
        assert!(q.windows[3].label.starts_with("Other"));
        assert_eq!(q.windows[3].used_percent, Some(100.));
    }

    #[test]
    fn codex_units_are_not_dollars() {
        let mut q = empty();
        codex(
            &mut q,
            &json!({"rateLimits":{"primary":{"usedPercent":4,"windowDurationMins":10080,"resetsAt":1780000000},"credits":{"balance":"0"}}}),
        );
        assert_eq!(q.credit_units.as_deref(), Some("0"));
        assert_eq!(q.credits_remaining_usd, None);
        assert_eq!(q.windows[0].label, "Weekly");
        assert_eq!(q.windows[0].resets_at.as_deref(), Some("1780000000"));
    }

    #[tokio::test]
    async fn direct_chatgpt_never_borrows_codex_limits() {
        let config = ProviderConfig {
            transport: "chatgpt_plan".into(),
            ..Default::default()
        };
        let mut q = empty();
        assert!(probe(&mut q, &config, &AtomicU64::new(0)).await);
        assert_eq!(q.source, "ChatGPT plan");
        assert!(!q.windows.iter().any(populated));
        assert!(q.note.unwrap().contains("ChatGPT settings"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_read_uses_account_rpc() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let bin = std::env::temp_dir().join(format!("fake-codex-{}", uuid::Uuid::now_v7()));
        fs::write(&bin,r#"#!/bin/sh
test "$1" = app-server || exit 1
read -r init
case "$init" in *initialize*) ;; *) exit 1;; esac
echo '{"id":1,"result":{}}'
read -r ack
read -r req
case "$ack $req" in *initialized*account/rateLimits/read*) echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":37}}}}';; esac
"#).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(3), codex_read(&bin)).await;
        fs::remove_file(bin).unwrap();
        assert_eq!(
            result.unwrap().unwrap()["rateLimits"]["primary"]["usedPercent"],
            37
        );
    }

    #[test]
    fn ollama_separates_included_prepaid_and_recent_usage() {
        let mut q = empty();
        ollama(
            &mut q,
            &json!({"included":{"balance_usd":"15","allowance_usd":20,"session":{"remaining_percent":70}},"purchased":{"balance_usd":0}}),
            &json!({"totals":{"usage_usd":"0.42"}}),
        );
        assert_eq!(q.windows[0].used_percent, Some(30.));
        assert_eq!(q.windows[2].used_percent, Some(25.));
        assert_eq!(q.windows[2].used_label.as_deref(), Some("$5.00"));
        assert_eq!(q.credits_remaining_usd, Some(0.));
        assert_eq!(q.usage_usd_24h, Some(0.42));
    }

    #[test]
    fn go_usage_includes_zero_exhaustion_and_iso_resets() {
        let mut q = empty();
        go_report(
            &mut q,
            Ok(json!({"usage":{
                "rolling":{"status":"ok","percent":0,"resetsAt":"2026-12-17T02:00:00Z"},
                "weekly":{"status":"rate-limited","percent":100},
                "monthly":{"status":"ok","percent":1}
            }})),
        );
        finish(&mut q);
        assert!(matches!(q.status, QuotaStatus::Available));
        assert_eq!(q.windows[0].label, "5h");
        assert_eq!(
            q.windows[0].resets_at.as_deref(),
            Some("2026-12-17T02:00:00Z")
        );
        assert_eq!(
            q.windows.iter().map(|w| w.used_percent).collect::<Vec<_>>(),
            [Some(0.), Some(100.), Some(1.)]
        );
        for (code, hint) in [
            (401, "key"),
            (403, "subscription"),
            (429, "rate"),
            (0, "connection"),
        ] {
            let mut err = empty();
            go_report(&mut err, Err(code));
            finish(&mut err);
            assert!(err.note.unwrap().contains(hint));
            assert!(matches!(err.status, QuotaStatus::Unavailable));
        }
    }

    #[cfg(windows)]
    #[ignore = "Requires a local Cockpit Go key and contacts the official usage endpoint"]
    #[tokio::test]
    async fn live_go_key_reports_all_three_meters() {
        let home = std::env::var_os("USERPROFILE").unwrap();
        let q = local_go_usage(Path::new(&home)).await.unwrap();
        assert!(
            q.windows
                .iter()
                .all(|w| w.used_percent.is_some() && w.resets_at.is_some()),
            "{:?}",
            q.note
        );
    }

    #[test]
    fn go_accepts_cli_and_cloud_envelopes() {
        let mut q = empty();
        opencode(
            &mut q,
            &json!({"data":{"go":{"rolling":{"percent":33,"resetsAt":1780000000000_i64}},"budgets":[{"spent":3,"limit":10}]}}),
            &Value::Null,
        );
        assert_eq!(q.windows[0].used_percent, Some(33.));
        assert_eq!(q.windows[3].used_percent, Some(30.));
        assert_eq!(q.credits_remaining_usd, None);
        opencode(
            &mut q,
            &json!({"usage":{"weekly":{"percent":75}}}),
            &json!({"billingMode":"prepaid","mode":"pay-as-you-go","balanceMicroCents":"123000000"}),
        );
        assert_eq!(q.windows[1].used_percent, Some(75.));
        assert_eq!(q.credits_remaining_usd, Some(1.23));
    }
}
