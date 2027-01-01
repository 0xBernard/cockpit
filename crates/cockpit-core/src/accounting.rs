//! Milestone-level usage accounting, aggregation, and CSV/JSON export.

use crate::store::{new_id, now_iso, CockpitDb};
use rusqlite::{params, OptionalExtension, Result as SqlResult, Row};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneStatus {
    #[default]
    Active,
    Completed,
    Paused,
    Cancelled,
}

impl MilestoneStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Paused => "paused",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw {
            "completed" => Self::Completed,
            "paused" => Self::Paused,
            "cancelled" => Self::Cancelled,
            _ => Self::Active,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestoneRecord {
    pub id: String,
    pub workspace_id: Option<String>,
    pub root_session_id: Option<String>,
    pub title: String,
    pub status: MilestoneStatus,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptStatus {
    #[default]
    Completed,
    Failed,
    Cancelled,
    TimedOut,
}

impl AttemptStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw {
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "timed_out" => Self::TimedOut,
            _ => Self::Completed,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneBillingMode {
    MeasuredPayg,
    Subscription,
    Local,
    #[default]
    Unavailable,
}

impl MilestoneBillingMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MeasuredPayg => "measured_payg",
            Self::Subscription => "subscription",
            Self::Local => "local",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw {
            "measured_payg" => Self::MeasuredPayg,
            "subscription" => Self::Subscription,
            "local" => Self::Local,
            _ => Self::Unavailable,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NewMilestoneUsageEntry {
    pub id: Option<String>,
    pub milestone_id: String,
    pub delegation_id: Option<String>,
    pub parent_delegation_id: Option<String>,
    pub session_id: Option<String>,
    pub message_id: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    pub role_name: String,
    pub stage: String,
    #[serde(default)]
    pub attempt_status: AttemptStatus,
    #[serde(default)]
    pub is_retry: bool,
    #[serde(default)]
    pub billing_mode: MilestoneBillingMode,
    #[serde(default)]
    pub usage_available: bool,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub estimated_cost_usd: Option<f64>,
    #[serde(default)]
    pub duration_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MilestoneUsageEntryRecord {
    pub id: String,
    pub milestone_id: String,
    pub delegation_id: Option<String>,
    pub parent_delegation_id: Option<String>,
    pub session_id: Option<String>,
    pub message_id: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    pub role_name: String,
    pub stage: String,
    pub attempt_status: AttemptStatus,
    pub is_retry: bool,
    pub billing_mode: MilestoneBillingMode,
    pub usage_available: bool,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub estimated_cost_usd: Option<f64>,
    pub duration_ms: u64,
    pub created_at: String,
}

impl MilestoneUsageEntryRecord {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens
            .unwrap_or(0)
            .saturating_add(self.output_tokens.unwrap_or(0))
            .saturating_add(self.cache_read_tokens.unwrap_or(0))
            .saturating_add(self.cache_write_tokens.unwrap_or(0))
            .saturating_add(self.reasoning_tokens.unwrap_or(0))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestoneUsageFilter {
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub role_name: Option<String>,
    pub stage: Option<String>,
    pub attempt_status: Option<AttemptStatus>,
    pub include_retries: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoleModelBreakdownRow {
    pub role_name: String,
    pub model_id: String,
    pub provider_id: String,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub measured_cost_usd: f64,
    pub estimated_cost_usd: f64,
    pub total_cost_usd: f64,
    pub duration_ms: u64,
    pub retries: u64,
    pub missing_usage_calls: u64,
    pub subscription_calls: u64,
    pub local_calls: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageBucketRow {
    pub key: String,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub measured_cost_usd: f64,
    pub estimated_cost_usd: f64,
    pub total_cost_usd: f64,
    pub duration_ms: u64,
    pub retries: u64,
    pub missing_usage_calls: u64,
    pub subscription_calls: u64,
    pub local_calls: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MilestoneUsageTotals {
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub measured_cost_usd: f64,
    pub estimated_cost_usd: f64,
    pub total_cost_usd: f64,
    pub duration_ms: u64,
    pub retries: u64,
    pub missing_usage_calls: u64,
    pub subscription_calls: u64,
    pub local_calls: u64,
    pub completed_calls: u64,
    pub failed_calls: u64,
    pub cancelled_calls: u64,
    pub timed_out_calls: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MilestoneUsageReport {
    pub milestone: MilestoneRecord,
    pub totals: MilestoneUsageTotals,
    pub by_role_model: Vec<RoleModelBreakdownRow>,
    pub by_provider: Vec<UsageBucketRow>,
    pub by_stage: Vec<UsageBucketRow>,
    pub by_status: Vec<UsageBucketRow>,
    pub entries: Vec<MilestoneUsageEntryRecord>,
}

#[derive(Default)]
struct Accumulator {
    calls: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    reasoning_tokens: u64,
    measured_cost_usd: f64,
    estimated_cost_usd: f64,
    duration_ms: u64,
    retries: u64,
    missing_usage_calls: u64,
    subscription_calls: u64,
    local_calls: u64,
}

impl Accumulator {
    fn add(&mut self, entry: &MilestoneUsageEntryRecord) {
        self.calls = self.calls.saturating_add(1);
        self.input_tokens = self
            .input_tokens
            .saturating_add(entry.input_tokens.unwrap_or(0));
        self.output_tokens = self
            .output_tokens
            .saturating_add(entry.output_tokens.unwrap_or(0));
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(entry.cache_read_tokens.unwrap_or(0));
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(entry.cache_write_tokens.unwrap_or(0));
        self.reasoning_tokens = self
            .reasoning_tokens
            .saturating_add(entry.reasoning_tokens.unwrap_or(0));
        if let Some(cost) = entry.estimated_cost_usd {
            match entry.billing_mode {
                MilestoneBillingMode::MeasuredPayg => self.measured_cost_usd += cost,
                MilestoneBillingMode::Subscription
                | MilestoneBillingMode::Local
                | MilestoneBillingMode::Unavailable => self.estimated_cost_usd += cost,
            }
        }
        self.duration_ms = self.duration_ms.saturating_add(entry.duration_ms);
        if entry.is_retry {
            self.retries = self.retries.saturating_add(1);
        }
        if !entry.usage_available || entry.billing_mode == MilestoneBillingMode::Unavailable {
            self.missing_usage_calls = self.missing_usage_calls.saturating_add(1);
        }
        match entry.billing_mode {
            MilestoneBillingMode::Subscription => {
                self.subscription_calls = self.subscription_calls.saturating_add(1);
            }
            MilestoneBillingMode::Local => {
                self.local_calls = self.local_calls.saturating_add(1);
            }
            MilestoneBillingMode::MeasuredPayg | MilestoneBillingMode::Unavailable => {}
        }
    }

    fn total_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
            .saturating_add(self.reasoning_tokens)
    }

    fn total_cost_usd(&self) -> f64 {
        self.measured_cost_usd + self.estimated_cost_usd
    }

    fn into_bucket(self, key: String) -> UsageBucketRow {
        let total_tokens = self.total_tokens();
        let total_cost_usd = self.total_cost_usd();
        UsageBucketRow {
            key,
            calls: self.calls,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            reasoning_tokens: self.reasoning_tokens,
            total_tokens,
            measured_cost_usd: self.measured_cost_usd,
            estimated_cost_usd: self.estimated_cost_usd,
            total_cost_usd,
            duration_ms: self.duration_ms,
            retries: self.retries,
            missing_usage_calls: self.missing_usage_calls,
            subscription_calls: self.subscription_calls,
            local_calls: self.local_calls,
        }
    }
}

fn map_milestone_row(r: &Row<'_>) -> SqlResult<MilestoneRecord> {
    Ok(MilestoneRecord {
        id: r.get(0)?,
        workspace_id: r.get(1)?,
        root_session_id: r.get(2)?,
        title: r.get(3)?,
        status: MilestoneStatus::from_str_lossy(&r.get::<_, String>(4)?),
        created_at: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

fn map_usage_entry_row(r: &Row<'_>) -> SqlResult<MilestoneUsageEntryRecord> {
    Ok(MilestoneUsageEntryRecord {
        id: r.get(0)?,
        milestone_id: r.get(1)?,
        delegation_id: r.get(2)?,
        parent_delegation_id: r.get(3)?,
        session_id: r.get(4)?,
        message_id: r.get(5)?,
        provider_id: r.get(6)?,
        model_id: r.get(7)?,
        role_name: r.get(8)?,
        stage: r.get(9)?,
        attempt_status: AttemptStatus::from_str_lossy(&r.get::<_, String>(10)?),
        is_retry: r.get::<_, i64>(11)? != 0,
        billing_mode: MilestoneBillingMode::from_str_lossy(&r.get::<_, String>(12)?),
        usage_available: r.get::<_, i64>(13)? != 0,
        input_tokens: r.get::<_, Option<i64>>(14)?.map(|v| v.max(0) as u64),
        output_tokens: r.get::<_, Option<i64>>(15)?.map(|v| v.max(0) as u64),
        cache_read_tokens: r.get::<_, Option<i64>>(16)?.map(|v| v.max(0) as u64),
        cache_write_tokens: r.get::<_, Option<i64>>(17)?.map(|v| v.max(0) as u64),
        reasoning_tokens: r.get::<_, Option<i64>>(18)?.map(|v| v.max(0) as u64),
        estimated_cost_usd: r.get(19)?,
        duration_ms: r.get::<_, i64>(20)?.max(0) as u64,
        created_at: r.get(21)?,
    })
}

impl CockpitDb {
    pub fn create_milestone(
        &self,
        workspace_id: Option<&str>,
        root_session_id: Option<&str>,
        title: &str,
    ) -> SqlResult<MilestoneRecord> {
        let id = new_id();
        let now = now_iso();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO milestones (id, workspace_id, root_session_id, title, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?5)",
                params![id, workspace_id, root_session_id, title, now],
            )?;
            conn.query_row(
                "SELECT id, workspace_id, root_session_id, title, status, created_at, updated_at
                 FROM milestones WHERE id = ?1",
                params![id],
                map_milestone_row,
            )
        })
    }

    pub fn get_milestone(&self, id: &str) -> SqlResult<Option<MilestoneRecord>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT id, workspace_id, root_session_id, title, status, created_at, updated_at
                 FROM milestones WHERE id = ?1",
                params![id],
                map_milestone_row,
            )
            .optional()
        })
    }

    pub fn list_milestones(&self, workspace_id: Option<&str>) -> SqlResult<Vec<MilestoneRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, workspace_id, root_session_id, title, status, created_at, updated_at
                 FROM milestones
                 WHERE (?1 IS NULL OR workspace_id = ?1)
                 ORDER BY created_at DESC, rowid DESC",
            )?;
            let rows = stmt
                .query_map(params![workspace_id], map_milestone_row)?
                .collect::<SqlResult<Vec<_>>>()?;
            Ok(rows)
        })
    }

    pub fn update_milestone_status(
        &self,
        id: &str,
        status: MilestoneStatus,
    ) -> SqlResult<Option<MilestoneRecord>> {
        let now = now_iso();
        self.with_conn(|conn| {
            let changed = conn.execute(
                "UPDATE milestones SET status = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, status.as_str(), now],
            )?;
            if changed == 0 {
                return Ok(None);
            }
            conn.query_row(
                "SELECT id, workspace_id, root_session_id, title, status, created_at, updated_at
                 FROM milestones WHERE id = ?1",
                params![id],
                map_milestone_row,
            )
            .optional()
        })
    }

    pub fn record_milestone_usage(
        &self,
        entry: NewMilestoneUsageEntry,
    ) -> SqlResult<MilestoneUsageEntryRecord> {
        let id = entry.id.unwrap_or_else(new_id);
        let now = now_iso();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO milestone_usage_entries (
                    id, milestone_id, delegation_id, parent_delegation_id, session_id, message_id,
                    provider_id, model_id, role_name, stage, attempt_status, is_retry, billing_mode,
                    usage_available, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                    reasoning_tokens, estimated_cost_usd, duration_ms, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)",
                params![
                    id,
                    entry.milestone_id,
                    entry.delegation_id,
                    entry.parent_delegation_id,
                    entry.session_id,
                    entry.message_id,
                    entry.provider_id,
                    entry.model_id,
                    entry.role_name,
                    entry.stage,
                    entry.attempt_status.as_str(),
                    i64::from(entry.is_retry),
                    entry.billing_mode.as_str(),
                    i64::from(entry.usage_available),
                    entry.input_tokens.map(|v| v as i64),
                    entry.output_tokens.map(|v| v as i64),
                    entry.cache_read_tokens.map(|v| v as i64),
                    entry.cache_write_tokens.map(|v| v as i64),
                    entry.reasoning_tokens.map(|v| v as i64),
                    entry.estimated_cost_usd,
                    entry.duration_ms as i64,
                    now,
                ],
            )?;
            conn.query_row(
                "SELECT id, milestone_id, delegation_id, parent_delegation_id, session_id, message_id,
                        provider_id, model_id, role_name, stage, attempt_status, is_retry, billing_mode,
                        usage_available, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                        reasoning_tokens, estimated_cost_usd, duration_ms, created_at
                 FROM milestone_usage_entries WHERE id = ?1",
                params![id],
                map_usage_entry_row,
            )
        })
    }

    pub fn milestone_usage_report(
        &self,
        milestone_id: &str,
        filter: &MilestoneUsageFilter,
    ) -> SqlResult<Option<MilestoneUsageReport>> {
        self.with_conn(|conn| {
            let Some(milestone) = conn
                .query_row(
                    "SELECT id, workspace_id, root_session_id, title, status, created_at, updated_at
                     FROM milestones WHERE id = ?1",
                    params![milestone_id],
                    map_milestone_row,
                )
                .optional()?
            else {
                return Ok(None);
            };

            let include_retries = filter.include_retries.unwrap_or(true);
            let status_filter = filter.attempt_status.map(|s| s.as_str());
            let mut stmt = conn.prepare(
                "SELECT id, milestone_id, delegation_id, parent_delegation_id, session_id, message_id,
                        provider_id, model_id, role_name, stage, attempt_status, is_retry, billing_mode,
                        usage_available, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                        reasoning_tokens, estimated_cost_usd, duration_ms, created_at
                 FROM milestone_usage_entries
                 WHERE milestone_id = ?1
                   AND (?2 IS NULL OR provider_id = ?2)
                   AND (?3 IS NULL OR model_id = ?3)
                   AND (?4 IS NULL OR role_name = ?4)
                   AND (?5 IS NULL OR stage = ?5)
                   AND (?6 IS NULL OR attempt_status = ?6)
                   AND (?7 = 1 OR is_retry = 0)
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let entries = stmt
                .query_map(
                    params![
                        milestone_id,
                        filter.provider_id.as_deref(),
                        filter.model_id.as_deref(),
                        filter.role_name.as_deref(),
                        filter.stage.as_deref(),
                        status_filter,
                        i64::from(include_retries),
                    ],
                    map_usage_entry_row,
                )?
                .collect::<SqlResult<Vec<_>>>()?;

            Ok(Some(build_usage_report(milestone, entries)))
        })
    }
}

fn build_usage_report(
    milestone: MilestoneRecord,
    entries: Vec<MilestoneUsageEntryRecord>,
) -> MilestoneUsageReport {
    let mut total_acc = Accumulator::default();
    let mut completed_calls = 0u64;
    let mut failed_calls = 0u64;
    let mut cancelled_calls = 0u64;
    let mut timed_out_calls = 0u64;

    let mut role_model_map: BTreeMap<(String, String, String), Accumulator> = BTreeMap::new();
    let mut provider_map: BTreeMap<String, Accumulator> = BTreeMap::new();
    let mut stage_map: BTreeMap<String, Accumulator> = BTreeMap::new();
    let mut status_map: BTreeMap<String, Accumulator> = BTreeMap::new();

    for entry in &entries {
        total_acc.add(entry);
        match entry.attempt_status {
            AttemptStatus::Completed => completed_calls = completed_calls.saturating_add(1),
            AttemptStatus::Failed => failed_calls = failed_calls.saturating_add(1),
            AttemptStatus::Cancelled => cancelled_calls = cancelled_calls.saturating_add(1),
            AttemptStatus::TimedOut => timed_out_calls = timed_out_calls.saturating_add(1),
        }
        role_model_map
            .entry((
                entry.role_name.clone(),
                entry.model_id.clone(),
                entry.provider_id.clone(),
            ))
            .or_default()
            .add(entry);
        provider_map
            .entry(entry.provider_id.clone())
            .or_default()
            .add(entry);
        stage_map
            .entry(entry.stage.clone())
            .or_default()
            .add(entry);
        status_map
            .entry(entry.attempt_status.as_str().to_string())
            .or_default()
            .add(entry);
    }

    let totals = MilestoneUsageTotals {
        calls: total_acc.calls,
        input_tokens: total_acc.input_tokens,
        output_tokens: total_acc.output_tokens,
        cache_read_tokens: total_acc.cache_read_tokens,
        cache_write_tokens: total_acc.cache_write_tokens,
        reasoning_tokens: total_acc.reasoning_tokens,
        total_tokens: total_acc.total_tokens(),
        measured_cost_usd: total_acc.measured_cost_usd,
        estimated_cost_usd: total_acc.estimated_cost_usd,
        total_cost_usd: total_acc.total_cost_usd(),
        duration_ms: total_acc.duration_ms,
        retries: total_acc.retries,
        missing_usage_calls: total_acc.missing_usage_calls,
        subscription_calls: total_acc.subscription_calls,
        local_calls: total_acc.local_calls,
        completed_calls,
        failed_calls,
        cancelled_calls,
        timed_out_calls,
    };

    let by_role_model = role_model_map
        .into_iter()
        .map(|((role_name, model_id, provider_id), acc)| {
            let total_cost_usd = acc.total_cost_usd();
            RoleModelBreakdownRow {
                role_name,
                model_id,
                provider_id,
                calls: acc.calls,
                input_tokens: acc.input_tokens,
                output_tokens: acc.output_tokens,
                cache_read_tokens: acc.cache_read_tokens,
                cache_write_tokens: acc.cache_write_tokens,
                reasoning_tokens: acc.reasoning_tokens,
                measured_cost_usd: acc.measured_cost_usd,
                estimated_cost_usd: acc.estimated_cost_usd,
                total_cost_usd,
                duration_ms: acc.duration_ms,
                retries: acc.retries,
                missing_usage_calls: acc.missing_usage_calls,
                subscription_calls: acc.subscription_calls,
                local_calls: acc.local_calls,
            }
        })
        .collect();

    let by_provider = provider_map
        .into_iter()
        .map(|(k, acc)| acc.into_bucket(k))
        .collect();
    let by_stage = stage_map
        .into_iter()
        .map(|(k, acc)| acc.into_bucket(k))
        .collect();
    let by_status = status_map
        .into_iter()
        .map(|(k, acc)| acc.into_bucket(k))
        .collect();

    MilestoneUsageReport {
        milestone,
        totals,
        by_role_model,
        by_provider,
        by_stage,
        by_status,
        entries,
    }
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        let mut out = String::with_capacity(field.len() + 2);
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
        out
    } else {
        field.to_string()
    }
}

fn push_csv_row(out: &mut String, fields: &[String]) {
    for (idx, field) in fields.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&csv_escape(field));
    }
    out.push('\n');
}

pub fn export_milestone_usage_csv(report: &MilestoneUsageReport) -> String {
    let mut out = String::new();
    push_csv_row(
        &mut out,
        &[
            "section".into(),
            "milestone_id".into(),
            "milestone_title".into(),
            "milestone_status".into(),
            "role_name".into(),
            "model_id".into(),
            "provider_id".into(),
            "stage".into(),
            "attempt_status".into(),
            "is_retry".into(),
            "billing_mode".into(),
            "usage_available".into(),
            "calls".into(),
            "input_tokens".into(),
            "output_tokens".into(),
            "cache_read_tokens".into(),
            "cache_write_tokens".into(),
            "reasoning_tokens".into(),
            "measured_cost_usd".into(),
            "estimated_cost_usd".into(),
            "total_cost_usd".into(),
            "duration_ms".into(),
            "retries".into(),
            "missing_usage_calls".into(),
            "subscription_calls".into(),
            "local_calls".into(),
            "entry_id".into(),
            "delegation_id".into(),
            "parent_delegation_id".into(),
            "session_id".into(),
            "message_id".into(),
            "created_at".into(),
        ],
    );

    for row in &report.by_role_model {
        push_csv_row(
            &mut out,
            &[
                "breakdown_role_model".into(),
                report.milestone.id.clone(),
                report.milestone.title.clone(),
                report.milestone.status.as_str().into(),
                row.role_name.clone(),
                row.model_id.clone(),
                row.provider_id.clone(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                row.calls.to_string(),
                row.input_tokens.to_string(),
                row.output_tokens.to_string(),
                row.cache_read_tokens.to_string(),
                row.cache_write_tokens.to_string(),
                row.reasoning_tokens.to_string(),
                format!("{:.6}", row.measured_cost_usd),
                format!("{:.6}", row.estimated_cost_usd),
                format!("{:.6}", row.total_cost_usd),
                row.duration_ms.to_string(),
                row.retries.to_string(),
                row.missing_usage_calls.to_string(),
                row.subscription_calls.to_string(),
                row.local_calls.to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ],
        );
    }

    for entry in &report.entries {
        let measured = if entry.billing_mode == MilestoneBillingMode::MeasuredPayg {
            entry.estimated_cost_usd.map(|c| format!("{c:.6}")).unwrap_or_default()
        } else {
            String::new()
        };
        let estimated = if entry.billing_mode != MilestoneBillingMode::MeasuredPayg {
            entry.estimated_cost_usd.map(|c| format!("{c:.6}")).unwrap_or_default()
        } else {
            String::new()
        };
        let total = entry
            .estimated_cost_usd
            .map(|c| format!("{c:.6}"))
            .unwrap_or_default();
        push_csv_row(
            &mut out,
            &[
                "entry".into(),
                report.milestone.id.clone(),
                report.milestone.title.clone(),
                report.milestone.status.as_str().into(),
                entry.role_name.clone(),
                entry.model_id.clone(),
                entry.provider_id.clone(),
                entry.stage.clone(),
                entry.attempt_status.as_str().into(),
                entry.is_retry.to_string(),
                entry.billing_mode.as_str().into(),
                entry.usage_available.to_string(),
                "1".into(),
                entry.input_tokens.map(|v| v.to_string()).unwrap_or_default(),
                entry.output_tokens.map(|v| v.to_string()).unwrap_or_default(),
                entry.cache_read_tokens.map(|v| v.to_string()).unwrap_or_default(),
                entry.cache_write_tokens.map(|v| v.to_string()).unwrap_or_default(),
                entry.reasoning_tokens.map(|v| v.to_string()).unwrap_or_default(),
                measured,
                estimated,
                total,
                entry.duration_ms.to_string(),
                if entry.is_retry { "1".into() } else { "0".into() },
                if !entry.usage_available || entry.billing_mode == MilestoneBillingMode::Unavailable
                {
                    "1".into()
                } else {
                    "0".into()
                },
                if entry.billing_mode == MilestoneBillingMode::Subscription {
                    "1".into()
                } else {
                    "0".into()
                },
                if entry.billing_mode == MilestoneBillingMode::Local {
                    "1".into()
                } else {
                    "0".into()
                },
                entry.id.clone(),
                entry.delegation_id.clone().unwrap_or_default(),
                entry.parent_delegation_id.clone().unwrap_or_default(),
                entry.session_id.clone().unwrap_or_default(),
                entry.message_id.clone().unwrap_or_default(),
                entry.created_at.clone(),
            ],
        );
    }

    out
}

pub fn export_milestone_usage_json(report: &MilestoneUsageReport) -> String {
    serde_json::to_string_pretty(report).unwrap_or_else(|_| "{}".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mode;

    #[test]
    fn milestone_crud_and_multi_stage_usage_aggregation() {
        let db = CockpitDb::open_in_memory().unwrap();
        let ws = db
            .upsert_workspace("ws", "/tmp/ws-acc", Some("codex"), Some("gpt-5"))
            .unwrap();
        let sess = db
            .create_session(Some(&ws.id), Mode::Work, "Milestone Root", Some("codex"), Some("gpt-5"))
            .unwrap();

        let ms = db
            .create_milestone(Some(&ws.id), Some(&sess.id), "Feature 8, \"Accounting\"")
            .unwrap();
        assert_eq!(ms.status, MilestoneStatus::Active);
        assert_eq!(db.list_milestones(Some(&ws.id)).unwrap().len(), 1);

        // Planning (measured PAYG)
        db.record_milestone_usage(NewMilestoneUsageEntry {
            milestone_id: ms.id.clone(),
            session_id: Some(sess.id.clone()),
            provider_id: "anthropic".into(),
            model_id: "claude-sonnet".into(),
            role_name: "planner".into(),
            stage: "planning".into(),
            attempt_status: AttemptStatus::Completed,
            is_retry: false,
            billing_mode: MilestoneBillingMode::MeasuredPayg,
            usage_available: true,
            input_tokens: Some(1000),
            output_tokens: Some(400),
            cache_read_tokens: Some(200),
            cache_write_tokens: Some(50),
            reasoning_tokens: Some(100),
            estimated_cost_usd: Some(0.045),
            duration_ms: 1200,
            ..Default::default()
        })
        .unwrap();

        // Implementation failed + retry completed (subscription)
        db.record_milestone_usage(NewMilestoneUsageEntry {
            milestone_id: ms.id.clone(),
            provider_id: "codex".into(),
            model_id: "gpt-5.3-codex".into(),
            role_name: "coder".into(),
            stage: "implementation".into(),
            attempt_status: AttemptStatus::Failed,
            is_retry: false,
            billing_mode: MilestoneBillingMode::Subscription,
            usage_available: true,
            input_tokens: Some(500),
            output_tokens: Some(100),
            estimated_cost_usd: Some(0.02),
            duration_ms: 800,
            ..Default::default()
        })
        .unwrap();
        db.record_milestone_usage(NewMilestoneUsageEntry {
            milestone_id: ms.id.clone(),
            provider_id: "codex".into(),
            model_id: "gpt-5.3-codex".into(),
            role_name: "coder".into(),
            stage: "implementation".into(),
            attempt_status: AttemptStatus::Completed,
            is_retry: true,
            billing_mode: MilestoneBillingMode::Subscription,
            usage_available: true,
            input_tokens: Some(600),
            output_tokens: Some(300),
            estimated_cost_usd: Some(0.03),
            duration_ms: 1100,
            ..Default::default()
        })
        .unwrap();

        // Review cancelled (local)
        db.record_milestone_usage(NewMilestoneUsageEntry {
            milestone_id: ms.id.clone(),
            provider_id: "ollama".into(),
            model_id: "qwen3-coder".into(),
            role_name: "reviewer".into(),
            stage: "review".into(),
            attempt_status: AttemptStatus::Cancelled,
            is_retry: false,
            billing_mode: MilestoneBillingMode::Local,
            usage_available: true,
            input_tokens: Some(250),
            output_tokens: Some(50),
            duration_ms: 300,
            ..Default::default()
        })
        .unwrap();

        // Correction timed out (unavailable telemetry)
        db.record_milestone_usage(NewMilestoneUsageEntry {
            milestone_id: ms.id.clone(),
            provider_id: "agy".into(),
            model_id: "gemini-pro".into(),
            role_name: "fixer".into(),
            stage: "correction".into(),
            attempt_status: AttemptStatus::TimedOut,
            is_retry: false,
            billing_mode: MilestoneBillingMode::Unavailable,
            usage_available: false,
            duration_ms: 90000,
            ..Default::default()
        })
        .unwrap();

        // Synthesis (measured PAYG)
        db.record_milestone_usage(NewMilestoneUsageEntry {
            milestone_id: ms.id.clone(),
            provider_id: "anthropic".into(),
            model_id: "claude-sonnet".into(),
            role_name: "synthesizer".into(),
            stage: "synthesis".into(),
            attempt_status: AttemptStatus::Completed,
            is_retry: false,
            billing_mode: MilestoneBillingMode::MeasuredPayg,
            usage_available: true,
            input_tokens: Some(300),
            output_tokens: Some(200),
            estimated_cost_usd: Some(0.015),
            duration_ms: 500,
            ..Default::default()
        })
        .unwrap();

        let report = db
            .milestone_usage_report(&ms.id, &MilestoneUsageFilter::default())
            .unwrap()
            .unwrap();
        assert_eq!(report.totals.calls, 6);
        assert_eq!(report.totals.retries, 1);
        assert_eq!(report.totals.completed_calls, 3);
        assert_eq!(report.totals.failed_calls, 1);
        assert_eq!(report.totals.cancelled_calls, 1);
        assert_eq!(report.totals.timed_out_calls, 1);
        assert_eq!(report.totals.subscription_calls, 2);
        assert_eq!(report.totals.local_calls, 1);
        assert_eq!(report.totals.missing_usage_calls, 1);
        assert_eq!(report.totals.input_tokens, 2650);
        assert_eq!(report.totals.output_tokens, 1050);
        assert_eq!(report.totals.cache_read_tokens, 200);
        assert_eq!(report.totals.cache_write_tokens, 50);
        assert_eq!(report.totals.reasoning_tokens, 100);
        assert_eq!(report.totals.total_tokens, 4050);
        assert!((report.totals.measured_cost_usd - 0.06).abs() < 1e-9);
        assert!((report.totals.estimated_cost_usd - 0.05).abs() < 1e-9);
        assert!((report.totals.total_cost_usd - 0.11).abs() < 1e-9);
        assert_eq!(report.by_stage.len(), 5);
        assert_eq!(report.by_provider.len(), 4);
        assert_eq!(report.by_status.len(), 4);

        // Filtering: exclude retries and filter by stage
        let filtered = db
            .milestone_usage_report(
                &ms.id,
                &MilestoneUsageFilter {
                    stage: Some("implementation".into()),
                    include_retries: Some(false),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(filtered.totals.calls, 1);
        assert_eq!(filtered.totals.failed_calls, 1);
        assert_eq!(filtered.totals.retries, 0);

        // Export CSV & JSON
        let csv = export_milestone_usage_csv(&report);
        assert!(csv.contains("\"Feature 8, \"\"Accounting\"\"\""));
        assert!(csv.contains("breakdown_role_model"));
        assert!(csv.contains("entry"));
        assert!(csv.contains("timed_out"));

        let json_str = export_milestone_usage_json(&report);
        let parsed: MilestoneUsageReport = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed.totals.calls, 6);
        assert_eq!(parsed.by_role_model.len(), 5);
        // Retired routes keep their original provider and model in exports.
        assert_eq!(
            parsed
                .entries
                .iter()
                .filter(|entry| {
                    entry.provider_id == "anthropic" && entry.model_id == "claude-sonnet"
                })
                .count(),
            2
        );

        let updated = db
            .update_milestone_status(&ms.id, MilestoneStatus::Completed)
            .unwrap()
            .unwrap();
        assert_eq!(updated.status, MilestoneStatus::Completed);
    }
}
