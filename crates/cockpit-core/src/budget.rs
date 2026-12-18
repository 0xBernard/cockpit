//! Milestone execution budgets, atomic capacity reservations, and extension approvals.

use crate::{
    config::BudgetDefaultsConfig,
    store::{new_id, now_iso, now_unix_secs, parse_rfc3339_unix_secs, CockpitDb},
};
use rusqlite::{params, OptionalExtension, Result as SqlResult, Row, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

const CONSERVATIVE_MISSING_TOKENS_PER_CALL: u64 = 4096;
const CONSERVATIVE_MISSING_COST_PER_CALL_USD: f64 = 0.05;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableTelemetryPolicy {
    #[default]
    AllowWithWarning,
    EstimateConservative,
    Block,
}

impl UnavailableTelemetryPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AllowWithWarning => "allow_with_warning",
            Self::EstimateConservative => "estimate_conservative",
            Self::Block => "block",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw {
            "estimate_conservative" => Self::EstimateConservative,
            "block" => Self::Block,
            _ => Self::AllowWithWarning,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MilestoneBudgetInput {
    pub max_tokens: Option<u64>,
    pub max_cost_usd: Option<f64>,
    pub max_elapsed_secs: Option<u64>,
    pub warning_threshold_pct: u32,
    pub stop_threshold_pct: u32,
    pub unavailable_telemetry_policy: UnavailableTelemetryPolicy,
}

impl Default for MilestoneBudgetInput {
    fn default() -> Self {
        Self {
            max_tokens: None,
            max_cost_usd: None,
            max_elapsed_secs: None,
            warning_threshold_pct: 80,
            stop_threshold_pct: 100,
            unavailable_telemetry_policy: UnavailableTelemetryPolicy::AllowWithWarning,
        }
    }
}

impl From<&BudgetDefaultsConfig> for MilestoneBudgetInput {
    fn from(cfg: &BudgetDefaultsConfig) -> Self {
        Self {
            max_tokens: cfg.max_tokens,
            max_cost_usd: cfg.max_cost_usd,
            max_elapsed_secs: cfg.max_elapsed_secs,
            warning_threshold_pct: cfg.warning_threshold_pct,
            stop_threshold_pct: cfg.stop_threshold_pct,
            unavailable_telemetry_policy: UnavailableTelemetryPolicy::from_str_lossy(
                &cfg.unavailable_telemetry_policy,
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MilestoneBudgetRecord {
    pub milestone_id: String,
    pub inherited_from_milestone_id: Option<String>,
    pub max_tokens: Option<u64>,
    pub max_cost_usd: Option<f64>,
    pub max_elapsed_secs: Option<u64>,
    pub warning_threshold_pct: u32,
    pub stop_threshold_pct: u32,
    pub unavailable_telemetry_policy: UnavailableTelemetryPolicy,
    pub warning_emitted: bool,
    pub exhausted: bool,
    pub started_at: Option<String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum BudgetReservationOutcome {
    Allowed {
        reservation_id: String,
        warning: Option<String>,
        remaining_tokens: Option<u64>,
        remaining_cost_usd: Option<f64>,
    },
    Blocked {
        reason: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetExtensionStatus {
    #[default]
    Pending,
    Approved,
    Denied,
}

impl BudgetExtensionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Denied => "denied",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw {
            "approved" => Self::Approved,
            "denied" => Self::Denied,
            _ => Self::Pending,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BudgetExtensionRecord {
    pub id: String,
    pub milestone_id: String,
    pub requested_add_tokens: Option<u64>,
    pub requested_add_cost_usd: Option<f64>,
    pub requested_add_elapsed_secs: Option<u64>,
    pub status: BudgetExtensionStatus,
    pub reason: Option<String>,
    pub decided_at: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BudgetSummary {
    pub milestone_id: String,
    pub inherited_from_milestone_id: Option<String>,
    pub max_tokens: Option<u64>,
    pub max_cost_usd: Option<f64>,
    pub max_elapsed_secs: Option<u64>,
    pub warning_threshold_pct: u32,
    pub stop_threshold_pct: u32,
    pub unavailable_telemetry_policy: UnavailableTelemetryPolicy,
    pub spent_tokens: u64,
    pub spent_cost_usd: f64,
    pub elapsed_secs: u64,
    pub active_reserved_tokens: u64,
    pub active_reserved_cost_usd: f64,
    pub pending_extensions: Vec<BudgetExtensionRecord>,
    pub exhausted: bool,
    pub warning_emitted: bool,
    pub missing_telemetry_count: u64,
    pub started_at: Option<String>,
    pub updated_at: String,
}

#[derive(Default)]
struct UsageSnapshot {
    spent_tokens: u64,
    spent_cost_usd: f64,
    missing_telemetry_count: u64,
    missing_zero_token_calls: u64,
    missing_zero_cost_calls: u64,
    active_reserved_tokens: u64,
    active_reserved_cost_usd: f64,
}

fn map_budget_row(r: &Row<'_>) -> SqlResult<MilestoneBudgetRecord> {
    Ok(MilestoneBudgetRecord {
        milestone_id: r.get(0)?,
        inherited_from_milestone_id: r.get(1)?,
        max_tokens: r.get::<_, Option<i64>>(2)?.map(|v| v.max(0) as u64),
        max_cost_usd: r.get(3)?,
        max_elapsed_secs: r.get::<_, Option<i64>>(4)?.map(|v| v.max(0) as u64),
        warning_threshold_pct: r.get::<_, i64>(5)?.max(0) as u32,
        stop_threshold_pct: r.get::<_, i64>(6)?.max(0) as u32,
        unavailable_telemetry_policy: UnavailableTelemetryPolicy::from_str_lossy(
            &r.get::<_, String>(7)?,
        ),
        warning_emitted: r.get::<_, i64>(8)? != 0,
        exhausted: r.get::<_, i64>(9)? != 0,
        started_at: r.get(10)?,
        updated_at: r.get(11)?,
    })
}

fn map_extension_row(r: &Row<'_>) -> SqlResult<BudgetExtensionRecord> {
    Ok(BudgetExtensionRecord {
        id: r.get(0)?,
        milestone_id: r.get(1)?,
        requested_add_tokens: r.get::<_, Option<i64>>(2)?.map(|v| v.max(0) as u64),
        requested_add_cost_usd: r.get(3)?,
        requested_add_elapsed_secs: r.get::<_, Option<i64>>(4)?.map(|v| v.max(0) as u64),
        status: BudgetExtensionStatus::from_str_lossy(&r.get::<_, String>(5)?),
        reason: r.get(6)?,
        decided_at: r.get(7)?,
        created_at: r.get(8)?,
    })
}

fn fetch_budget_row(
    tx: &Transaction<'_>,
    milestone_id: &str,
) -> SqlResult<Option<MilestoneBudgetRecord>> {
    tx.query_row(
        "SELECT milestone_id, inherited_from_milestone_id, max_tokens, max_cost_usd, max_elapsed_secs,
                warning_threshold_pct, stop_threshold_pct, unavailable_telemetry_policy,
                warning_emitted, exhausted, started_at, updated_at
         FROM milestone_budgets WHERE milestone_id = ?1",
        params![milestone_id],
        map_budget_row,
    )
    .optional()
}

fn fetch_usage_snapshot(tx: &Transaction<'_>, milestone_id: &str) -> SqlResult<UsageSnapshot> {
    let (
        spent_tokens,
        spent_cost_usd,
        missing_telemetry_count,
        missing_zero_token_calls,
        missing_zero_cost_calls,
    ) = tx.query_row(
        "SELECT
            COALESCE(SUM(
                COALESCE(input_tokens, 0)
                + COALESCE(output_tokens, 0)
                + COALESCE(cache_read_tokens, 0)
                + COALESCE(cache_write_tokens, 0)
                + COALESCE(reasoning_tokens, 0)
            ), 0),
            COALESCE(SUM(COALESCE(estimated_cost_usd, 0.0)), 0.0),
            COALESCE(SUM(CASE WHEN usage_available = 0 THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN usage_available = 0 AND (
                COALESCE(input_tokens, 0)
                + COALESCE(output_tokens, 0)
                + COALESCE(cache_read_tokens, 0)
                + COALESCE(cache_write_tokens, 0)
                + COALESCE(reasoning_tokens, 0)
            ) = 0 THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN usage_available = 0 AND estimated_cost_usd IS NULL THEN 1 ELSE 0 END), 0)
         FROM milestone_usage_entries
         WHERE milestone_id = ?1",
        params![milestone_id],
        |r| {
            Ok((
                r.get::<_, i64>(0)?.max(0) as u64,
                r.get::<_, f64>(1)?,
                r.get::<_, i64>(2)?.max(0) as u64,
                r.get::<_, i64>(3)?.max(0) as u64,
                r.get::<_, i64>(4)?.max(0) as u64,
            ))
        },
    )?;

    let (active_reserved_tokens, active_reserved_cost_usd) = tx.query_row(
        "SELECT
            COALESCE(SUM(reserved_tokens), 0),
            COALESCE(SUM(reserved_cost_usd), 0.0)
         FROM budget_reservations
         WHERE milestone_id = ?1 AND status = 'reserved'",
        params![milestone_id],
        |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get::<_, f64>(1)?)),
    )?;

    Ok(UsageSnapshot {
        spent_tokens,
        spent_cost_usd,
        missing_telemetry_count,
        missing_zero_token_calls,
        missing_zero_cost_calls,
        active_reserved_tokens,
        active_reserved_cost_usd,
    })
}

fn elapsed_since(started_at: Option<&str>) -> u64 {
    started_at
        .and_then(parse_rfc3339_unix_secs)
        .map(|start| now_unix_secs().saturating_sub(start))
        .unwrap_or(0)
}

pub(crate) fn reserve_budget_capacity_tx(
    tx: &Transaction<'_>,
    milestone_id: &str,
    delegation_id: Option<&str>,
    label: &str,
    estimated_tokens: u64,
    estimated_cost_usd: f64,
) -> SqlResult<BudgetReservationOutcome> {
    let now = now_iso();
    let Some(budget) = fetch_budget_row(tx, milestone_id)? else {
        let reservation_id = new_id();
        tx.execute(
            "INSERT INTO budget_reservations (
                id, milestone_id, delegation_id, label, reserved_tokens, reserved_cost_usd,
                status, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'reserved', ?7, ?7)",
            params![
                reservation_id,
                milestone_id,
                delegation_id,
                label,
                estimated_tokens as i64,
                estimated_cost_usd.max(0.0),
                now,
            ],
        )?;
        return Ok(BudgetReservationOutcome::Allowed {
            reservation_id,
            warning: None,
            remaining_tokens: None,
            remaining_cost_usd: None,
        });
    };

    if budget.exhausted {
        return Ok(BudgetReservationOutcome::Blocked {
            reason: "Milestone budget is exhausted; extension approval required".into(),
        });
    }

    let snap = fetch_usage_snapshot(tx, milestone_id)?;
    let elapsed_secs = elapsed_since(budget.started_at.as_deref());
    let mut warnings: Vec<String> = Vec::new();
    let mut conservative_tokens = 0u64;
    let mut conservative_cost = 0.0f64;

    if snap.missing_telemetry_count > 0 {
        match budget.unavailable_telemetry_policy {
            UnavailableTelemetryPolicy::Block => {
                tx.execute(
                    "UPDATE milestone_budgets SET exhausted = 1, updated_at = ?2 WHERE milestone_id = ?1",
                    params![milestone_id, now],
                )?;
                return Ok(BudgetReservationOutcome::Blocked {
                    reason: format!(
                        "Blocked by unavailable_telemetry_policy: {} prior attempt(s) lack usage telemetry",
                        snap.missing_telemetry_count
                    ),
                });
            }
            UnavailableTelemetryPolicy::AllowWithWarning => {
                warnings.push(format!(
                    "Usage telemetry unavailable for {} prior attempt(s)",
                    snap.missing_telemetry_count
                ));
            }
            UnavailableTelemetryPolicy::EstimateConservative => {
                conservative_tokens = snap
                    .missing_zero_token_calls
                    .saturating_mul(CONSERVATIVE_MISSING_TOKENS_PER_CALL);
                conservative_cost =
                    (snap.missing_zero_cost_calls as f64) * CONSERVATIVE_MISSING_COST_PER_CALL_USD;
                warnings.push(format!(
                    "Applied conservative estimate (+{} tokens, +${:.2}) for {} missing-telemetry attempt(s)",
                    conservative_tokens, conservative_cost, snap.missing_telemetry_count
                ));
            }
        }
    }

    let projected_tokens = snap
        .spent_tokens
        .saturating_add(conservative_tokens)
        .saturating_add(snap.active_reserved_tokens)
        .saturating_add(estimated_tokens);
    let projected_cost = snap.spent_cost_usd
        + conservative_cost
        + snap.active_reserved_cost_usd
        + estimated_cost_usd.max(0.0);

    let stop_ratio = (budget.stop_threshold_pct as f64) / 100.0;
    let warn_ratio = (budget.warning_threshold_pct as f64) / 100.0;

    if let Some(max_elapsed) = budget.max_elapsed_secs {
        let stop_elapsed = (max_elapsed as f64) * stop_ratio;
        if (elapsed_secs as f64) >= stop_elapsed {
            tx.execute(
                "UPDATE milestone_budgets SET exhausted = 1, updated_at = ?2 WHERE milestone_id = ?1",
                params![milestone_id, now],
            )?;
            return Ok(BudgetReservationOutcome::Blocked {
                reason: format!(
                    "Elapsed budget exceeded ({elapsed_secs}s >= {stop_elapsed:.0}s stop threshold of {max_elapsed}s)"
                ),
            });
        }
        let warn_elapsed = (max_elapsed as f64) * warn_ratio;
        if (elapsed_secs as f64) >= warn_elapsed {
            warnings.push(format!(
                "Elapsed time {elapsed_secs}s reached warning threshold of {max_elapsed}s"
            ));
        }
    }

    if let Some(max_tokens) = budget.max_tokens {
        let stop_tokens = (max_tokens as f64) * stop_ratio;
        let exceeds_tokens = if stop_tokens <= 0.0 {
            projected_tokens > 0 || (estimated_tokens == 0 && max_tokens == 0)
        } else {
            (projected_tokens as f64) > stop_tokens + 1e-9
        };
        if exceeds_tokens {
            tx.execute(
                "UPDATE milestone_budgets SET exhausted = 1, updated_at = ?2 WHERE milestone_id = ?1",
                params![milestone_id, now],
            )?;
            return Ok(BudgetReservationOutcome::Blocked {
                reason: format!(
                    "Token budget exceeded (projected {projected_tokens} > stop threshold {stop_tokens:.0} of {max_tokens})"
                ),
            });
        }
        let warn_tokens = (max_tokens as f64) * warn_ratio;
        if (projected_tokens as f64) + 1e-9 >= warn_tokens && max_tokens > 0 {
            warnings.push(format!(
                "Token usage {projected_tokens}/{max_tokens} reached {}% warning threshold",
                budget.warning_threshold_pct
            ));
        }
    }

    if let Some(max_cost) = budget.max_cost_usd {
        let stop_cost = max_cost * stop_ratio;
        let exceeds_cost = if stop_cost <= 0.0 {
            projected_cost > 1e-9 || (estimated_cost_usd == 0.0 && max_cost <= 0.0)
        } else {
            projected_cost > stop_cost + 1e-9
        };
        if exceeds_cost {
            tx.execute(
                "UPDATE milestone_budgets SET exhausted = 1, updated_at = ?2 WHERE milestone_id = ?1",
                params![milestone_id, now],
            )?;
            return Ok(BudgetReservationOutcome::Blocked {
                reason: format!(
                    "Cost budget exceeded (projected ${projected_cost:.4} > stop threshold ${stop_cost:.4} of ${max_cost:.4})"
                ),
            });
        }
        let warn_cost = max_cost * warn_ratio;
        if projected_cost + 1e-9 >= warn_cost && max_cost > 0.0 {
            warnings.push(format!(
                "Cost usage ${projected_cost:.4}/${max_cost:.4} reached {}% warning threshold",
                budget.warning_threshold_pct
            ));
        }
    }

    let warning = if warnings.is_empty() {
        None
    } else {
        tx.execute(
            "UPDATE milestone_budgets SET warning_emitted = 1, updated_at = ?2 WHERE milestone_id = ?1",
            params![milestone_id, now],
        )?;
        Some(warnings.join("; "))
    };

    let reservation_id = new_id();
    tx.execute(
        "INSERT INTO budget_reservations (
            id, milestone_id, delegation_id, label, reserved_tokens, reserved_cost_usd,
            status, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'reserved', ?7, ?7)",
        params![
            reservation_id,
            milestone_id,
            delegation_id,
            label,
            estimated_tokens as i64,
            estimated_cost_usd.max(0.0),
            now,
        ],
    )?;

    let remaining_tokens = budget
        .max_tokens
        .map(|limit| limit.saturating_sub(projected_tokens));
    let remaining_cost_usd = budget
        .max_cost_usd
        .map(|limit| (limit - projected_cost).max(0.0));

    Ok(BudgetReservationOutcome::Allowed {
        reservation_id,
        warning,
        remaining_tokens,
        remaining_cost_usd,
    })
}

pub(crate) fn settle_budget_reservation_tx(
    tx: &Transaction<'_>,
    reservation_id: &str,
    actual_tokens: Option<u64>,
    actual_cost_usd: Option<f64>,
    usage_available: bool,
) -> SqlResult<()> {
    let now = now_iso();
    let stored_tokens = if usage_available {
        actual_tokens.map(|v| v as i64)
    } else {
        None
    };
    let stored_cost = if usage_available {
        actual_cost_usd
    } else {
        None
    };
    tx.execute(
        "UPDATE budget_reservations
         SET actual_tokens = ?2,
             actual_cost_usd = ?3,
             status = 'settled',
             updated_at = ?4
         WHERE id = ?1 AND status = 'reserved'",
        params![reservation_id, stored_tokens, stored_cost, now],
    )?;
    Ok(())
}

pub(crate) fn release_budget_reservation_tx(
    tx: &Transaction<'_>,
    reservation_id: &str,
) -> SqlResult<()> {
    let now = now_iso();
    tx.execute(
        "UPDATE budget_reservations
         SET status = 'released',
             updated_at = ?2
         WHERE id = ?1 AND status = 'reserved'",
        params![reservation_id, now],
    )?;
    Ok(())
}

impl CockpitDb {
    pub fn set_milestone_budget(
        &self,
        milestone_id: &str,
        input: MilestoneBudgetInput,
    ) -> SqlResult<MilestoneBudgetRecord> {
        let now = now_iso();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO milestone_budgets (
                    milestone_id, inherited_from_milestone_id, max_tokens, max_cost_usd,
                    max_elapsed_secs, warning_threshold_pct, stop_threshold_pct,
                    unavailable_telemetry_policy, warning_emitted, exhausted, started_at, updated_at
                 ) VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6, ?7, 0, 0, ?8, ?8)
                 ON CONFLICT(milestone_id) DO UPDATE SET
                    max_tokens = excluded.max_tokens,
                    max_cost_usd = excluded.max_cost_usd,
                    max_elapsed_secs = excluded.max_elapsed_secs,
                    warning_threshold_pct = excluded.warning_threshold_pct,
                    stop_threshold_pct = excluded.stop_threshold_pct,
                    unavailable_telemetry_policy = excluded.unavailable_telemetry_policy,
                    warning_emitted = 0,
                    exhausted = 0,
                    started_at = COALESCE(milestone_budgets.started_at, excluded.started_at),
                    updated_at = excluded.updated_at",
                params![
                    milestone_id,
                    input.max_tokens.map(|v| v as i64),
                    input.max_cost_usd,
                    input.max_elapsed_secs.map(|v| v as i64),
                    input.warning_threshold_pct as i64,
                    input.stop_threshold_pct as i64,
                    input.unavailable_telemetry_policy.as_str(),
                    now,
                ],
            )?;
            conn.query_row(
                "SELECT milestone_id, inherited_from_milestone_id, max_tokens, max_cost_usd, max_elapsed_secs,
                        warning_threshold_pct, stop_threshold_pct, unavailable_telemetry_policy,
                        warning_emitted, exhausted, started_at, updated_at
                 FROM milestone_budgets WHERE milestone_id = ?1",
                params![milestone_id],
                map_budget_row,
            )
        })
    }

    pub fn get_milestone_budget(&self, milestone_id: &str) -> SqlResult<Option<BudgetSummary>> {
        self.with_conn(|conn| {
            let tx = conn.transaction()?;
            let Some(budget) = fetch_budget_row(&tx, milestone_id)? else {
                return Ok(None);
            };
            let snap = fetch_usage_snapshot(&tx, milestone_id)?;
            let elapsed_secs = elapsed_since(budget.started_at.as_deref());
            let mut stmt = tx.prepare(
                "SELECT id, milestone_id, requested_add_tokens, requested_add_cost_usd,
                        requested_add_elapsed_secs, status, reason, decided_at, created_at
                 FROM budget_extensions
                 WHERE milestone_id = ?1 AND status = 'pending'
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let pending_extensions = stmt
                .query_map(params![milestone_id], map_extension_row)?
                .collect::<SqlResult<Vec<_>>>()?;
            drop(stmt);
            tx.commit()?;

            Ok(Some(BudgetSummary {
                milestone_id: budget.milestone_id,
                inherited_from_milestone_id: budget.inherited_from_milestone_id,
                max_tokens: budget.max_tokens,
                max_cost_usd: budget.max_cost_usd,
                max_elapsed_secs: budget.max_elapsed_secs,
                warning_threshold_pct: budget.warning_threshold_pct,
                stop_threshold_pct: budget.stop_threshold_pct,
                unavailable_telemetry_policy: budget.unavailable_telemetry_policy,
                spent_tokens: snap.spent_tokens,
                spent_cost_usd: snap.spent_cost_usd,
                elapsed_secs,
                active_reserved_tokens: snap.active_reserved_tokens,
                active_reserved_cost_usd: snap.active_reserved_cost_usd,
                pending_extensions,
                exhausted: budget.exhausted,
                warning_emitted: budget.warning_emitted,
                missing_telemetry_count: snap.missing_telemetry_count,
                started_at: budget.started_at,
                updated_at: budget.updated_at,
            }))
        })
    }

    pub fn inherit_milestone_budget(
        &self,
        parent_milestone_id: &str,
        child_milestone_id: &str,
    ) -> SqlResult<Option<MilestoneBudgetRecord>> {
        let now = now_iso();
        self.with_conn(|conn| {
            let tx = conn.transaction()?;
            let Some(parent) = fetch_budget_row(&tx, parent_milestone_id)? else {
                return Ok(None);
            };
            let snap = fetch_usage_snapshot(&tx, parent_milestone_id)?;
            let parent_elapsed = elapsed_since(parent.started_at.as_deref());
            let used_tokens = snap
                .spent_tokens
                .saturating_add(snap.active_reserved_tokens);
            let used_cost = snap.spent_cost_usd + snap.active_reserved_cost_usd;

            let child_tokens = parent.max_tokens.map(|m| m.saturating_sub(used_tokens));
            let child_cost = parent.max_cost_usd.map(|m| (m - used_cost).max(0.0));
            let child_elapsed = parent
                .max_elapsed_secs
                .map(|m| m.saturating_sub(parent_elapsed));
            let child_exhausted = parent.exhausted
                || child_tokens == Some(0)
                || child_cost.map(|c| c <= 0.0).unwrap_or(false)
                || child_elapsed == Some(0);

            tx.execute(
                "INSERT INTO milestone_budgets (
                    milestone_id, inherited_from_milestone_id, max_tokens, max_cost_usd,
                    max_elapsed_secs, warning_threshold_pct, stop_threshold_pct,
                    unavailable_telemetry_policy, warning_emitted, exhausted, started_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?10)
                 ON CONFLICT(milestone_id) DO UPDATE SET
                    inherited_from_milestone_id = excluded.inherited_from_milestone_id,
                    max_tokens = excluded.max_tokens,
                    max_cost_usd = excluded.max_cost_usd,
                    max_elapsed_secs = excluded.max_elapsed_secs,
                    warning_threshold_pct = excluded.warning_threshold_pct,
                    stop_threshold_pct = excluded.stop_threshold_pct,
                    unavailable_telemetry_policy = excluded.unavailable_telemetry_policy,
                    warning_emitted = 0,
                    exhausted = excluded.exhausted,
                    started_at = COALESCE(milestone_budgets.started_at, excluded.started_at),
                    updated_at = excluded.updated_at",
                params![
                    child_milestone_id,
                    parent_milestone_id,
                    child_tokens.map(|v| v as i64),
                    child_cost,
                    child_elapsed.map(|v| v as i64),
                    parent.warning_threshold_pct as i64,
                    parent.stop_threshold_pct as i64,
                    parent.unavailable_telemetry_policy.as_str(),
                    i64::from(child_exhausted),
                    now,
                ],
            )?;
            let record = fetch_budget_row(&tx, child_milestone_id)?;
            tx.commit()?;
            Ok(record)
        })
    }

    pub fn reserve_budget_capacity(
        &self,
        milestone_id: &str,
        delegation_id: Option<&str>,
        label: &str,
        estimated_tokens: u64,
        estimated_cost_usd: f64,
    ) -> SqlResult<BudgetReservationOutcome> {
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let outcome = reserve_budget_capacity_tx(
                &tx,
                milestone_id,
                delegation_id,
                label,
                estimated_tokens,
                estimated_cost_usd,
            )?;
            tx.commit()?;
            Ok(outcome)
        })
    }

    pub fn settle_budget_reservation(
        &self,
        reservation_id: &str,
        actual_tokens: Option<u64>,
        actual_cost_usd: Option<f64>,
        usage_available: bool,
    ) -> SqlResult<()> {
        self.with_conn(|conn| {
            let tx = conn.transaction()?;
            settle_budget_reservation_tx(
                &tx,
                reservation_id,
                actual_tokens,
                actual_cost_usd,
                usage_available,
            )?;
            tx.commit()
        })
    }

    pub fn release_budget_reservation(&self, reservation_id: &str) -> SqlResult<()> {
        self.with_conn(|conn| {
            let tx = conn.transaction()?;
            release_budget_reservation_tx(&tx, reservation_id)?;
            tx.commit()
        })
    }

    pub fn request_budget_extension(
        &self,
        milestone_id: &str,
        add_tokens: Option<u64>,
        add_cost_usd: Option<f64>,
        add_elapsed_secs: Option<u64>,
        reason: Option<&str>,
    ) -> SqlResult<BudgetExtensionRecord> {
        let id = new_id();
        let now = now_iso();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO budget_extensions (
                    id, milestone_id, requested_add_tokens, requested_add_cost_usd,
                    requested_add_elapsed_secs, status, reason, decided_at, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, NULL, ?7)",
                params![
                    id,
                    milestone_id,
                    add_tokens.map(|v| v as i64),
                    add_cost_usd,
                    add_elapsed_secs.map(|v| v as i64),
                    reason,
                    now,
                ],
            )?;
            conn.query_row(
                "SELECT id, milestone_id, requested_add_tokens, requested_add_cost_usd,
                        requested_add_elapsed_secs, status, reason, decided_at, created_at
                 FROM budget_extensions WHERE id = ?1",
                params![id],
                map_extension_row,
            )
        })
    }

    pub fn decide_budget_extension(
        &self,
        extension_id: &str,
        approved: bool,
    ) -> SqlResult<Option<BudgetExtensionRecord>> {
        let now = now_iso();
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(existing) = tx
                .query_row(
                    "SELECT id, milestone_id, requested_add_tokens, requested_add_cost_usd,
                            requested_add_elapsed_secs, status, reason, decided_at, created_at
                     FROM budget_extensions WHERE id = ?1",
                    params![extension_id],
                    map_extension_row,
                )
                .optional()?
            else {
                return Ok(None);
            };

            if existing.status != BudgetExtensionStatus::Pending {
                tx.commit()?;
                return Ok(Some(existing));
            }

            let new_status = if approved { "approved" } else { "denied" };
            tx.execute(
                "UPDATE budget_extensions SET status = ?2, decided_at = ?3 WHERE id = ?1",
                params![extension_id, new_status, now],
            )?;

            if approved {
                let updated_rows = tx.execute(
                    "UPDATE milestone_budgets
                     SET max_tokens = CASE
                            WHEN ?2 IS NOT NULL THEN COALESCE(max_tokens, 0) + ?2
                            ELSE max_tokens
                         END,
                         max_cost_usd = CASE
                            WHEN ?3 IS NOT NULL THEN COALESCE(max_cost_usd, 0.0) + ?3
                            ELSE max_cost_usd
                         END,
                         max_elapsed_secs = CASE
                            WHEN ?4 IS NOT NULL THEN COALESCE(max_elapsed_secs, 0) + ?4
                            ELSE max_elapsed_secs
                         END,
                         exhausted = 0,
                         updated_at = ?5
                     WHERE milestone_id = ?1",
                    params![
                        existing.milestone_id,
                        existing.requested_add_tokens.map(|v| v as i64),
                        existing.requested_add_cost_usd,
                        existing.requested_add_elapsed_secs.map(|v| v as i64),
                        now,
                    ],
                )?;
                if updated_rows == 0 {
                    tx.execute(
                        "INSERT INTO milestone_budgets (
                            milestone_id, max_tokens, max_cost_usd, max_elapsed_secs,
                            exhausted, started_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5)",
                        params![
                            existing.milestone_id,
                            existing.requested_add_tokens.map(|v| v as i64),
                            existing.requested_add_cost_usd,
                            existing.requested_add_elapsed_secs.map(|v| v as i64),
                            now,
                        ],
                    )?;
                }
            }

            let updated = tx
                .query_row(
                    "SELECT id, milestone_id, requested_add_tokens, requested_add_cost_usd,
                            requested_add_elapsed_secs, status, reason, decided_at, created_at
                     FROM budget_extensions WHERE id = ?1",
                    params![extension_id],
                    map_extension_row,
                )
                .optional()?;
            tx.commit()?;
            Ok(updated)
        })
    }

    pub fn list_budget_extensions(
        &self,
        milestone_id: &str,
    ) -> SqlResult<Vec<BudgetExtensionRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, milestone_id, requested_add_tokens, requested_add_cost_usd,
                        requested_add_elapsed_secs, status, reason, decided_at, created_at
                 FROM budget_extensions
                 WHERE milestone_id = ?1
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let rows = stmt
                .query_map(params![milestone_id], map_extension_row)?
                .collect::<SqlResult<Vec<_>>>()?;
            Ok(rows)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounting::{
        AttemptStatus, MilestoneBillingMode, NewMilestoneUsageEntry,
    };
    use std::sync::Arc;

    #[test]
    fn concurrent_and_sequential_reservations_prevent_overshoot() {
        let dir = std::env::temp_dir().join(format!("cockpit_budget_conc_{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("test.db");

        let db = CockpitDb::open(&db_path).unwrap();
        let ms = db.create_milestone(None, None, "Concurrent budget").unwrap();
        db.set_milestone_budget(
            &ms.id,
            MilestoneBudgetInput {
                max_tokens: Some(1000),
                max_cost_usd: Some(1.0),
                max_elapsed_secs: None,
                warning_threshold_pct: 80,
                stop_threshold_pct: 100,
                unavailable_telemetry_policy: UnavailableTelemetryPolicy::AllowWithWarning,
            },
        )
        .unwrap();

        // Spawn 4 threads each attempting to reserve 400 tokens simultaneously; at most 2 can succeed (800 <= 1000).
        let barrier = Arc::new(std::sync::Barrier::new(4));
        let mut handles = Vec::new();
        for idx in 0..4 {
            let path = db_path.clone();
            let ms_id = ms.id.clone();
            let b = barrier.clone();
            handles.push(std::thread::spawn(move || {
                let conn_db = CockpitDb::open(&path).unwrap();
                b.wait();
                conn_db
                    .reserve_budget_capacity(&ms_id, None, &format!("worker-{idx}"), 400, 0.20)
                    .unwrap()
            }));
        }

        let mut allowed_count = 0usize;
        let mut blocked_count = 0usize;
        for h in handles {
            match h.join().unwrap() {
                BudgetReservationOutcome::Allowed { .. } => allowed_count += 1,
                BudgetReservationOutcome::Blocked { .. } => blocked_count += 1,
            }
        }

        assert!(allowed_count <= 2, "must never overshoot 1000 tokens (allowed={allowed_count})");
        assert!(allowed_count >= 1);
        assert_eq!(allowed_count + blocked_count, 4);

        let summary = db.get_milestone_budget(&ms.id).unwrap().unwrap();
        assert!(summary.active_reserved_tokens <= 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn warning_stop_thresholds_and_extension_approval_unblocks() {
        let db = CockpitDb::open_in_memory().unwrap();
        let ms = db.create_milestone(None, None, "Threshold test").unwrap();
        db.set_milestone_budget(
            &ms.id,
            MilestoneBudgetInput {
                max_tokens: Some(1000),
                max_cost_usd: Some(1.0),
                max_elapsed_secs: Some(3600),
                warning_threshold_pct: 80,
                stop_threshold_pct: 100,
                unavailable_telemetry_policy: UnavailableTelemetryPolicy::AllowWithWarning,
            },
        )
        .unwrap();

        // 500 tokens: below 80% warning
        let r1 = match db
            .reserve_budget_capacity(&ms.id, None, "step-1", 500, 0.40)
            .unwrap()
        {
            BudgetReservationOutcome::Allowed {
                reservation_id,
                warning,
                remaining_tokens,
                ..
            } => {
                assert!(warning.is_none());
                assert_eq!(remaining_tokens, Some(500));
                reservation_id
            }
            BudgetReservationOutcome::Blocked { reason } => panic!("unexpected block: {reason}"),
        };

        // Settle r1 with actual 500 tokens + record usage
        db.record_milestone_usage(NewMilestoneUsageEntry {
            milestone_id: ms.id.clone(),
            provider_id: "codex".into(),
            model_id: "gpt-5".into(),
            role_name: "worker".into(),
            stage: "implementation".into(),
            attempt_status: AttemptStatus::Completed,
            billing_mode: MilestoneBillingMode::MeasuredPayg,
            usage_available: true,
            input_tokens: Some(300),
            output_tokens: Some(200),
            estimated_cost_usd: Some(0.40),
            ..Default::default()
        })
        .unwrap();
        db.settle_budget_reservation(&r1, Some(500), Some(0.40), true)
            .unwrap();

        // +350 tokens = 850 (85% >= 80%): allowed with warning
        let r2 = match db
            .reserve_budget_capacity(&ms.id, None, "step-2", 350, 0.30)
            .unwrap()
        {
            BudgetReservationOutcome::Allowed {
                reservation_id,
                warning,
                remaining_tokens,
                ..
            } => {
                assert!(warning.is_some());
                assert_eq!(remaining_tokens, Some(150));
                reservation_id
            }
            BudgetReservationOutcome::Blocked { reason } => panic!("unexpected block: {reason}"),
        };

        let summary = db.get_milestone_budget(&ms.id).unwrap().unwrap();
        assert!(summary.warning_emitted);
        assert!(!summary.exhausted);

        // +200 tokens = 1050 > 1000: blocked and marked exhausted
        match db
            .reserve_budget_capacity(&ms.id, None, "step-3", 200, 0.10)
            .unwrap()
        {
            BudgetReservationOutcome::Blocked { .. } => {}
            BudgetReservationOutcome::Allowed { .. } => panic!("expected block at 1050 > 1000"),
        }
        let summary_exhausted = db.get_milestone_budget(&ms.id).unwrap().unwrap();
        assert!(summary_exhausted.exhausted);

        // Request extension and approve it -> unblocks budget!
        let ext = db
            .request_budget_extension(&ms.id, Some(500), Some(0.50), None, Some("Need synthesis"))
            .unwrap();
        assert_eq!(db.list_budget_extensions(&ms.id).unwrap().len(), 1);
        assert_eq!(
            db.get_milestone_budget(&ms.id)
                .unwrap()
                .unwrap()
                .pending_extensions
                .len(),
            1
        );

        let decided = db.decide_budget_extension(&ext.id, true).unwrap().unwrap();
        assert_eq!(decided.status, BudgetExtensionStatus::Approved);

        let after_ext = db.get_milestone_budget(&ms.id).unwrap().unwrap();
        assert!(!after_ext.exhausted);
        assert_eq!(after_ext.max_tokens, Some(1500));
        assert!(after_ext.pending_extensions.is_empty());

        // Release r2 and verify step-3 now succeeds
        db.release_budget_reservation(&r2).unwrap();
        match db
            .reserve_budget_capacity(&ms.id, None, "step-3", 200, 0.10)
            .unwrap()
        {
            BudgetReservationOutcome::Allowed { .. } => {}
            BudgetReservationOutcome::Blocked { reason } => panic!("expected unblock: {reason}"),
        }
    }

    #[test]
    fn unavailable_telemetry_policies_and_budget_inheritance() {
        let db = CockpitDb::open_in_memory().unwrap();
        let ms = db.create_milestone(None, None, "Telemetry test").unwrap();

        db.record_milestone_usage(NewMilestoneUsageEntry {
            milestone_id: ms.id.clone(),
            provider_id: "agy".into(),
            model_id: "gemini".into(),
            role_name: "worker".into(),
            stage: "implementation".into(),
            attempt_status: AttemptStatus::Completed,
            billing_mode: MilestoneBillingMode::Unavailable,
            usage_available: false,
            ..Default::default()
        })
        .unwrap();

        // 1. allow_with_warning
        db.set_milestone_budget(
            &ms.id,
            MilestoneBudgetInput {
                max_tokens: Some(5000),
                max_cost_usd: Some(1.0),
                max_elapsed_secs: None,
                warning_threshold_pct: 80,
                stop_threshold_pct: 100,
                unavailable_telemetry_policy: UnavailableTelemetryPolicy::AllowWithWarning,
            },
        )
        .unwrap();
        match db
            .reserve_budget_capacity(&ms.id, None, "r-warn", 500, 0.05)
            .unwrap()
        {
            BudgetReservationOutcome::Allowed {
                reservation_id,
                warning,
                ..
            } => {
                assert!(warning.unwrap().contains("unavailable"));
                db.release_budget_reservation(&reservation_id).unwrap();
            }
            BudgetReservationOutcome::Blocked { reason } => panic!("unexpected block: {reason}"),
        }

        // 2. estimate_conservative: adds 4096 tokens + $0.05 for missing telemetry -> 4096 + 1000 = 5096 > 5000 -> blocks!
        db.set_milestone_budget(
            &ms.id,
            MilestoneBudgetInput {
                max_tokens: Some(5000),
                max_cost_usd: Some(1.0),
                max_elapsed_secs: None,
                warning_threshold_pct: 80,
                stop_threshold_pct: 100,
                unavailable_telemetry_policy: UnavailableTelemetryPolicy::EstimateConservative,
            },
        )
        .unwrap();
        match db
            .reserve_budget_capacity(&ms.id, None, "r-est", 1000, 0.05)
            .unwrap()
        {
            BudgetReservationOutcome::Blocked { reason } => {
                assert!(reason.contains("Token budget exceeded"));
            }
            BudgetReservationOutcome::Allowed { .. } => {
                panic!("expected conservative estimate to block")
            }
        }

        // 3. block policy: blocks immediately even for small request
        db.set_milestone_budget(
            &ms.id,
            MilestoneBudgetInput {
                max_tokens: Some(50000),
                max_cost_usd: Some(10.0),
                max_elapsed_secs: None,
                warning_threshold_pct: 80,
                stop_threshold_pct: 100,
                unavailable_telemetry_policy: UnavailableTelemetryPolicy::Block,
            },
        )
        .unwrap();
        match db
            .reserve_budget_capacity(&ms.id, None, "r-block", 10, 0.001)
            .unwrap()
        {
            BudgetReservationOutcome::Blocked { reason } => {
                assert!(reason.contains("unavailable_telemetry_policy"));
            }
            BudgetReservationOutcome::Allowed { .. } => panic!("expected block policy to block"),
        }

        // 4. Budget inheritance
        let parent = db.create_milestone(None, None, "Parent").unwrap();
        db.set_milestone_budget(
            &parent.id,
            MilestoneBudgetInput {
                max_tokens: Some(2000),
                max_cost_usd: Some(2.0),
                max_elapsed_secs: Some(600),
                warning_threshold_pct: 80,
                stop_threshold_pct: 100,
                unavailable_telemetry_policy: UnavailableTelemetryPolicy::AllowWithWarning,
            },
        )
        .unwrap();
        db.record_milestone_usage(NewMilestoneUsageEntry {
            milestone_id: parent.id.clone(),
            provider_id: "codex".into(),
            model_id: "gpt-5".into(),
            role_name: "planner".into(),
            stage: "planning".into(),
            attempt_status: AttemptStatus::Completed,
            billing_mode: MilestoneBillingMode::MeasuredPayg,
            usage_available: true,
            input_tokens: Some(600),
            output_tokens: Some(200),
            estimated_cost_usd: Some(0.5),
            ..Default::default()
        })
        .unwrap();

        let child = db.create_milestone(None, None, "Child").unwrap();
        let inherited = db
            .inherit_milestone_budget(&parent.id, &child.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            inherited.inherited_from_milestone_id.as_deref(),
            Some(parent.id.as_str())
        );
        assert_eq!(inherited.max_tokens, Some(1200));
        assert!((inherited.max_cost_usd.unwrap() - 1.5).abs() < 1e-9);
    }
}
