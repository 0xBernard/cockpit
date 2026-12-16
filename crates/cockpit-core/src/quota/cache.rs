use super::*;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        RwLock,
    },
    time::Instant,
};

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refresh {
    #[default]
    Visible,
    Active,
    Manual,
}

impl Refresh {
    fn interval(self) -> Duration {
        Duration::from_secs(match self {
            Self::Visible => 60,
            Self::Active => 300,
            Self::Manual => 0,
        })
    }
}

struct Entry {
    checked: Instant,
    cooldown: Duration,
    profile: String,
    quota: ProviderQuota,
}

impl Entry {
    fn fresh(&self, profile: &str, mode: Refresh, requested: Instant) -> bool {
        self.profile == profile
            && (self.checked >= requested
                || self.checked.elapsed() < mode.interval().max(self.cooldown))
    }
}

/// One instance per daemon. Bootstrap reads the last snapshot without starting
/// any processes. Concurrent windows share the same in-flight refresh.
#[derive(Default)]
pub struct QuotaCache {
    gate: tokio::sync::Mutex<()>,
    entries: RwLock<HashMap<String, Entry>>,
}

fn signature(profile: &ProviderConfig) -> String {
    serde_json::to_string(profile).expect("serializable provider configuration")
}

impl QuotaCache {
    // A key can be replaced without changing the visible config. Invalidate
    // its identity after any in-flight probe, preserving server cooldowns.
    pub async fn invalidate(&self, id: &str) {
        let _guard = self.gate.lock().await;
        if let Some(entry) = self.entries.write().unwrap().get_mut(id) {
            entry.profile.clear();
        }
    }

    pub fn snapshot(&self, cfg: &Config) -> Vec<ProviderQuota> {
        let entries = self.entries.read().unwrap();
        ordered_ids(cfg)
            .into_iter()
            .filter_map(|id| {
                let entry = entries.get(id)?;
                (entry.profile == signature(&cfg.providers[id])).then(|| entry.quota.clone())
            })
            .collect()
    }

    pub async fn refresh(&self, cfg: &Config, mode: Refresh) -> Vec<ProviderQuota> {
        let requested = Instant::now();
        let _guard = self.gate.lock().await;
        let ids = ordered_ids(cfg);
        self.entries
            .write()
            .unwrap()
            .retain(|id, _| cfg.providers.contains_key(id));
        futures_util::future::join_all(ids.into_iter().map(|id| async move {
            let config = &cfg.providers[id];
            let profile = signature(config);
            {
                let entries = self.entries.read().unwrap();
                if let Some(entry) = entries.get(id) {
                    if entry.fresh(&profile, mode, requested) {
                        return entry.quota.clone();
                    }
                    if entry.checked.elapsed() < entry.cooldown {
                        let mut q = parse_quota_json(
                            id,
                            &config.display_label(id),
                            &config.transport,
                            &Value::Null,
                        );
                        q.note =
                            Some("Provider requested a pause. Usage will refresh later.".into());
                        return q;
                    }
                }
            }
            let retry = AtomicU64::new(0);
            let mut quota = probe(id, config, &retry).await;
            let cooldown = Duration::from_secs(retry.into_inner());
            if !cooldown.is_zero() {
                quota.note = Some(format!(
                    "Provider requested a pause of {} seconds.",
                    cooldown.as_secs()
                ));
            }
            quota.checked_at = now_unix_secs();
            self.entries.write().unwrap().insert(
                id.clone(),
                Entry {
                    profile,
                    checked: Instant::now(),
                    cooldown,
                    quota: quota.clone(),
                },
            );
            quota
        }))
        .await
    }
}

pub(super) fn retry_after(status: reqwest::StatusCode, header: Option<&str>, retry: &AtomicU64) {
    if status != reqwest::StatusCode::TOO_MANY_REQUESTS
        && status != reqwest::StatusCode::SERVICE_UNAVAILABLE
    {
        return;
    }
    let seconds = header
        .and_then(|v| {
            v.trim().parse::<u64>().ok().or_else(|| {
                let until = httpdate::parse_http_date(v).ok()?;
                Some(
                    until
                        .duration_since(SystemTime::now())
                        .unwrap_or_default()
                        .as_secs()
                        .saturating_add(1),
                )
            })
        })
        .unwrap_or(300);
    retry.fetch_max(seconds.max(1), Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_both_retry_formats_and_longest_wait() {
        let wait = AtomicU64::new(0);
        let status = reqwest::StatusCode::TOO_MANY_REQUESTS;
        retry_after(status, None, &wait);
        assert_eq!(wait.load(Ordering::Relaxed), 300);
        retry_after(
            status,
            Some(&httpdate::fmt_http_date(
                SystemTime::now() + Duration::from_secs(900),
            )),
            &wait,
        );
        retry_after(status, Some("60"), &wait);
        assert!((899..=901).contains(&wait.into_inner()));
    }

    #[tokio::test]
    async fn delegates_refreshes_and_respects_manual_cooldowns() {
        let mut cfg = Config::default_providers();
        cfg.providers.retain(|id, _| id == "ollama");
        cfg.providers.get_mut("ollama").unwrap().enabled = true;
        let cache = QuotaCache::default();
        assert!(cache.snapshot(&cfg).is_empty());
        assert_eq!(cache.refresh(&cfg, Refresh::Active).await.len(), 1);
        {
            let mut entries = cache.entries.write().unwrap();
            let e = entries.get_mut("ollama").unwrap();
            e.checked = Instant::now() - Duration::from_secs(90);
            assert!(e.fresh(&e.profile, Refresh::Active, Instant::now()));
            assert!(!e.fresh(&e.profile, Refresh::Visible, Instant::now()));
            assert!(e.fresh(&e.profile, Refresh::Manual, e.checked));
            e.cooldown = Duration::from_secs(600);
            e.quota.note = Some("cached".into());
        }
        assert_eq!(
            cache.refresh(&cfg, Refresh::Manual).await[0]
                .note
                .as_deref(),
            Some("cached")
        );
        cache.invalidate("ollama").await;
        assert!(cache.snapshot(&cfg).is_empty());
        let paused = cache.refresh(&cfg, Refresh::Manual).await;
        assert!(paused[0].note.as_deref().unwrap().contains("pause"));
        cfg.providers.get_mut("ollama").unwrap().enabled = false;
        assert!(cache.snapshot(&cfg).is_empty());
    }
}
