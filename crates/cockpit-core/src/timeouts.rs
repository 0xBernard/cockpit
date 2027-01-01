//! Configurable deadlines, timeout attribution, and activity watchdogs.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fmt,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// Per-stage or per-provider timeout deadlines in seconds.
///
/// `None` (or `Some(0)` when converted to `Duration`) disables that deadline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeadlineConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inactivity_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_secs: Option<u64>,
}

impl DeadlineConfig {
    pub const fn new(inactivity_secs: Option<u64>, total_secs: Option<u64>) -> Self {
        Self {
            inactivity_secs,
            total_secs,
        }
    }

    /// Returns `self` with any unset fields filled from `fallback`.
    pub fn merge_with_fallback(&self, fallback: &Self) -> Self {
        Self {
            inactivity_secs: self.inactivity_secs.or(fallback.inactivity_secs),
            total_secs: self.total_secs.or(fallback.total_secs),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.inactivity_secs.is_none() && self.total_secs.is_none()
    }

    pub fn inactivity_duration(&self) -> Option<Duration> {
        self.inactivity_secs
            .filter(|&secs| secs > 0)
            .map(Duration::from_secs)
    }

    pub fn total_duration(&self) -> Option<Duration> {
        self.total_secs
            .filter(|&secs| secs > 0)
            .map(Duration::from_secs)
    }
}

pub(crate) const GROK_ACP_PROMPT_DEADLINE: DeadlineConfig =
    DeadlineConfig::new(Some(600), Some(1800));

/// Global and per-stage timeout configuration (`[timeouts]` in `config.toml`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeoutsConfig {
    pub acp_prompt: DeadlineConfig,
    pub board_consultation: DeadlineConfig,
    pub swarm_planning: DeadlineConfig,
    pub swarm_worker: DeadlineConfig,
    pub swarm_verifier: DeadlineConfig,
    pub provider_default: DeadlineConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, DeadlineConfig>,
}

impl Default for TimeoutsConfig {
    fn default() -> Self {
        Self {
            acp_prompt: DeadlineConfig::new(Some(180), Some(600)),
            board_consultation: DeadlineConfig::new(Some(90), Some(180)),
            swarm_planning: DeadlineConfig::new(Some(60), Some(90)),
            swarm_worker: DeadlineConfig::new(Some(300), Some(900)),
            swarm_verifier: DeadlineConfig::new(Some(300), Some(900)),
            provider_default: DeadlineConfig::new(Some(300), Some(900)),
            providers: BTreeMap::new(),
        }
    }
}

impl TimeoutsConfig {
    /// Resolves the effective deadline for `source`.
    ///
    /// Precedence (highest to lowest):
    /// 1. `request_override` (per-turn override)
    /// 2. `provider_override` (from `ProviderConfig.timeouts`) or `self.providers[id]`
    /// 3. Stage default on `TimeoutsConfig`
    pub fn resolve_deadline(
        &self,
        source: &TimeoutSource,
        request_override: Option<&DeadlineConfig>,
        provider_override: Option<&DeadlineConfig>,
    ) -> DeadlineConfig {
        let stage_default = self.default_for_source(source);
        let with_provider = match source {
            TimeoutSource::Provider(id) => {
                let mut d = stage_default;
                if let Some(cfg_prov) = self.providers.get(id) {
                    d = cfg_prov.merge_with_fallback(&d);
                }
                if let Some(prov) = provider_override {
                    d = prov.merge_with_fallback(&d);
                }
                d
            }
            _ => {
                if let Some(prov) = provider_override {
                    prov.merge_with_fallback(&stage_default)
                } else {
                    stage_default
                }
            }
        };
        if let Some(req) = request_override {
            req.merge_with_fallback(&with_provider)
        } else {
            with_provider
        }
    }

    /// Convenience helper for resolving a provider turn deadline.
    pub fn resolve_provider_deadline(
        &self,
        provider_id: &str,
        provider_override: Option<&DeadlineConfig>,
        request_override: Option<&DeadlineConfig>,
    ) -> DeadlineConfig {
        self.resolve_deadline(
            &TimeoutSource::Provider(provider_id.to_string()),
            request_override,
            provider_override,
        )
    }

    /// Returns the baseline deadline for a given timeout source.
    pub fn default_for_source(&self, source: &TimeoutSource) -> DeadlineConfig {
        match source {
            TimeoutSource::Provider(id) if id == "gemini" || id == "agy" => self.acp_prompt,
            TimeoutSource::Provider(id) if id == "grok" => GROK_ACP_PROMPT_DEADLINE,
            TimeoutSource::Provider(_) => self.provider_default,
            TimeoutSource::BoardConsultation => self.board_consultation,
            TimeoutSource::SwarmPlanning => self.swarm_planning,
            TimeoutSource::SwarmWorker => self.swarm_worker,
            TimeoutSource::SwarmVerifier => self.swarm_verifier,
            TimeoutSource::WorkflowStep => self.provider_default,
        }
    }
}

/// Which deadline condition triggered a timeout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeoutKind {
    Inactivity,
    Total,
}

impl TimeoutKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Inactivity => "inactivity",
            Self::Total => "total",
        }
    }
}

impl fmt::Display for TimeoutKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Component whose execution exceeded a deadline.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum TimeoutSource {
    Provider(String),
    BoardConsultation,
    SwarmPlanning,
    SwarmWorker,
    SwarmVerifier,
    WorkflowStep,
}

impl TimeoutSource {
    pub fn as_tag(&self) -> String {
        match self {
            Self::Provider(id) => format!("provider:{id}"),
            Self::BoardConsultation => "board_consultation".to_string(),
            Self::SwarmPlanning => "swarm_planning".to_string(),
            Self::SwarmWorker => "swarm_worker".to_string(),
            Self::SwarmVerifier => "swarm_verifier".to_string(),
            Self::WorkflowStep => "workflow_step".to_string(),
        }
    }
}

impl fmt::Display for TimeoutSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Provider(id) => write!(f, "provider '{id}'"),
            Self::BoardConsultation => write!(f, "board consultation"),
            Self::SwarmPlanning => write!(f, "swarm planning"),
            Self::SwarmWorker => write!(f, "swarm worker"),
            Self::SwarmVerifier => write!(f, "swarm verifier"),
            Self::WorkflowStep => write!(f, "workflow step"),
        }
    }
}

/// Structured timeout error identifying the exact component and deadline type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeoutError {
    pub kind: TimeoutKind,
    pub source: TimeoutSource,
    pub elapsed_secs: u64,
    pub limit_secs: u64,
}

impl fmt::Display for TimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} timed out after {}s ({} timeout, limit {}s)",
            self.source, self.elapsed_secs, self.kind, self.limit_secs
        )
    }
}

impl std::error::Error for TimeoutError {}

#[derive(Debug)]
struct WatchdogState {
    last_activity_at: Instant,
    pause_depth: u32,
    paused_started_at: Option<Instant>,
    accumulated_paused: Duration,
}

/// Async watchdog tracking both total elapsed time and inactivity since last progress.
///
/// Supports pausing inactivity tracking while waiting on human approvals without
/// interrupting total elapsed tracking.
pub struct ActivityWatchdog {
    started_at: Instant,
    inactivity_limit: Option<Duration>,
    total_limit: Option<Duration>,
    state: Mutex<WatchdogState>,
    change_tx: watch::Sender<u64>,
}

impl ActivityWatchdog {
    pub fn new(inactivity_limit: Option<Duration>, total_limit: Option<Duration>) -> Self {
        let now = Instant::now();
        let (change_tx, _) = watch::channel(0u64);
        Self {
            started_at: now,
            inactivity_limit,
            total_limit,
            state: Mutex::new(WatchdogState {
                last_activity_at: now,
                pause_depth: 0,
                paused_started_at: None,
                accumulated_paused: Duration::ZERO,
            }),
            change_tx,
        }
    }

    pub fn from_deadline(deadline: &DeadlineConfig) -> Self {
        Self::new(deadline.inactivity_duration(), deadline.total_duration())
    }

    fn notify_change(&self) {
        self.change_tx.send_modify(|gen| *gen = gen.wrapping_add(1));
    }

    /// Records meaningful forward progress, resetting the inactivity clock.
    pub fn record_progress(&self) {
        let now = Instant::now();
        {
            let mut st = self.state.lock().unwrap();
            st.last_activity_at = now;
            st.accumulated_paused = Duration::ZERO;
            if st.pause_depth > 0 {
                st.paused_started_at = Some(now);
            }
        }
        self.notify_change();
    }

    /// Pauses the inactivity timer (e.g. while waiting for human approval).
    /// Calls may nest; each pause must be paired with `resume_inactivity()`.
    pub fn pause_inactivity(&self) {
        let now = Instant::now();
        {
            let mut st = self.state.lock().unwrap();
            if st.pause_depth == 0 {
                st.paused_started_at = Some(now);
            }
            st.pause_depth = st.pause_depth.saturating_add(1);
        }
        self.notify_change();
    }

    /// Resumes the inactivity timer after `pause_inactivity()`.
    pub fn resume_inactivity(&self) {
        let now = Instant::now();
        {
            let mut st = self.state.lock().unwrap();
            if st.pause_depth == 0 {
                return;
            }
            st.pause_depth -= 1;
            if st.pause_depth == 0 {
                if let Some(paused_at) = st.paused_started_at.take() {
                    st.accumulated_paused += now.saturating_duration_since(paused_at);
                }
            }
        }
        self.notify_change();
    }

    pub fn is_inactivity_paused(&self) -> bool {
        self.state.lock().unwrap().pause_depth > 0
    }

    pub fn elapsed_total(&self) -> Duration {
        self.started_at.elapsed()
    }

    pub fn elapsed_inactivity(&self) -> Duration {
        let st = self.state.lock().unwrap();
        Self::inactivity_elapsed_at(&st, Instant::now())
    }

    fn inactivity_elapsed_at(st: &WatchdogState, now: Instant) -> Duration {
        let since_activity = now.saturating_duration_since(st.last_activity_at);
        let active_pause = st
            .paused_started_at
            .map(|p| now.saturating_duration_since(p))
            .unwrap_or(Duration::ZERO);
        since_activity.saturating_sub(st.accumulated_paused + active_pause)
    }

    /// Waits until either the inactivity or total deadline expires.
    ///
    /// If neither deadline is configured, pends indefinitely.
    pub async fn wait_expired(&self) -> TimeoutKind {
        let mut rx = self.change_tx.subscribe();
        loop {
            // Mark current state generation before reading state to avoid missed wakeups.
            rx.borrow_and_update();

            let now = Instant::now();
            let total_rem = self.total_limit.map(|limit| {
                let elapsed = now.saturating_duration_since(self.started_at);
                limit.saturating_sub(elapsed)
            });

            let inact_rem = {
                let st = self.state.lock().unwrap();
                if st.pause_depth > 0 {
                    None
                } else {
                    self.inactivity_limit.map(|limit| {
                        let elapsed = Self::inactivity_elapsed_at(&st, now);
                        limit.saturating_sub(elapsed)
                    })
                }
            };

            if total_rem.is_some_and(|d| d.is_zero()) {
                return TimeoutKind::Total;
            }
            if inact_rem.is_some_and(|d| d.is_zero()) {
                return TimeoutKind::Inactivity;
            }

            let next_sleep = match (total_rem, inact_rem) {
                (Some(t), Some(i)) => Some(if t <= i {
                    (t, TimeoutKind::Total)
                } else {
                    (i, TimeoutKind::Inactivity)
                }),
                (Some(t), None) => Some((t, TimeoutKind::Total)),
                (None, Some(i)) => Some((i, TimeoutKind::Inactivity)),
                (None, None) => None,
            };

            match next_sleep {
                Some((dur, kind)) => {
                    tokio::select! {
                        _ = tokio::time::sleep(dur) => {
                            // Re-check against current state in case progress/pause raced with sleep.
                            let check_now = Instant::now();
                            if kind == TimeoutKind::Total {
                                if let Some(limit) = self.total_limit {
                                    if check_now.saturating_duration_since(self.started_at) >= limit {
                                        return TimeoutKind::Total;
                                    }
                                }
                            } else {
                                let st = self.state.lock().unwrap();
                                if st.pause_depth == 0 {
                                    if let Some(limit) = self.inactivity_limit {
                                        if Self::inactivity_elapsed_at(&st, check_now) >= limit {
                                            return TimeoutKind::Inactivity;
                                        }
                                    }
                                }
                            }
                        }
                        res = rx.changed() => {
                            if res.is_err() {
                                std::future::pending::<()>().await;
                            }
                        }
                    }
                }
                None => {
                    if rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            }
        }
    }

    pub fn to_error(&self, kind: TimeoutKind, source: TimeoutSource) -> TimeoutError {
        let (elapsed_secs, limit_secs) = match kind {
            TimeoutKind::Inactivity => (
                self.elapsed_inactivity().as_secs(),
                self.inactivity_limit.map_or(0, |d| d.as_secs()),
            ),
            TimeoutKind::Total => (
                self.elapsed_total().as_secs(),
                self.total_limit.map_or(0, |d| d.as_secs()),
            ),
        };
        TimeoutError {
            kind,
            source,
            elapsed_secs,
            limit_secs,
        }
    }

    pub async fn wait_error(&self, source: TimeoutSource) -> TimeoutError {
        let kind = self.wait_expired().await;
        self.to_error(kind, source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn deadline_resolution_precedence() {
        let mut cfg = TimeoutsConfig::default();
        cfg.providers.insert(
            "codex".into(),
            DeadlineConfig::new(Some(120), None),
        );
        let provider_cfg = DeadlineConfig::new(None, Some(450));
        let req_override = DeadlineConfig::new(Some(60), None);

        let resolved = cfg.resolve_provider_deadline(
            "codex",
            Some(&provider_cfg),
            Some(&req_override),
        );
        assert_eq!(resolved.inactivity_secs, Some(60));
        assert_eq!(resolved.total_secs, Some(450));

        let acp_default = cfg.resolve_provider_deadline("gemini", None, None);
        assert_eq!(acp_default, cfg.acp_prompt);

        let grok_default = cfg.resolve_provider_deadline("grok", None, None);
        assert_eq!(grok_default, DeadlineConfig::new(Some(600), Some(1800)));
        let grok_override = cfg.resolve_provider_deadline("grok", None, Some(&req_override));
        assert_eq!(grok_override, DeadlineConfig::new(Some(60), Some(1800)));

        let worker_default = cfg.resolve_deadline(&TimeoutSource::SwarmWorker, None, None);
        assert_eq!(worker_default, cfg.swarm_worker);
    }

    #[test]
    fn timeout_error_display_identifies_component_and_kind() {
        let err = TimeoutError {
            kind: TimeoutKind::Inactivity,
            source: TimeoutSource::SwarmWorker,
            elapsed_secs: 301,
            limit_secs: 300,
        };
        let msg = err.to_string();
        assert!(msg.contains("swarm worker"));
        assert!(msg.contains("inactivity timeout"));
        assert!(msg.contains("301s"));
        assert!(msg.contains("300s"));
    }

    #[tokio::test]
    async fn progress_resets_inactivity_until_total_expires() {
        let wd = Arc::new(ActivityWatchdog::new(
            Some(Duration::from_millis(80)),
            Some(Duration::from_millis(190)),
        ));
        let wd_tick = wd.clone();
        let ticker = tokio::spawn(async move {
            for _ in 0..4 {
                tokio::time::sleep(Duration::from_millis(45)).await;
                wd_tick.record_progress();
            }
        });

        let kind = tokio::time::timeout(Duration::from_secs(2), wd.wait_expired())
            .await
            .expect("watchdog should expire");
        ticker.abort();
        assert_eq!(kind, TimeoutKind::Total);
    }

    #[tokio::test]
    async fn inactivity_fires_when_no_progress() {
        let wd = ActivityWatchdog::new(
            Some(Duration::from_millis(50)),
            Some(Duration::from_millis(500)),
        );
        let kind = tokio::time::timeout(Duration::from_secs(2), wd.wait_expired())
            .await
            .expect("watchdog should expire");
        assert_eq!(kind, TimeoutKind::Inactivity);
    }

    #[tokio::test]
    async fn approval_pause_excludes_wait_time_from_inactivity() {
        let wd = Arc::new(ActivityWatchdog::new(
            Some(Duration::from_millis(90)),
            Some(Duration::from_millis(600)),
        ));
        tokio::time::sleep(Duration::from_millis(35)).await;
        wd.pause_inactivity();
        assert!(wd.is_inactivity_paused());

        // Sleep longer than inactivity_limit while paused; must NOT trigger inactivity.
        let early = tokio::time::timeout(Duration::from_millis(140), wd.wait_expired()).await;
        assert!(
            early.is_err(),
            "inactivity must not expire while paused for human approval"
        );

        wd.resume_inactivity();
        assert!(!wd.is_inactivity_paused());

        // Remaining ~55ms of inactivity should now fire promptly (well before 600ms total).
        let kind = tokio::time::timeout(Duration::from_millis(200), wd.wait_expired())
            .await
            .expect("inactivity should expire after resume");
        assert_eq!(kind, TimeoutKind::Inactivity);
    }
}
