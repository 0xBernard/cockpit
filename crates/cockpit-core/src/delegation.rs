//! Delegation tree persistence, cascading cancellation, startup recovery, and bounded continuation.

use crate::{
    config::ContinuationDefaultsConfig,
    store::{new_id, now_iso, now_unix_secs, parse_rfc3339_unix_secs, CockpitDb},
};
use rusqlite::{params, OptionalExtension, Result as SqlResult, Row, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationKind {
    #[default]
    Consultation,
    Swarm,
    SwarmWorker,
    SwarmVerifier,
    WorkflowRun,
}

impl DelegationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Consultation => "consultation",
            Self::Swarm => "swarm",
            Self::SwarmWorker => "swarm_worker",
            Self::SwarmVerifier => "swarm_verifier",
            Self::WorkflowRun => "workflow_run",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw {
            "swarm" => Self::Swarm,
            "swarm_worker" => Self::SwarmWorker,
            "swarm_verifier" => Self::SwarmVerifier,
            "workflow_run" => Self::WorkflowRun,
            _ => Self::Consultation,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationStatus {
    #[default]
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
    Paused,
}

impl DelegationStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::Paused => "paused",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw {
            "running" => Self::Running,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "timed_out" => Self::TimedOut,
            "paused" => Self::Paused,
            _ => Self::Queued,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationRecord {
    pub id: String,
    pub milestone_id: Option<String>,
    pub parent_session_id: Option<String>,
    pub parent_delegation_id: Option<String>,
    pub child_session_id: Option<String>,
    pub kind: DelegationKind,
    pub role_name: Option<String>,
    pub stage: Option<String>,
    pub depth: u32,
    pub status: DelegationStatus,
    pub timeout_kind: Option<String>,
    pub timeout_source: Option<String>,
    pub partial_output: Option<String>,
    pub result_summary: Option<String>,
    pub error_message: Option<String>,
    pub continuation_claimed: bool,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NewDelegation {
    pub id: Option<String>,
    pub milestone_id: Option<String>,
    pub parent_session_id: Option<String>,
    pub parent_delegation_id: Option<String>,
    pub child_session_id: Option<String>,
    #[serde(default)]
    pub kind: DelegationKind,
    pub role_name: Option<String>,
    pub stage: Option<String>,
    #[serde(default)]
    pub depth: u32,
    #[serde(default)]
    pub status: DelegationStatus,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DelegationCompletion {
    pub status: DelegationStatus,
    pub timeout_kind: Option<String>,
    pub timeout_source: Option<String>,
    pub partial_output: Option<String>,
    pub result_summary: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationFilter {
    pub parent_session_id: Option<String>,
    pub milestone_id: Option<String>,
    pub parent_delegation_id: Option<String>,
    pub status: Option<DelegationStatus>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContinuationPolicyRecord {
    pub session_id: String,
    pub enabled: bool,
    pub max_iterations: u32,
    pub max_duration_secs: u64,
    pub max_tokens: Option<u64>,
    pub max_cost_usd: Option<f64>,
    pub max_consecutive_failures: u32,
    pub pause_on_human_decision: bool,
    pub iterations_used: u32,
    pub consecutive_failures: u32,
    pub started_at: Option<String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContinuationPolicyInput {
    pub enabled: bool,
    pub max_iterations: u32,
    pub max_duration_secs: u64,
    pub max_tokens: Option<u64>,
    pub max_cost_usd: Option<f64>,
    pub max_consecutive_failures: u32,
    pub pause_on_human_decision: bool,
}

impl Default for ContinuationPolicyInput {
    fn default() -> Self {
        Self {
            enabled: false,
            max_iterations: 5,
            max_duration_secs: 3600,
            max_tokens: None,
            max_cost_usd: None,
            max_consecutive_failures: 2,
            pause_on_human_decision: true,
        }
    }
}

impl From<&ContinuationDefaultsConfig> for ContinuationPolicyInput {
    fn from(cfg: &ContinuationDefaultsConfig) -> Self {
        Self {
            enabled: cfg.enabled,
            max_iterations: cfg.max_iterations,
            max_duration_secs: cfg.max_duration_secs,
            max_tokens: cfg.max_tokens,
            max_cost_usd: cfg.max_cost_usd,
            max_consecutive_failures: cfg.max_consecutive_failures,
            pause_on_human_decision: cfg.pause_on_human_decision,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ContinuationDecision {
    Continue {
        delegation_id: String,
        parent_session_id: String,
        iteration: u32,
        summary: Option<String>,
        partial_output: Option<String>,
    },
    Pause {
        reason: String,
    },
    Skip {
        reason: String,
    },
}

const DELEGATION_SELECT: &str = "
    SELECT id, milestone_id, parent_session_id, parent_delegation_id, child_session_id,
           kind, role_name, stage, depth, status, timeout_kind, timeout_source,
           partial_output, result_summary, error_message, continuation_claimed,
           created_at, updated_at, completed_at
    FROM delegations";

fn map_delegation_row(r: &Row<'_>) -> SqlResult<DelegationRecord> {
    Ok(DelegationRecord {
        id: r.get(0)?,
        milestone_id: r.get(1)?,
        parent_session_id: r.get(2)?,
        parent_delegation_id: r.get(3)?,
        child_session_id: r.get(4)?,
        kind: DelegationKind::from_str_lossy(&r.get::<_, String>(5)?),
        role_name: r.get(6)?,
        stage: r.get(7)?,
        depth: r.get::<_, i64>(8)?.max(0) as u32,
        status: DelegationStatus::from_str_lossy(&r.get::<_, String>(9)?),
        timeout_kind: r.get(10)?,
        timeout_source: r.get(11)?,
        partial_output: r.get(12)?,
        result_summary: r.get(13)?,
        error_message: r.get(14)?,
        continuation_claimed: r.get::<_, i64>(15)? != 0,
        created_at: r.get(16)?,
        updated_at: r.get(17)?,
        completed_at: r.get(18)?,
    })
}

fn map_policy_row(r: &Row<'_>) -> SqlResult<ContinuationPolicyRecord> {
    Ok(ContinuationPolicyRecord {
        session_id: r.get(0)?,
        enabled: r.get::<_, i64>(1)? != 0,
        max_iterations: r.get::<_, i64>(2)?.max(0) as u32,
        max_duration_secs: r.get::<_, i64>(3)?.max(0) as u64,
        max_tokens: r.get::<_, Option<i64>>(4)?.map(|v| v.max(0) as u64),
        max_cost_usd: r.get(5)?,
        max_consecutive_failures: r.get::<_, i64>(6)?.max(0) as u32,
        pause_on_human_decision: r.get::<_, i64>(7)? != 0,
        iterations_used: r.get::<_, i64>(8)?.max(0) as u32,
        consecutive_failures: r.get::<_, i64>(9)?.max(0) as u32,
        started_at: r.get(10)?,
        updated_at: r.get(11)?,
    })
}

impl CockpitDb {
    pub fn create_delegation(&self, req: NewDelegation) -> SqlResult<DelegationRecord> {
        let id = req.id.unwrap_or_else(new_id);
        let now = now_iso();
        let completed_at = if req.status.is_terminal() {
            Some(now.clone())
        } else {
            None
        };
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO delegations (
                    id, milestone_id, parent_session_id, parent_delegation_id, child_session_id,
                    kind, role_name, stage, depth, status, created_at, updated_at, completed_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12)",
                params![
                    id,
                    req.milestone_id,
                    req.parent_session_id,
                    req.parent_delegation_id,
                    req.child_session_id,
                    req.kind.as_str(),
                    req.role_name,
                    req.stage,
                    req.depth as i64,
                    req.status.as_str(),
                    now,
                    completed_at,
                ],
            )?;
            conn.query_row(
                &format!("{DELEGATION_SELECT} WHERE id = ?1"),
                params![id],
                map_delegation_row,
            )
        })
    }

    pub fn get_delegation(&self, id: &str) -> SqlResult<Option<DelegationRecord>> {
        self.with_conn(|conn| {
            conn.query_row(
                &format!("{DELEGATION_SELECT} WHERE id = ?1"),
                params![id],
                map_delegation_row,
            )
            .optional()
        })
    }

    pub fn update_delegation_status(
        &self,
        id: &str,
        update: DelegationCompletion,
    ) -> SqlResult<Option<DelegationRecord>> {
        let now = now_iso();
        let is_terminal = update.status.is_terminal();
        self.with_conn(|conn| {
            let changed = conn.execute(
                "UPDATE delegations
                 SET status = ?2,
                     timeout_kind = ?3,
                     timeout_source = ?4,
                     partial_output = ?5,
                     result_summary = ?6,
                     error_message = ?7,
                     updated_at = ?8,
                     completed_at = CASE
                         WHEN ?9 = 1 THEN COALESCE(completed_at, ?8)
                         ELSE NULL
                     END
                 WHERE id = ?1",
                params![
                    id,
                    update.status.as_str(),
                    update.timeout_kind,
                    update.timeout_source,
                    update.partial_output,
                    update.result_summary,
                    update.error_message,
                    now,
                    i64::from(is_terminal),
                ],
            )?;
            if changed == 0 {
                return Ok(None);
            }
            conn.query_row(
                &format!("{DELEGATION_SELECT} WHERE id = ?1"),
                params![id],
                map_delegation_row,
            )
            .optional()
        })
    }

    pub fn list_delegations(&self, filter: DelegationFilter) -> SqlResult<Vec<DelegationRecord>> {
        let status_str = filter.status.map(|s| s.as_str());
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "{DELEGATION_SELECT}
                 WHERE (?1 IS NULL OR parent_session_id = ?1)
                   AND (?2 IS NULL OR milestone_id = ?2)
                   AND (?3 IS NULL OR parent_delegation_id = ?3)
                   AND (?4 IS NULL OR status = ?4)
                 ORDER BY created_at ASC, rowid ASC"
            ))?;
            let rows = stmt
                .query_map(
                    params![
                        filter.parent_session_id.as_deref(),
                        filter.milestone_id.as_deref(),
                        filter.parent_delegation_id.as_deref(),
                        status_str,
                    ],
                    map_delegation_row,
                )?
                .collect::<SqlResult<Vec<_>>>()?;
            Ok(rows)
        })
    }

    pub fn cancel_delegation_tree(
        &self,
        root_delegation_id: &str,
    ) -> SqlResult<Vec<DelegationRecord>> {
        let now = now_iso();
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let ids: Vec<String> = {
                let mut stmt = tx.prepare(
                    "WITH RECURSIVE tree(id) AS (
                        SELECT id FROM delegations WHERE id = ?1
                        UNION ALL
                        SELECT d.id FROM delegations d
                        JOIN tree t ON d.parent_delegation_id = t.id
                    )
                    SELECT id FROM delegations
                    WHERE id IN (SELECT id FROM tree)
                      AND status NOT IN ('completed', 'failed', 'cancelled', 'timed_out')
                    ORDER BY depth ASC, created_at ASC, rowid ASC",
                )?;
                let rows = stmt
                    .query_map(params![root_delegation_id], |r| r.get::<_, String>(0))?
                    .collect::<SqlResult<Vec<_>>>()?;
                rows
            };

            if ids.is_empty() {
                tx.commit()?;
                return Ok(Vec::new());
            }

            tx.execute(
                "WITH RECURSIVE tree(id) AS (
                    SELECT id FROM delegations WHERE id = ?1
                    UNION ALL
                    SELECT d.id FROM delegations d
                    JOIN tree t ON d.parent_delegation_id = t.id
                )
                UPDATE delegations
                SET status = 'cancelled',
                    updated_at = ?2,
                    completed_at = COALESCE(completed_at, ?2)
                WHERE id IN (SELECT id FROM tree)
                  AND status NOT IN ('completed', 'failed', 'cancelled', 'timed_out')",
                params![root_delegation_id, now],
            )?;

            let mut cancelled = Vec::with_capacity(ids.len());
            let mut stmt = tx.prepare(&format!("{DELEGATION_SELECT} WHERE id = ?1"))?;
            for id in ids {
                if let Some(rec) = stmt.query_row(params![id], map_delegation_row).optional()? {
                    cancelled.push(rec);
                }
            }
            drop(stmt);
            tx.commit()?;
            Ok(cancelled)
        })
    }

    pub fn recover_interrupted_delegations(&self) -> SqlResult<usize> {
        let now = now_iso();
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE delegations
                 SET status = 'failed',
                     error_message = 'Interrupted by daemon restart',
                     updated_at = ?1,
                     completed_at = COALESCE(completed_at, ?1)
                 WHERE status IN ('queued', 'running')",
                params![now],
            )
        })
    }

    pub fn get_continuation_policy(
        &self,
        session_id: &str,
    ) -> SqlResult<Option<ContinuationPolicyRecord>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT session_id, enabled, max_iterations, max_duration_secs, max_tokens,
                        max_cost_usd, max_consecutive_failures, pause_on_human_decision,
                        iterations_used, consecutive_failures, started_at, updated_at
                 FROM session_continuation_policies
                 WHERE session_id = ?1",
                params![session_id],
                map_policy_row,
            )
            .optional()
        })
    }

    pub fn upsert_continuation_policy(
        &self,
        session_id: &str,
        input: ContinuationPolicyInput,
    ) -> SqlResult<ContinuationPolicyRecord> {
        let now = now_iso();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO session_continuation_policies (
                    session_id, enabled, max_iterations, max_duration_secs, max_tokens,
                    max_cost_usd, max_consecutive_failures, pause_on_human_decision,
                    iterations_used, consecutive_failures, started_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 0, NULL, ?9)
                 ON CONFLICT(session_id) DO UPDATE SET
                    enabled = excluded.enabled,
                    max_iterations = excluded.max_iterations,
                    max_duration_secs = excluded.max_duration_secs,
                    max_tokens = excluded.max_tokens,
                    max_cost_usd = excluded.max_cost_usd,
                    max_consecutive_failures = excluded.max_consecutive_failures,
                    pause_on_human_decision = excluded.pause_on_human_decision,
                    updated_at = excluded.updated_at",
                params![
                    session_id,
                    i64::from(input.enabled),
                    input.max_iterations as i64,
                    input.max_duration_secs as i64,
                    input.max_tokens.map(|v| v as i64),
                    input.max_cost_usd,
                    input.max_consecutive_failures as i64,
                    i64::from(input.pause_on_human_decision),
                    now,
                ],
            )?;
            conn.query_row(
                "SELECT session_id, enabled, max_iterations, max_duration_secs, max_tokens,
                        max_cost_usd, max_consecutive_failures, pause_on_human_decision,
                        iterations_used, consecutive_failures, started_at, updated_at
                 FROM session_continuation_policies
                 WHERE session_id = ?1",
                params![session_id],
                map_policy_row,
            )
        })
    }

    pub fn try_claim_continuation(
        &self,
        delegation_id: &str,
        requires_human_decision: bool,
    ) -> SqlResult<ContinuationDecision> {
        let now = now_iso();
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

            let claimed = tx.execute(
                "UPDATE delegations
                 SET continuation_claimed = 1, updated_at = ?2
                 WHERE id = ?1 AND continuation_claimed = 0",
                params![delegation_id, now],
            )?;
            if claimed == 0 {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM delegations WHERE id = ?1)",
                    params![delegation_id],
                    |r| r.get(0),
                )?;
                tx.commit()?;
                let reason = if exists {
                    "Continuation already claimed".to_string()
                } else {
                    "Delegation not found".to_string()
                };
                return Ok(ContinuationDecision::Skip { reason });
            }

            let Some(delegation) = tx
                .query_row(
                    &format!("{DELEGATION_SELECT} WHERE id = ?1"),
                    params![delegation_id],
                    map_delegation_row,
                )
                .optional()?
            else {
                tx.commit()?;
                return Ok(ContinuationDecision::Skip {
                    reason: "Delegation not found".into(),
                });
            };

            if delegation.status == DelegationStatus::Cancelled {
                tx.commit()?;
                return Ok(ContinuationDecision::Skip {
                    reason: "Delegation was cancelled".into(),
                });
            }

            let Some(parent_session_id) = delegation.parent_session_id.clone() else {
                tx.commit()?;
                return Ok(ContinuationDecision::Skip {
                    reason: "Delegation has no parent session".into(),
                });
            };

            let Some(policy) = tx
                .query_row(
                    "SELECT session_id, enabled, max_iterations, max_duration_secs, max_tokens,
                            max_cost_usd, max_consecutive_failures, pause_on_human_decision,
                            iterations_used, consecutive_failures, started_at, updated_at
                     FROM session_continuation_policies
                     WHERE session_id = ?1",
                    params![parent_session_id],
                    map_policy_row,
                )
                .optional()?
            else {
                tx.commit()?;
                return Ok(ContinuationDecision::Skip {
                    reason: "No continuation policy configured for parent session".into(),
                });
            };

            if !policy.enabled {
                tx.commit()?;
                return Ok(ContinuationDecision::Skip {
                    reason: "Continuation policy is disabled".into(),
                });
            }

            if requires_human_decision && policy.pause_on_human_decision {
                tx.commit()?;
                return Ok(ContinuationDecision::Pause {
                    reason: "Paused awaiting human decision".into(),
                });
            }

            let new_consecutive_failures = match delegation.status {
                DelegationStatus::Failed | DelegationStatus::TimedOut => {
                    policy.consecutive_failures.saturating_add(1)
                }
                DelegationStatus::Completed => 0,
                _ => policy.consecutive_failures,
            };

            tx.execute(
                "UPDATE session_continuation_policies
                 SET consecutive_failures = ?2, updated_at = ?3
                 WHERE session_id = ?1",
                params![parent_session_id, new_consecutive_failures as i64, now],
            )?;

            if new_consecutive_failures >= policy.max_consecutive_failures {
                tx.commit()?;
                return Ok(ContinuationDecision::Pause {
                    reason: format!(
                        "Paused after {new_consecutive_failures} consecutive failure(s) (limit {})",
                        policy.max_consecutive_failures
                    ),
                });
            }

            if policy.iterations_used >= policy.max_iterations {
                tx.commit()?;
                return Ok(ContinuationDecision::Pause {
                    reason: format!(
                        "Max continuation iterations ({}) reached",
                        policy.max_iterations
                    ),
                });
            }

            if policy.max_duration_secs == 0 {
                tx.commit()?;
                return Ok(ContinuationDecision::Pause {
                    reason: "Continuation duration limit (0s) reached".into(),
                });
            }
            if let Some(started_secs) = policy
                .started_at
                .as_deref()
                .and_then(parse_rfc3339_unix_secs)
            {
                let elapsed = now_unix_secs().saturating_sub(started_secs);
                if elapsed >= policy.max_duration_secs {
                    tx.commit()?;
                    return Ok(ContinuationDecision::Pause {
                        reason: format!(
                            "Continuation duration limit ({}s) exceeded ({elapsed}s elapsed)",
                            policy.max_duration_secs
                        ),
                    });
                }
            }

            if let Some(milestone_id) = delegation.milestone_id.as_deref() {
                let (spent_tokens, spent_cost): (u64, f64) = tx.query_row(
                    "SELECT
                        COALESCE(SUM(
                            COALESCE(input_tokens, 0)
                            + COALESCE(output_tokens, 0)
                            + COALESCE(cache_read_tokens, 0)
                            + COALESCE(cache_write_tokens, 0)
                            + COALESCE(reasoning_tokens, 0)
                        ), 0),
                        COALESCE(SUM(COALESCE(estimated_cost_usd, 0.0)), 0.0)
                     FROM milestone_usage_entries
                     WHERE milestone_id = ?1",
                    params![milestone_id],
                    |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get::<_, f64>(1)?)),
                )?;

                let (reserved_tokens, reserved_cost): (u64, f64) = tx.query_row(
                    "SELECT COALESCE(SUM(reserved_tokens), 0), COALESCE(SUM(reserved_cost_usd), 0.0)
                     FROM budget_reservations
                     WHERE milestone_id = ?1 AND status = 'reserved'",
                    params![milestone_id],
                    |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get::<_, f64>(1)?)),
                )?;

                let used_tokens = spent_tokens.saturating_add(reserved_tokens);
                let used_cost = spent_cost + reserved_cost;

                if let Some(max_tokens) = policy.max_tokens {
                    if used_tokens >= max_tokens {
                        tx.commit()?;
                        return Ok(ContinuationDecision::Pause {
                            reason: format!(
                                "Continuation policy token budget reached ({used_tokens} >= {max_tokens})"
                            ),
                        });
                    }
                }
                if let Some(max_cost) = policy.max_cost_usd {
                    if used_cost + 1e-9 >= max_cost {
                        tx.commit()?;
                        return Ok(ContinuationDecision::Pause {
                            reason: format!(
                                "Continuation policy cost budget reached (${used_cost:.4} >= ${max_cost:.4})"
                            ),
                        });
                    }
                }

                if let Some((
                    mb_max_tokens,
                    mb_max_cost,
                    mb_max_elapsed,
                    mb_stop_pct,
                    mb_exhausted,
                    mb_started_at,
                )) = tx
                    .query_row(
                        "SELECT max_tokens, max_cost_usd, max_elapsed_secs, stop_threshold_pct, exhausted, started_at
                         FROM milestone_budgets
                         WHERE milestone_id = ?1",
                        params![milestone_id],
                        |r| {
                            Ok((
                                r.get::<_, Option<i64>>(0)?.map(|v| v.max(0) as u64),
                                r.get::<_, Option<f64>>(1)?,
                                r.get::<_, Option<i64>>(2)?.map(|v| v.max(0) as u64),
                                r.get::<_, i64>(3)?.max(0) as u32,
                                r.get::<_, i64>(4)? != 0,
                                r.get::<_, Option<String>>(5)?,
                            ))
                        },
                    )
                    .optional()?
                {
                    if mb_exhausted {
                        tx.commit()?;
                        return Ok(ContinuationDecision::Pause {
                            reason: "Milestone budget exhausted".into(),
                        });
                    }
                    let stop_ratio = (mb_stop_pct as f64) / 100.0;
                    if let Some(limit) = mb_max_tokens {
                        if (used_tokens as f64) + 1e-9 >= (limit as f64) * stop_ratio {
                            tx.commit()?;
                            return Ok(ContinuationDecision::Pause {
                                reason: format!(
                                    "Milestone token budget reached ({used_tokens} / {limit})"
                                ),
                            });
                        }
                    }
                    if let Some(limit) = mb_max_cost {
                        if used_cost + 1e-9 >= limit * stop_ratio {
                            tx.commit()?;
                            return Ok(ContinuationDecision::Pause {
                                reason: format!(
                                    "Milestone cost budget reached (${used_cost:.4} / ${limit:.4})"
                                ),
                            });
                        }
                    }
                    if let Some(limit) = mb_max_elapsed {
                        let elapsed = mb_started_at
                            .as_deref()
                            .and_then(parse_rfc3339_unix_secs)
                            .map(|s| now_unix_secs().saturating_sub(s))
                            .unwrap_or(0);
                        if (elapsed as f64) >= (limit as f64) * stop_ratio {
                            tx.commit()?;
                            return Ok(ContinuationDecision::Pause {
                                reason: format!(
                                    "Milestone elapsed budget reached ({elapsed}s / {limit}s)"
                                ),
                            });
                        }
                    }
                }
            }

            let next_iteration = policy.iterations_used.saturating_add(1);
            tx.execute(
                "UPDATE session_continuation_policies
                 SET iterations_used = ?2,
                     started_at = COALESCE(started_at, ?3),
                     updated_at = ?3
                 WHERE session_id = ?1",
                params![parent_session_id, next_iteration as i64, now],
            )?;
            tx.commit()?;

            Ok(ContinuationDecision::Continue {
                delegation_id: delegation.id,
                parent_session_id,
                iteration: next_iteration,
                summary: delegation.result_summary,
                partial_output: delegation.partial_output,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        accounting::{AttemptStatus, MilestoneBillingMode, NewMilestoneUsageEntry},
        budget::{MilestoneBudgetInput, UnavailableTelemetryPolicy},
        Mode,
    };
    use std::sync::Arc;

    #[test]
    fn delegation_tree_cancellation_and_filtering() {
        let db = CockpitDb::open_in_memory().unwrap();
        let parent = db
            .create_session(None, Mode::Work, "Parent", Some("codex"), Some("gpt-5"))
            .unwrap();
        let child_sess_1 = db
            .create_session(None, Mode::Work, "Child 1", Some("codex"), Some("gpt-5"))
            .unwrap();
        let child_sess_2 = db
            .create_session(None, Mode::Work, "Child 2", Some("codex"), Some("gpt-5"))
            .unwrap();
        let ms = db
            .create_milestone(None, Some(&parent.id), "Tree cancel")
            .unwrap();

        let root = db
            .create_delegation(NewDelegation {
                milestone_id: Some(ms.id.clone()),
                parent_session_id: Some(parent.id.clone()),
                kind: DelegationKind::Swarm,
                role_name: Some("coordinator".into()),
                stage: Some("planning".into()),
                depth: 0,
                status: DelegationStatus::Running,
                ..Default::default()
            })
            .unwrap();

        let child_running = db
            .create_delegation(NewDelegation {
                milestone_id: Some(ms.id.clone()),
                parent_session_id: Some(parent.id.clone()),
                parent_delegation_id: Some(root.id.clone()),
                child_session_id: Some(child_sess_1.id.clone()),
                kind: DelegationKind::SwarmWorker,
                role_name: Some("coder".into()),
                stage: Some("implementation".into()),
                depth: 1,
                status: DelegationStatus::Running,
                ..Default::default()
            })
            .unwrap();

        let child_completed = db
            .create_delegation(NewDelegation {
                milestone_id: Some(ms.id.clone()),
                parent_session_id: Some(parent.id.clone()),
                parent_delegation_id: Some(root.id.clone()),
                kind: DelegationKind::Consultation,
                role_name: Some("architect".into()),
                stage: Some("planning".into()),
                depth: 1,
                status: DelegationStatus::Completed,
                ..Default::default()
            })
            .unwrap();

        let grandchild_queued = db
            .create_delegation(NewDelegation {
                milestone_id: Some(ms.id.clone()),
                parent_session_id: Some(child_sess_1.id.clone()),
                parent_delegation_id: Some(child_running.id.clone()),
                child_session_id: Some(child_sess_2.id.clone()),
                kind: DelegationKind::SwarmVerifier,
                role_name: Some("reviewer".into()),
                stage: Some("review".into()),
                depth: 2,
                status: DelegationStatus::Queued,
                ..Default::default()
            })
            .unwrap();

        let listed = db
            .list_delegations(DelegationFilter {
                milestone_id: Some(ms.id.clone()),
                parent_delegation_id: Some(root.id.clone()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(listed.len(), 2);

        let cancelled = db.cancel_delegation_tree(&root.id).unwrap();
        assert_eq!(cancelled.len(), 3);
        let cancelled_ids: Vec<&str> = cancelled.iter().map(|d| d.id.as_str()).collect();
        assert!(cancelled_ids.contains(&root.id.as_str()));
        assert!(cancelled_ids.contains(&child_running.id.as_str()));
        assert!(cancelled_ids.contains(&grandchild_queued.id.as_str()));
        assert!(cancelled
            .iter()
            .filter_map(|d| d.child_session_id.as_deref())
            .any(|sid| sid == child_sess_2.id));

        // Completed sibling remains completed.
        assert_eq!(
            db.get_delegation(&child_completed.id)
                .unwrap()
                .unwrap()
                .status,
            DelegationStatus::Completed
        );
        // Second cancel call is a no-op.
        assert!(db.cancel_delegation_tree(&root.id).unwrap().is_empty());
    }

    #[test]
    fn startup_recovery_preserves_continuation_claimed_and_is_idempotent() {
        let db = CockpitDb::open_in_memory().unwrap();
        let sess = db
            .create_session(None, Mode::Work, "Recovery", Some("codex"), Some("gpt-5"))
            .unwrap();

        db.upsert_continuation_policy(
            &sess.id,
            ContinuationPolicyInput {
                enabled: true,
                max_iterations: 5,
                ..Default::default()
            },
        )
        .unwrap();

        let d_claimed = db
            .create_delegation(NewDelegation {
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::Swarm,
                status: DelegationStatus::Completed,
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(
            db.try_claim_continuation(&d_claimed.id, false).unwrap(),
            ContinuationDecision::Continue { iteration: 1, .. }
        ));

        let d_running = db
            .create_delegation(NewDelegation {
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::SwarmWorker,
                status: DelegationStatus::Running,
                ..Default::default()
            })
            .unwrap();
        // Force continuation_claimed = 1 on d_running to ensure recovery does not reset it.
        db.exec_batch_for_test(&format!(
            "UPDATE delegations SET continuation_claimed = 1 WHERE id = '{}'",
            d_running.id
        ))
        .unwrap();

        let d_queued = db
            .create_delegation(NewDelegation {
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::Consultation,
                status: DelegationStatus::Queued,
                ..Default::default()
            })
            .unwrap();

        assert_eq!(db.recover_interrupted_delegations().unwrap(), 2);
        // Second call is idempotent.
        assert_eq!(db.recover_interrupted_delegations().unwrap(), 0);

        let r_after = db.get_delegation(&d_running.id).unwrap().unwrap();
        assert_eq!(r_after.status, DelegationStatus::Failed);
        assert_eq!(
            r_after.error_message.as_deref(),
            Some("Interrupted by daemon restart")
        );
        assert!(r_after.continuation_claimed);
        assert!(matches!(
            db.try_claim_continuation(&d_running.id, false).unwrap(),
            ContinuationDecision::Skip { .. }
        ));

        let q_after = db.get_delegation(&d_queued.id).unwrap().unwrap();
        assert_eq!(q_after.status, DelegationStatus::Failed);
        assert!(!q_after.continuation_claimed);
    }

    #[test]
    fn atomic_claim_continuation_prevents_concurrent_duplicates_and_enforces_bounds() {
        let dir = std::env::temp_dir().join(format!("cockpit_cont_conc_{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("test.db");

        let db = CockpitDb::open(&db_path).unwrap();
        let sess = db
            .create_session(None, Mode::Work, "Cont", Some("codex"), Some("gpt-5"))
            .unwrap();
        db.upsert_continuation_policy(
            &sess.id,
            ContinuationPolicyInput {
                enabled: true,
                max_iterations: 4,
                max_duration_secs: 3600,
                max_tokens: None,
                max_cost_usd: None,
                max_consecutive_failures: 2,
                pause_on_human_decision: true,
            },
        )
        .unwrap();

        let d1 = db
            .create_delegation(NewDelegation {
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::Swarm,
                status: DelegationStatus::Running,
                ..Default::default()
            })
            .unwrap();
        db.update_delegation_status(
            &d1.id,
            DelegationCompletion {
                status: DelegationStatus::Completed,
                result_summary: Some("step 1 ok".into()),
                ..Default::default()
            },
        )
        .unwrap();

        // 4 threads race to claim continuation for d1; exactly 1 Continue and 3 Skips must occur.
        let barrier = Arc::new(std::sync::Barrier::new(4));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let path = db_path.clone();
            let did = d1.id.clone();
            let b = barrier.clone();
            handles.push(std::thread::spawn(move || {
                let conn_db = CockpitDb::open(&path).unwrap();
                b.wait();
                conn_db.try_claim_continuation(&did, false).unwrap()
            }));
        }
        let mut continues = 0usize;
        let mut skips = 0usize;
        for h in handles {
            match h.join().unwrap() {
                ContinuationDecision::Continue { iteration: 1, .. } => continues += 1,
                ContinuationDecision::Skip { .. } => skips += 1,
                other => panic!("unexpected decision: {other:?}"),
            }
        }
        assert_eq!(continues, 1);
        assert_eq!(skips, 3);

        // Consecutive failures: 1st failure continues, 2nd consecutive failure pauses.
        let f1 = db
            .create_delegation(NewDelegation {
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::SwarmWorker,
                status: DelegationStatus::Failed,
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(
            db.try_claim_continuation(&f1.id, false).unwrap(),
            ContinuationDecision::Continue { iteration: 2, .. }
        ));
        let f2 = db
            .create_delegation(NewDelegation {
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::SwarmWorker,
                status: DelegationStatus::TimedOut,
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(
            db.try_claim_continuation(&f2.id, false).unwrap(),
            ContinuationDecision::Pause { .. }
        ));

        // Reset consecutive failures with a completed delegation? Wait: next completed resets consecutive_failures to 0.
        let c2 = db
            .create_delegation(NewDelegation {
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::SwarmWorker,
                status: DelegationStatus::Completed,
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(
            db.try_claim_continuation(&c2.id, false).unwrap(),
            ContinuationDecision::Continue { iteration: 3, .. }
        ));
        assert_eq!(
            db.get_continuation_policy(&sess.id)
                .unwrap()
                .unwrap()
                .consecutive_failures,
            0
        );

        // Human decision pause
        let h_del = db
            .create_delegation(NewDelegation {
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::Consultation,
                status: DelegationStatus::Completed,
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(
            db.try_claim_continuation(&h_del.id, true).unwrap(),
            ContinuationDecision::Pause { .. }
        ));

        // Max iterations (4th iteration allowed, then 5th pauses)
        let d4 = db
            .create_delegation(NewDelegation {
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::Swarm,
                status: DelegationStatus::Completed,
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(
            db.try_claim_continuation(&d4.id, false).unwrap(),
            ContinuationDecision::Continue { iteration: 4, .. }
        ));
        let d5 = db
            .create_delegation(NewDelegation {
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::Swarm,
                status: DelegationStatus::Completed,
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(
            db.try_claim_continuation(&d5.id, false).unwrap(),
            ContinuationDecision::Pause { .. }
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn continuation_pauses_when_milestone_budget_exceeded() {
        let db = CockpitDb::open_in_memory().unwrap();
        let sess = db
            .create_session(None, Mode::Work, "Budget cont", Some("codex"), Some("gpt-5"))
            .unwrap();
        let ms = db
            .create_milestone(None, Some(&sess.id), "Budgeted cont")
            .unwrap();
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
        db.upsert_continuation_policy(
            &sess.id,
            ContinuationPolicyInput {
                enabled: true,
                max_iterations: 10,
                ..Default::default()
            },
        )
        .unwrap();

        db.record_milestone_usage(NewMilestoneUsageEntry {
            milestone_id: ms.id.clone(),
            provider_id: "codex".into(),
            model_id: "gpt-5".into(),
            role_name: "worker".into(),
            stage: "implementation".into(),
            attempt_status: AttemptStatus::Completed,
            billing_mode: MilestoneBillingMode::MeasuredPayg,
            usage_available: true,
            input_tokens: Some(700),
            output_tokens: Some(300),
            estimated_cost_usd: Some(0.5),
            ..Default::default()
        })
        .unwrap();

        let d = db
            .create_delegation(NewDelegation {
                milestone_id: Some(ms.id.clone()),
                parent_session_id: Some(sess.id.clone()),
                kind: DelegationKind::Swarm,
                status: DelegationStatus::Completed,
                ..Default::default()
            })
            .unwrap();

        assert!(matches!(
            db.try_claim_continuation(&d.id, false).unwrap(),
            ContinuationDecision::Pause { .. }
        ));
    }
}
