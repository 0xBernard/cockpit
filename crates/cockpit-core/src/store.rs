use crate::{migrations, Mode};
pub(crate) mod admission;
pub mod approvals;
pub mod code_index;
pub mod consultations;
pub mod knowledge;
mod model_migration;
pub mod plan;
mod run_summaries;
mod trigger_ledger;
pub use run_summaries::{RunSummary, RunSummaryError, RunSummaryPage, RunSummaryQuery};
pub(crate) mod local_runs;
use rusqlite::{params, Connection, OptionalExtension, Result as SqlResult};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn now_iso() -> String {
    // UTC ISO-8601 timestamp without external datetime crate overhead.
    format_unix_rfc3339(now_unix_secs())
}

pub fn iso_hours_ago(hours: u64) -> String {
    let secs = now_unix_secs().saturating_sub(hours.saturating_mul(3600));
    format_unix_rfc3339(secs)
}

/// Parses a `YYYY-MM-DDTHH:MM:SSZ` UTC timestamp into Unix epoch seconds.
pub fn parse_rfc3339_unix_secs(iso: &str) -> Option<u64> {
    let s = iso.trim();
    if s.len() < 20 || !s.ends_with('Z') {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u64 = s[11..13].parse().ok()?;
    let minute: u64 = s[14..16].parse().ok()?;
    let second: u64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Howard Hinnant's days_from_civil algorithm (inverse of civil_from_days).
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hour * 3600 + minute * 60 + second)
}

fn parse_env_json(raw: Option<String>) -> BTreeMap<String, String> {
    raw.and_then(|s| serde_json::from_str::<BTreeMap<String, String>>(&s).ok())
        .unwrap_or_default()
}

pub fn is_valid_reasoning_effort(effort: &str) -> bool {
    matches!(effort, "low" | "medium" | "high" | "xhigh")
}

fn validate_reasoning_effort(effort: Option<&str>) -> SqlResult<()> {
    match effort {
        None => Ok(()),
        Some(v) if is_valid_reasoning_effort(v) => Ok(()),
        Some(other) => Err(rusqlite::Error::InvalidParameterName(format!(
            "invalid reasoning_effort '{other}'; expected low, medium, high, or xhigh"
        ))),
    }
}

pub(crate) fn format_unix_rfc3339(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil_from_days algorithm (exact UTC Gregorian date).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub fn new_id() -> String {
    Uuid::now_v7().to_string()
}

/// Pure-Rust FIPS 180-4 SHA-256 digest formatted as lowercase hex (zero external crate deps).
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    format!(
        "{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
        h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]
    )
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub memory_rel_path: Option<String>,
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub created_at: String,
    pub last_opened_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionBindingRecord {
    pub id: String,
    pub session_id: String,
    pub provider_id: String,
    pub transport_kind: String,
    pub model_id: String,
    pub provider_session_id: String,
    pub last_synced_msg_seq: i64,
    pub memory_sha256: Option<String>,
    pub created_at: String,
    pub last_used_at: String,
    pub invalidated_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolInvocationRecord {
    pub id: String,
    pub session_id: String,
    pub message_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub is_subagent: bool,
    pub target_provider: Option<String>,
    pub target_model: Option<String>,
    pub target_provider_session_id: Option<String>,
    pub args_json: serde_json::Value,
    pub result_text: Option<String>,
    pub is_error: bool,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub duration_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UsageEventRecord {
    pub id: String,
    pub session_id: String,
    pub message_id: Option<String>,
    pub tool_invocation_id: Option<String>,
    pub workspace_id: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    pub role_kind: String,
    pub mode: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub latency_ms: Option<u64>,
    pub usage_source: String,
    pub raw_usage_json: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MessageRecord {
    pub id: String,
    pub session_id: String,
    pub seq: i64,
    pub role: String,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub content_md: String,
    pub reasoning_md: Option<String>,
    pub attachments_json: String,
    pub stop_reason: Option<String>,
    pub created_at: String,
    pub tool_invocations: Vec<ToolInvocationRecord>,
    pub usage: Option<UsageEventRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub workspace_id: Option<String>,
    pub mode: String,
    pub title: String,
    pub status: String,
    pub active_provider: Option<String>,
    pub active_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    pub message_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_cleaned_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub workspace_id: Option<String>,
    pub mode: String,
    pub title: String,
    pub active_provider: Option<String>,
    pub active_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_cleaned_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub messages: Vec<MessageRecord>,
    pub bindings: Vec<SessionBindingRecord>,
}

/// The final usage report for this exact assistant message. Exclude tool calls
/// and provider-specific raw payloads from workflow snapshots and events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStepUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub usage_source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStepRunRecord {
    pub id: String,
    pub run_id: String,
    pub session_id: String,
    pub step_idx: usize,
    pub step_id: String,
    pub step_title: String,
    pub step_kind: String,
    pub attempt: u32,
    pub is_escalation: bool,
    pub revise_to_step_id: Option<String>,
    pub status: String,
    pub gate_revision: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_form: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_payload_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_answer_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_dir: Option<String>,
    #[serde(default)]
    pub side_effecting: bool,
    pub user_message_id: Option<String>,
    pub assistant_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_output_md: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<WorkflowStepUsage>,
    pub provider_session_id: Option<String>,
    pub decision: Option<String>,
    pub decision_note: Option<String>,
    pub check_command: Option<String>,
    pub check_exit_code: Option<i32>,
    pub check_output: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowRunRecord {
    #[serde(default)]
    pub revision: i64,
    pub id: String,
    pub session_id: String,
    pub workspace_id: String,
    pub workflow_id: String,
    pub workflow_title: String,
    pub definition_json: String,
    pub definition_sha256: String,
    pub user_goal: String,
    pub approved_plan_md: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_dedupe_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_payload_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_cleanup: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_ttl_hours: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_cleaned_at: Option<String>,
    pub status: String,
    pub current_step_idx: usize,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub steps: Vec<WorkflowStepRunRecord>,
}

/// Unified summary record for a tracked session or workflow-run worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeEntryRecord {
    pub owner_kind: String,
    pub owner_id: String,
    pub owner_status: String,
    pub workspace_id: String,
    pub workspace_name: String,
    pub workspace_root: String,
    pub worktree_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_cleanup: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_ttl_hours: Option<u64>,
    pub worktree_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_cleaned_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenGateRecord {
    pub gate_id: String,
    pub gate_revision: i64,
    pub run_id: String,
    pub workflow_id: String,
    pub workflow_title: String,
    pub workspace_id: String,
    pub workspace_name: String,
    pub step_id: String,
    pub step_title: String,
    pub is_escalation: bool,
    pub revise_to_step_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_form: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_payload_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_dir: Option<String>,
    pub check_command: Option<String>,
    pub check_exit_code: Option<i32>,
    pub check_output: Option<String>,
    pub started_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerStateRecord {
    pub trigger_id: String,
    pub dedupe_key: String,
    pub watermark_json: Option<String>,
    pub last_checked_at: String,
    pub last_fired_at: Option<String>,
    pub last_run_id: Option<String>,
    pub last_error: Option<String>,
}

pub struct CockpitDb {
    conn: Mutex<Connection>,
}

impl CockpitDb {
    pub fn open(path: impl AsRef<Path>) -> SqlResult<Self> {
        if let Some(parent) = path.as_ref().parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut conn = Connection::open(path)?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        migrations::migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn open_in_memory() -> SqlResult<Self> {
        let mut conn = Connection::open_in_memory()?;
        migrations::migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    #[cfg(test)]
    pub(crate) fn exec_batch_for_test(&self, sql: &str) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(sql)
    }

    fn map_workspace_row(r: &rusqlite::Row<'_>) -> SqlResult<WorkspaceRecord> {
        Ok(WorkspaceRecord {
            id: r.get(0)?,
            name: r.get(1)?,
            root_path: r.get(2)?,
            memory_rel_path: r.get(3)?,
            default_provider: r.get(4)?,
            default_model: r.get(5)?,
            env: parse_env_json(r.get(6)?),
            created_at: r.get(7)?,
            last_opened_at: r.get(8)?,
        })
    }

    pub fn list_workspaces(&self) -> SqlResult<Vec<WorkspaceRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, root_path, memory_rel_path, default_provider, default_model, env_json, created_at, last_opened_at
             FROM workspaces ORDER BY COALESCE(last_opened_at, created_at) DESC",
        )?;
        let rows = stmt
            .query_map([], Self::map_workspace_row)?
            .collect::<SqlResult<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_workspace(&self, workspace_id: &str) -> SqlResult<Option<WorkspaceRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, name, root_path, memory_rel_path, default_provider, default_model, env_json, created_at, last_opened_at
             FROM workspaces WHERE id = ?1",
            params![workspace_id],
            Self::map_workspace_row,
        )
        .optional()
    }

    pub fn get_session_meta(&self, session_id: &str) -> SqlResult<Option<SessionMeta>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT s.id, s.workspace_id, s.mode, s.title, s.status, s.active_provider, s.active_model,
                    s.reasoning_effort,
                    (SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id),
                    s.worktree_path, s.worktree_branch, s.worktree_base_ref, s.worktree_status, s.worktree_cleaned_at
             FROM sessions s
             WHERE s.id = ?1",
            params![session_id],
            |r| {
                Ok(SessionMeta {
                    id: r.get(0)?,
                    workspace_id: r.get(1)?,
                    mode: r.get(2)?,
                    title: r.get(3)?,
                    status: r.get(4)?,
                    active_provider: r.get(5)?,
                    active_model: r.get(6)?,
                    reasoning_effort: r.get(7)?,
                    message_count: r.get(8)?,
                    worktree_path: r.get(9)?,
                    worktree_branch: r.get(10)?,
                    worktree_base_ref: r.get(11)?,
                    worktree_status: r.get(12)?,
                    worktree_cleaned_at: r.get(13)?,
                })
            },
        )
        .optional()
    }

    /// Marks sessions left in `'streaming'` after an unexpected shutdown as `'idle'`
    /// and tags any unfinished assistant messages with `stop_reason = 'interrupted'`.
    pub fn recover_interrupted_sessions(&self) -> SqlResult<usize> {
        let mut conn = self.conn.lock().unwrap();
        let now = now_iso();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE messages
             SET stop_reason = 'interrupted'
             WHERE role = 'assistant'
               AND stop_reason IS NULL
               AND session_id IN (SELECT id FROM sessions WHERE status = 'streaming')",
            [],
        )?;
        let recovered = tx.execute(
            "UPDATE sessions SET status = 'idle', updated_at = ?1 WHERE status = 'streaming'",
            params![&now],
        )?;
        tx.commit()?;
        Ok(recovered)
    }

    pub fn upsert_workspace(
        &self,
        name: &str,
        root_path: &str,
        default_provider: Option<&str>,
        default_model: Option<&str>,
    ) -> SqlResult<WorkspaceRecord> {
        self.upsert_workspace_with_env(name, root_path, default_provider, default_model, None)
    }

    pub fn upsert_workspace_with_env(
        &self,
        name: &str,
        root_path: &str,
        default_provider: Option<&str>,
        default_model: Option<&str>,
        env: Option<&BTreeMap<String, String>>,
    ) -> SqlResult<WorkspaceRecord> {
        model_migration::validate_choice(default_provider, default_model)?;
        let conn = self.conn.lock().unwrap();
        let now = now_iso();
        if let Some(existing_id) = conn
            .query_row(
                "SELECT id FROM workspaces WHERE root_path = ?1",
                params![root_path],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            if let Some(env_map) = env {
                let env_json = serde_json::to_string(env_map).unwrap_or_else(|_| "{}".into());
                conn.execute(
                    "UPDATE workspaces SET name = ?1, env_json = ?2, last_opened_at = ?3 WHERE id = ?4",
                    params![name, &env_json, &now, &existing_id],
                )?;
            } else {
                conn.execute(
                    "UPDATE workspaces SET name = ?1, last_opened_at = ?2 WHERE id = ?3",
                    params![name, &now, &existing_id],
                )?;
            }
            return conn.query_row(
                "SELECT id, name, root_path, memory_rel_path, default_provider, default_model, env_json, created_at, last_opened_at
                 FROM workspaces WHERE id = ?1",
                params![existing_id],
                Self::map_workspace_row,
            );
        }

        let id = new_id();
        let env_map = env.cloned().unwrap_or_default();
        let env_json = serde_json::to_string(&env_map).unwrap_or_else(|_| "{}".into());
        conn.execute(
            "INSERT INTO workspaces (id, name, root_path, memory_rel_path, default_provider, default_model, env_json, created_at, last_opened_at)
             VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?7)",
            params![&id, name, root_path, default_provider, default_model, &env_json, &now],
        )?;
        Ok(WorkspaceRecord {
            id,
            name: name.into(),
            root_path: root_path.into(),
            memory_rel_path: None,
            default_provider: default_provider.map(String::from),
            default_model: default_model.map(String::from),
            env: env_map,
            created_at: now.clone(),
            last_opened_at: Some(now),
        })
    }

    pub fn update_workspace(
        &self,
        workspace_id: &str,
        name: Option<&str>,
        default_provider: Option<Option<&str>>,
        default_model: Option<Option<&str>>,
        env: Option<&BTreeMap<String, String>>,
    ) -> SqlResult<Option<WorkspaceRecord>> {
        model_migration::validate_choice(default_provider.flatten(), default_model.flatten())?;
        let conn = self.conn.lock().unwrap();
        let Some(existing) = conn
            .query_row(
                "SELECT id, name, root_path, memory_rel_path, default_provider, default_model, env_json, created_at, last_opened_at
                 FROM workspaces WHERE id = ?1",
                params![workspace_id],
                Self::map_workspace_row,
            )
            .optional()?
        else {
            return Ok(None);
        };
        let next_name = name.unwrap_or(&existing.name);
        let next_provider = match default_provider {
            Some(v) => v.map(String::from),
            None => existing.default_provider,
        };
        let next_model = match default_model {
            Some(v) => v.map(String::from),
            None => existing.default_model,
        };
        let next_env = env.cloned().unwrap_or(existing.env);
        let next_env_json = serde_json::to_string(&next_env).unwrap_or_else(|_| "{}".into());
        conn.execute(
            "UPDATE workspaces
             SET name = ?1, default_provider = ?2, default_model = ?3, env_json = ?4
             WHERE id = ?5",
            params![
                next_name,
                next_provider.as_deref(),
                next_model.as_deref(),
                &next_env_json,
                workspace_id
            ],
        )?;
        conn.query_row(
            "SELECT id, name, root_path, memory_rel_path, default_provider, default_model, env_json, created_at, last_opened_at
             FROM workspaces WHERE id = ?1",
            params![workspace_id],
            Self::map_workspace_row,
        )
        .optional()
    }

    pub fn update_workspace_env(
        &self,
        workspace_id: &str,
        env: &BTreeMap<String, String>,
    ) -> SqlResult<Option<WorkspaceRecord>> {
        self.update_workspace(workspace_id, None, None, None, Some(env))
    }

    pub fn create_session(
        &self,
        workspace_id: Option<&str>,
        mode: Mode,
        title: &str,
        active_provider: Option<&str>,
        active_model: Option<&str>,
    ) -> SqlResult<SessionRecord> {
        self.create_session_with_id(
            None,
            workspace_id,
            mode,
            title,
            active_provider,
            active_model,
        )
    }

    pub fn create_session_with_id(
        &self,
        id_override: Option<&str>,
        workspace_id: Option<&str>,
        mode: Mode,
        title: &str,
        active_provider: Option<&str>,
        active_model: Option<&str>,
    ) -> SqlResult<SessionRecord> {
        self.create_session_with_effort(
            id_override,
            workspace_id,
            mode,
            title,
            active_provider,
            active_model,
            None,
        )
    }

    pub fn create_session_with_effort(
        &self,
        id_override: Option<&str>,
        workspace_id: Option<&str>,
        mode: Mode,
        title: &str,
        active_provider: Option<&str>,
        active_model: Option<&str>,
        reasoning_effort: Option<&str>,
    ) -> SqlResult<SessionRecord> {
        model_migration::validate_choice(active_provider, active_model)?;
        validate_reasoning_effort(reasoning_effort)?;
        let conn = self.conn.lock().unwrap();
        let id = id_override.map(String::from).unwrap_or_else(new_id);
        let now = now_iso();
        let mode_str = match mode {
            Mode::Chat => "chat",
            Mode::Work => "work",
        };
        conn.execute(
            "INSERT INTO sessions (id, workspace_id, mode, title, active_provider, active_model, reasoning_effort, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'idle', ?8, ?8)",
            params![&id, workspace_id, mode_str, title, active_provider, active_model, reasoning_effort, &now],
        )?;
        Ok(SessionRecord {
            id,
            workspace_id: workspace_id.map(String::from),
            mode: mode_str.into(),
            title: title.into(),
            active_provider: active_provider.map(String::from),
            active_model: active_model.map(String::from),
            reasoning_effort: reasoning_effort.map(String::from),
            status: "idle".into(),
            worktree_path: None,
            worktree_branch: None,
            worktree_base_ref: None,
            worktree_status: None,
            worktree_cleaned_at: None,
            created_at: now.clone(),
            updated_at: now,
            messages: Vec::new(),
            bindings: Vec::new(),
        })
    }

    pub fn set_session_worktree(
        &self,
        session_id: &str,
        worktree_path: &str,
        worktree_branch: Option<&str>,
        worktree_base_ref: &str,
        worktree_status: &str,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions
             SET worktree_path = ?1, worktree_branch = ?2, worktree_base_ref = ?3,
                 worktree_status = ?4, worktree_cleaned_at = NULL, updated_at = ?5
             WHERE id = ?6",
            params![
                worktree_path,
                worktree_branch,
                worktree_base_ref,
                worktree_status,
                now_iso(),
                session_id
            ],
        )?;
        Ok(())
    }

    pub fn update_session_worktree_status(
        &self,
        session_id: &str,
        status: &str,
        cleaned_at: Option<&str>,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions
             SET worktree_status = ?1, worktree_cleaned_at = ?2, updated_at = ?3
             WHERE id = ?4",
            params![status, cleaned_at, now_iso(), session_id],
        )?;
        Ok(())
    }

    pub fn rename_session(&self, session_id: &str, title: &str) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
            params![title, now_iso(), session_id],
        )?;
        Ok(())
    }

    pub fn update_session_model(
        &self,
        session_id: &str,
        provider_id: &str,
        model_id: &str,
    ) -> SqlResult<()> {
        model_migration::validate_choice(Some(provider_id), Some(model_id))?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET active_provider = ?1, active_model = ?2, updated_at = ?3 WHERE id = ?4",
            params![provider_id, model_id, now_iso(), session_id],
        )?;
        Ok(())
    }

    pub fn update_session_effort(
        &self,
        session_id: &str,
        reasoning_effort: Option<&str>,
    ) -> SqlResult<()> {
        validate_reasoning_effort(reasoning_effort)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET reasoning_effort = ?1, updated_at = ?2 WHERE id = ?3",
            params![reasoning_effort, now_iso(), session_id],
        )?;
        Ok(())
    }

    pub fn update_session_mode(
        &self,
        session_id: &str,
        mode: Mode,
        workspace_id: Option<&str>,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        let mode_str = match mode {
            Mode::Chat => "chat",
            Mode::Work => "work",
        };
        conn.execute(
            "UPDATE sessions SET mode = ?1, workspace_id = ?2, updated_at = ?3 WHERE id = ?4",
            params![mode_str, workspace_id, now_iso(), session_id],
        )?;
        Ok(())
    }

    pub fn set_session_status(&self, session_id: &str, status: &str) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status, now_iso(), session_id],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, session_id: &str) -> SqlResult<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM workflow_step_runs WHERE session_id = ?1",
            params![session_id],
        )?;
        tx.execute(
            "DELETE FROM workflow_runs WHERE session_id = ?1",
            params![session_id],
        )?;
        tx.execute(
            "DELETE FROM usage_events WHERE session_id = ?1",
            params![session_id],
        )?;
        tx.execute(
            "DELETE FROM tool_invocations WHERE session_id = ?1",
            params![session_id],
        )?;
        tx.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session_id],
        )?;
        tx.execute(
            "DELETE FROM session_bindings WHERE session_id = ?1",
            params![session_id],
        )?;
        tx.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn append_message(
        &self,
        session_id: &str,
        role: &str,
        provider_id: Option<&str>,
        model_id: Option<&str>,
        content_md: &str,
        attachments_json: &str,
    ) -> SqlResult<MessageRecord> {
        let conn = self.conn.lock().unwrap();
        let next_seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM messages WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )?;
        let id = new_id();
        let now = now_iso();
        conn.execute(
            "INSERT INTO messages (id, session_id, seq, role, provider_id, model_id, content_md, reasoning_md, attachments_json, stop_reason, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, NULL, ?9)",
            params![&id, session_id, next_seq, role, provider_id, model_id, content_md, attachments_json, &now],
        )?;
        conn.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![&now, session_id],
        )?;
        Ok(MessageRecord {
            id,
            session_id: session_id.into(),
            seq: next_seq,
            role: role.into(),
            provider_id: provider_id.map(String::from),
            model_id: model_id.map(String::from),
            content_md: content_md.into(),
            reasoning_md: None,
            attachments_json: attachments_json.into(),
            stop_reason: None,
            created_at: now,
            tool_invocations: Vec::new(),
            usage: None,
        })
    }

    /// Read only the bounded tail required to catch up a driver. Never replay tool outputs.
    pub fn driver_history(
        &self,
        id: &str,
        after: i64,
        before: i64,
    ) -> SqlResult<Vec<crate::HistoryMessage>> {
        self.driver_history_preview(id, after, before)
            .map(|(messages, _)| messages)
    }

    /// The flag is true only if another eligible message would exceed a limit.
    pub fn driver_history_preview(
        &self,
        id: &str,
        after: i64,
        before: i64,
    ) -> SqlResult<(Vec<crate::HistoryMessage>, bool)> {
        let conn = self.conn.lock().unwrap();
        let mut stmt=conn.prepare_cached("SELECT role,content_md FROM messages WHERE session_id=?1 AND seq>?2 AND seq<?3 AND role IN ('user','assistant') AND content_md!='' ORDER BY seq DESC LIMIT ?4")?;
        let mut rows = stmt.query(params![
            id,
            after,
            before,
            crate::turn::MAX_HISTORY_MESSAGES + 1
        ])?;
        let mut truncated = false;
        let mut remaining = crate::turn::MAX_HISTORY_CHARS;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            if out.len() == crate::turn::MAX_HISTORY_MESSAGES {
                truncated = true;
                break;
            }
            let content: String = row.get(1)?;
            let len = content.chars().take(remaining + 1).count();
            if len > remaining {
                truncated = true;
                break;
            }
            remaining -= len;
            let role = if row.get::<_, String>(0)? == "user" {
                crate::HistoryRole::User
            } else {
                crate::HistoryRole::Assistant
            };
            out.push(crate::HistoryMessage { role, content });
        }
        out.reverse();
        Ok((out, truncated))
    }

    pub fn list_session_messages(&self, session_id: &str) -> SqlResult<Vec<(String, String, i64)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT role, content_md, seq FROM messages WHERE session_id = ?1 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        rows.collect()
    }

    pub fn update_assistant_message(
        &self,
        message_id: &str,
        content_md: &str,
        reasoning_md: Option<&str>,
        stop_reason: Option<&str>,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE messages SET content_md = ?1, reasoning_md = ?2, stop_reason = ?3 WHERE id = ?4",
            params![content_md, reasoning_md, stop_reason, message_id],
        )?;
        Ok(())
    }

    pub fn get_active_binding(
        &self,
        session_id: &str,
        provider_id: &str,
        transport_kind: &str,
        model_id: &str,
    ) -> SqlResult<Option<SessionBindingRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, session_id, provider_id, transport_kind, model_id, provider_session_id,
                    last_synced_msg_seq, memory_sha256, created_at, last_used_at, invalidated_at
             FROM session_bindings
             WHERE session_id = ?1 AND provider_id = ?2 AND transport_kind = ?3 AND model_id = ?4 AND invalidated_at IS NULL",
            params![session_id, provider_id, transport_kind, model_id],
            |r| {
                Ok(SessionBindingRecord {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    provider_id: r.get(2)?,
                    transport_kind: r.get(3)?,
                    model_id: r.get(4)?,
                    provider_session_id: r.get(5)?,
                    last_synced_msg_seq: r.get(6)?,
                    memory_sha256: r.get(7)?,
                    created_at: r.get(8)?,
                    last_used_at: r.get(9)?,
                    invalidated_at: r.get(10)?,
                })
            },
        )
        .optional()
    }

    pub fn upsert_session_binding(
        &self,
        session_id: &str,
        provider_id: &str,
        transport_kind: &str,
        model_id: &str,
        provider_session_id: &str,
        last_synced_msg_seq: i64,
    ) -> SqlResult<SessionBindingRecord> {
        model_migration::validate_choice(Some(provider_id), Some(model_id))?;
        model_migration::validate_choice(Some(transport_kind), None)?;
        self.validate_provider_session(provider_session_id)
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let conn = self.conn.lock().unwrap();
        let now = now_iso();
        if let Some(existing_id) = conn
            .query_row(
                "SELECT id FROM session_bindings
                 WHERE session_id = ?1 AND provider_id = ?2 AND transport_kind = ?3 AND model_id = ?4 AND invalidated_at IS NULL",
                params![session_id, provider_id, transport_kind, model_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            conn.execute(
                "UPDATE session_bindings SET provider_session_id = ?1, last_synced_msg_seq = ?2, last_used_at = ?3 WHERE id = ?4",
                params![provider_session_id, last_synced_msg_seq, &now, &existing_id],
            )?;
            return conn.query_row(
                "SELECT id, session_id, provider_id, transport_kind, model_id, provider_session_id,
                        last_synced_msg_seq, memory_sha256, created_at, last_used_at, invalidated_at
                 FROM session_bindings WHERE id = ?1",
                params![existing_id],
                |r| {
                    Ok(SessionBindingRecord {
                        id: r.get(0)?,
                        session_id: r.get(1)?,
                        provider_id: r.get(2)?,
                        transport_kind: r.get(3)?,
                        model_id: r.get(4)?,
                        provider_session_id: r.get(5)?,
                        last_synced_msg_seq: r.get(6)?,
                        memory_sha256: r.get(7)?,
                        created_at: r.get(8)?,
                        last_used_at: r.get(9)?,
                        invalidated_at: r.get(10)?,
                    })
                },
            );
        }

        let id = new_id();
        conn.execute(
            "INSERT INTO session_bindings (id, session_id, provider_id, transport_kind, model_id, provider_session_id, last_synced_msg_seq, memory_sha256, created_at, last_used_at, invalidated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, ?8, NULL)",
            params![&id, session_id, provider_id, transport_kind, model_id, provider_session_id, last_synced_msg_seq, &now],
        )?;
        Ok(SessionBindingRecord {
            id,
            session_id: session_id.into(),
            provider_id: provider_id.into(),
            transport_kind: transport_kind.into(),
            model_id: model_id.into(),
            provider_session_id: provider_session_id.into(),
            last_synced_msg_seq,
            memory_sha256: None,
            created_at: now.clone(),
            last_used_at: now,
            invalidated_at: None,
        })
    }

    pub fn invalidate_binding(&self, binding_id: &str) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE session_bindings SET invalidated_at = ?1 WHERE id = ?2",
            params![now_iso(), binding_id],
        )?;
        Ok(())
    }

    pub fn record_tool_start(
        &self,
        session_id: &str,
        message_id: &str,
        call_id: &str,
        tool_name: &str,
        is_subagent: bool,
        args_json: &serde_json::Value,
    ) -> SqlResult<String> {
        let conn = self.conn.lock().unwrap();
        let id = new_id();
        let now = now_iso();
        conn.execute(
            "INSERT INTO tool_invocations (id, session_id, message_id, parent_invocation_id, call_id, tool_name, is_subagent, args_json, is_error, started_at)
             VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, 0, ?8)",
            params![
                &id,
                session_id,
                message_id,
                call_id,
                tool_name,
                if is_subagent { 1 } else { 0 },
                args_json.to_string(),
                &now
            ],
        )?;
        Ok(id)
    }

    pub fn close_unfinished_tools(&self, message: &str) -> SqlResult<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE tool_invocations SET ended_at=?1,is_error=1,result_text='Turn interrupted' WHERE message_id=?2 AND ended_at IS NULL",
            params![now_iso(),message],
        )?;
        Ok(())
    }

    pub fn record_tool_result(
        &self,
        session_id: &str,
        message_id: &str,
        call_id: &str,
        output: &str,
        is_error: bool,
        duration_ms: Option<u64>,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tool_invocations SET result_text = ?1, is_error = ?2, ended_at = ?3, duration_ms = ?4
             WHERE session_id = ?5 AND message_id = ?6 AND call_id = ?7",
            params![
                output,
                if is_error { 1 } else { 0 },
                now_iso(),
                duration_ms.map(|d| d as i64),
                session_id,
                message_id,
                call_id
            ],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_usage_event(
        &self,
        session_id: &str,
        message_id: Option<&str>,
        workspace_id: Option<&str>,
        provider_id: &str,
        model_id: &str,
        role_kind: &str,
        mode: Mode,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cache_read_tokens: Option<u64>,
        cache_write_tokens: Option<u64>,
        reasoning_tokens: Option<u64>,
        latency_ms: Option<u64>,
        usage_source: &str,
        raw_usage_json: Option<&serde_json::Value>,
    ) -> SqlResult<UsageEventRecord> {
        let conn = self.conn.lock().unwrap();
        let id = new_id();
        let now = now_iso();
        let mode_str = match mode {
            Mode::Chat => "chat",
            Mode::Work => "work",
        };
        let raw_str = raw_usage_json.map(|v| v.to_string());
        conn.execute(
            "INSERT INTO usage_events (
                id, session_id, message_id, tool_invocation_id, workspace_id,
                provider_id, model_id, role_kind, mode,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
                latency_ms, usage_source, raw_usage_json, created_at
             ) VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                &id,
                session_id,
                message_id,
                workspace_id,
                provider_id,
                model_id,
                role_kind,
                mode_str,
                input_tokens.map(|v| v as i64),
                output_tokens.map(|v| v as i64),
                cache_read_tokens.map(|v| v as i64),
                cache_write_tokens.map(|v| v as i64),
                reasoning_tokens.map(|v| v as i64),
                latency_ms.map(|v| v as i64),
                usage_source,
                raw_str.as_deref(),
                &now
            ],
        )?;
        Ok(UsageEventRecord {
            id,
            session_id: session_id.into(),
            message_id: message_id.map(String::from),
            tool_invocation_id: None,
            workspace_id: workspace_id.map(String::from),
            provider_id: provider_id.into(),
            model_id: model_id.into(),
            role_kind: role_kind.into(),
            mode: mode_str.into(),
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens,
            latency_ms,
            usage_source: usage_source.into(),
            raw_usage_json: raw_str,
            created_at: now,
        })
    }

    pub fn list_usage_events(&self) -> SqlResult<Vec<UsageEventRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, session_id, message_id, tool_invocation_id, workspace_id,
                    provider_id, model_id, role_kind, mode,
                    input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
                    latency_ms, usage_source, raw_usage_json, created_at
             FROM usage_events ORDER BY created_at DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(UsageEventRecord {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    message_id: r.get(2)?,
                    tool_invocation_id: r.get(3)?,
                    workspace_id: r.get(4)?,
                    provider_id: r.get(5)?,
                    model_id: r.get(6)?,
                    role_kind: r.get(7)?,
                    mode: r.get(8)?,
                    input_tokens: r.get::<_, Option<i64>>(9)?.map(|v| v as u64),
                    output_tokens: r.get::<_, Option<i64>>(10)?.map(|v| v as u64),
                    cache_read_tokens: r.get::<_, Option<i64>>(11)?.map(|v| v as u64),
                    cache_write_tokens: r.get::<_, Option<i64>>(12)?.map(|v| v as u64),
                    reasoning_tokens: r.get::<_, Option<i64>>(13)?.map(|v| v as u64),
                    latency_ms: r.get::<_, Option<i64>>(14)?.map(|v| v as u64),
                    usage_source: r.get(15)?,
                    raw_usage_json: r.get(16)?,
                    created_at: r.get(17)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?;
        Ok(rows)
    }

    fn map_session_row(r: &rusqlite::Row<'_>) -> SqlResult<SessionRecord> {
        Ok(SessionRecord {
            id: r.get(0)?,
            workspace_id: r.get(1)?,
            mode: r.get(2)?,
            title: r.get(3)?,
            active_provider: r.get(4)?,
            active_model: r.get(5)?,
            reasoning_effort: r.get(6)?,
            status: r.get(7)?,
            worktree_path: r.get(8)?,
            worktree_branch: r.get(9)?,
            worktree_base_ref: r.get(10)?,
            worktree_status: r.get(11)?,
            worktree_cleaned_at: r.get(12)?,
            created_at: r.get(13)?,
            updated_at: r.get(14)?,
            messages: Vec::new(),
            bindings: Vec::new(),
        })
    }

    pub fn get_session(&self, session_id: &str) -> SqlResult<Option<SessionRecord>> {
        let conn = self.conn.lock().unwrap();
        let Some(mut session) = conn
            .query_row(
                "SELECT id, workspace_id, mode, title, active_provider, active_model, reasoning_effort, status,
                        worktree_path, worktree_branch, worktree_base_ref, worktree_status, worktree_cleaned_at,
                        created_at, updated_at
                 FROM sessions WHERE id = ?1",
                params![session_id],
                Self::map_session_row,
            )
            .optional()?
        else {
            return Ok(None);
        };
        Self::load_session_children_locked(&conn, &mut session)?;
        Ok(Some(session))
    }

    pub fn list_sessions(&self) -> SqlResult<Vec<SessionRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut s_stmt = conn.prepare(
            "SELECT id, workspace_id, mode, title, active_provider, active_model, reasoning_effort, status,
                    worktree_path, worktree_branch, worktree_base_ref, worktree_status, worktree_cleaned_at,
                    created_at, updated_at
             FROM sessions WHERE NOT (title LIKE 'Swarm · @%' AND EXISTS
             (SELECT 1 FROM board_cards WHERE board_cards.session_id=sessions.id))
             ORDER BY updated_at DESC",
        )?;
        let mut sessions = s_stmt
            .query_map([], Self::map_session_row)?
            .collect::<SqlResult<Vec<_>>>()?;

        for session in &mut sessions {
            Self::load_session_children_locked(&conn, session)?;
        }

        Ok(sessions)
    }

    fn load_session_children_locked(
        conn: &Connection,
        session: &mut SessionRecord,
    ) -> SqlResult<()> {
        {
            // Load bindings
            let mut b_stmt = conn.prepare(
                "SELECT id, session_id, provider_id, transport_kind, model_id, provider_session_id,
                        last_synced_msg_seq, memory_sha256, created_at, last_used_at, invalidated_at
                 FROM session_bindings WHERE session_id = ?1 ORDER BY last_used_at DESC",
            )?;
            session.bindings = b_stmt
                .query_map(params![&session.id], |r| {
                    Ok(SessionBindingRecord {
                        id: r.get(0)?,
                        session_id: r.get(1)?,
                        provider_id: r.get(2)?,
                        transport_kind: r.get(3)?,
                        model_id: r.get(4)?,
                        provider_session_id: r.get(5)?,
                        last_synced_msg_seq: r.get(6)?,
                        memory_sha256: r.get(7)?,
                        created_at: r.get(8)?,
                        last_used_at: r.get(9)?,
                        invalidated_at: r.get(10)?,
                    })
                })?
                .collect::<SqlResult<Vec<_>>>()?;

            // Load messages
            let mut m_stmt = conn.prepare(
                "SELECT id, session_id, seq, role, provider_id, model_id, content_md, reasoning_md, attachments_json, stop_reason, created_at
                 FROM messages WHERE session_id = ?1 ORDER BY seq ASC",
            )?;
            let mut messages = m_stmt
                .query_map(params![&session.id], |r| {
                    Ok(MessageRecord {
                        id: r.get(0)?,
                        session_id: r.get(1)?,
                        seq: r.get(2)?,
                        role: r.get(3)?,
                        provider_id: r.get(4)?,
                        model_id: r.get(5)?,
                        content_md: r.get(6)?,
                        reasoning_md: r.get(7)?,
                        attachments_json: r.get(8)?,
                        stop_reason: r.get(9)?,
                        created_at: r.get(10)?,
                        tool_invocations: Vec::new(),
                        usage: None,
                    })
                })?
                .collect::<SqlResult<Vec<_>>>()?;

            for msg in &mut messages {
                let mut t_stmt = conn.prepare_cached(
                    "SELECT id, session_id, message_id, call_id, tool_name, is_subagent,
                            target_provider, target_model, target_provider_session_id,
                            args_json, result_text, is_error, started_at, ended_at, duration_ms
                     FROM tool_invocations WHERE session_id = ?1 AND message_id = ?2 ORDER BY started_at ASC",
                )?;
                msg.tool_invocations = t_stmt
                    .query_map(params![&msg.session_id, &msg.id], |r| {
                        let args_raw: String = r.get(9)?;
                        Ok(ToolInvocationRecord {
                            id: r.get(0)?,
                            session_id: r.get(1)?,
                            message_id: r.get(2)?,
                            call_id: r.get(3)?,
                            tool_name: r.get(4)?,
                            is_subagent: r.get::<_, i64>(5)? != 0,
                            target_provider: r.get(6)?,
                            target_model: r.get(7)?,
                            target_provider_session_id: r.get(8)?,
                            args_json: serde_json::from_str(&args_raw)
                                .unwrap_or_else(|_| serde_json::Value::Object(Default::default())),
                            result_text: r.get(10)?,
                            is_error: r.get::<_, i64>(11)? != 0,
                            started_at: r.get(12)?,
                            ended_at: r.get(13)?,
                            duration_ms: r.get(14)?,
                        })
                    })?
                    .collect::<SqlResult<Vec<_>>>()?;

                msg.usage = conn
                    .prepare_cached(
                        "SELECT id, session_id, message_id, tool_invocation_id, workspace_id,
                                provider_id, model_id, role_kind, mode,
                                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
                                latency_ms, usage_source, raw_usage_json, created_at
                         FROM usage_events WHERE message_id = ?1 AND tool_invocation_id IS NULL
                         ORDER BY role_kind ASC LIMIT 1",
                    )?
                    .query_row(
                        params![&msg.id],
                        |r| {
                            Ok(UsageEventRecord {
                                id: r.get(0)?,
                                session_id: r.get(1)?,
                                message_id: r.get(2)?,
                                tool_invocation_id: r.get(3)?,
                                workspace_id: r.get(4)?,
                                provider_id: r.get(5)?,
                                model_id: r.get(6)?,
                                role_kind: r.get(7)?,
                                mode: r.get(8)?,
                                input_tokens: r.get::<_, Option<i64>>(9)?.map(|v| v as u64),
                                output_tokens: r.get::<_, Option<i64>>(10)?.map(|v| v as u64),
                                cache_read_tokens: r.get::<_, Option<i64>>(11)?.map(|v| v as u64),
                                cache_write_tokens: r.get::<_, Option<i64>>(12)?.map(|v| v as u64),
                                reasoning_tokens: r.get::<_, Option<i64>>(13)?.map(|v| v as u64),
                                latency_ms: r.get::<_, Option<i64>>(14)?.map(|v| v as u64),
                                usage_source: r.get(15)?,
                                raw_usage_json: r.get(16)?,
                                created_at: r.get(17)?,
                            })
                        },
                    )
                    .optional()?;
            }

            session.messages = messages;
        }

        Ok(())
    }

    pub fn get_message_content(&self, message_id: &str) -> SqlResult<Option<String>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT content_md FROM messages WHERE id = ?1",
            params![message_id],
            |r| r.get(0),
        )
        .optional()
    }

    /// Marks workflow runs left in `'running'` after an unexpected shutdown as `'interrupted'`
    /// (for non-side-effecting steps) or `'unknown'` (when an in-flight step has `side_effecting = 1`),
    /// while leaving `'awaiting_decision'` gate runs untouched so mid-gate restarts lose nothing.
    pub fn recover_interrupted_workflow_runs(&self) -> SqlResult<usize> {
        let mut conn = self.conn.lock().unwrap();
        let now = now_iso();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE workflow_step_runs
             SET status = 'unknown', ended_at = ?1
             WHERE status = 'running'
               AND side_effecting = 1
               AND run_id IN (SELECT id FROM workflow_runs WHERE status = 'running')",
            params![&now],
        )?;
        tx.execute(
            "UPDATE workflow_step_runs
             SET status = 'interrupted', ended_at = ?1
             WHERE status = 'running'
               AND side_effecting = 0
               AND run_id IN (SELECT id FROM workflow_runs WHERE status = 'running')",
            params![&now],
        )?;
        // Startup runs under the exclusive daemon lock. No process holds
        // survive a restart, but unresolved workflow links are durable.
        tx.execute("DELETE FROM writer_holds", [])?;
        tx.execute("DELETE FROM writer_links WHERE NOT EXISTS(SELECT 1 FROM workflow_runs WHERE id=run_id)",[])?;
        let recovered_unknown = tx.execute(
            "UPDATE workflow_runs
             SET status = 'unknown', updated_at = ?1
             WHERE status = 'running'
               AND EXISTS (
                   SELECT 1 FROM workflow_step_runs wsr
                   WHERE wsr.run_id = workflow_runs.id AND wsr.status = 'unknown'
               )",
            params![&now],
        )?;
        let recovered_interrupted = tx.execute(
            "UPDATE workflow_runs
             SET status = 'interrupted', updated_at = ?1
             WHERE status = 'running'",
            params![&now],
        )?;
        tx.commit()?;
        Ok(recovered_unknown + recovered_interrupted)
    }

    pub fn has_blocking_workflow_run(&self, session_id: &str) -> SqlResult<bool> {
        let conn = self.conn.lock().unwrap();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM workflow_runs
                 WHERE session_id = ?1 AND status IN ('running', 'awaiting_decision', 'unknown')
                 LIMIT 1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn has_blocking_workflow_run_excluding(
        &self,
        session_id: &str,
        exclude_run_id: &str,
    ) -> SqlResult<bool> {
        let conn = self.conn.lock().unwrap();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM workflow_runs
                 WHERE session_id = ?1
                   AND id != ?2
                   AND status IN ('running', 'awaiting_decision', 'unknown')
                 LIMIT 1",
                params![session_id, exclude_run_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_workflow_run(
        &self,
        session_id: &str,
        workspace_id: &str,
        workflow_id: &str,
        workflow_title: &str,
        definition_json: &str,
        definition_sha256: &str,
        user_goal: &str,
    ) -> SqlResult<WorkflowRunRecord> {
        self.create_workflow_run_full(
            session_id,
            workspace_id,
            workflow_id,
            workflow_title,
            definition_json,
            definition_sha256,
            user_goal,
            None,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_workflow_run_full(
        &self,
        session_id: &str,
        workspace_id: &str,
        workflow_id: &str,
        workflow_title: &str,
        definition_json: &str,
        definition_sha256: &str,
        user_goal: &str,
        approved_plan_md: Option<&str>,
        idempotency_key: Option<&str>,
        reasoning_effort: Option<&str>,
    ) -> SqlResult<WorkflowRunRecord> {
        self.create_workflow_run_with_meta(
            None,
            session_id,
            workspace_id,
            workflow_id,
            workflow_title,
            definition_json,
            definition_sha256,
            user_goal,
            approved_plan_md,
            idempotency_key,
            reasoning_effort,
            None,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_workflow_run_with_meta(
        &self,
        id_override: Option<&str>,
        session_id: &str,
        workspace_id: &str,
        workflow_id: &str,
        workflow_title: &str,
        definition_json: &str,
        definition_sha256: &str,
        user_goal: &str,
        approved_plan_md: Option<&str>,
        idempotency_key: Option<&str>,
        reasoning_effort: Option<&str>,
        run_dir: Option<&str>,
        trigger_dedupe_key: Option<&str>,
        trigger_payload_json: Option<&str>,
    ) -> SqlResult<WorkflowRunRecord> {
        let conn = self.conn.lock().unwrap();
        let id = id_override.map(String::from).unwrap_or_else(new_id);
        let now = now_iso();
        conn.execute(
            "INSERT INTO workflow_runs (
                id, session_id, workspace_id, workflow_id, workflow_title,
                definition_json, definition_sha256, user_goal, approved_plan_md,
                idempotency_key, reasoning_effort,
                run_dir, trigger_dedupe_key, trigger_payload_json,
                status, current_step_idx, created_at, updated_at, completed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 'running', 0, ?15, ?15, NULL)",
            params![
                &id,
                session_id,
                workspace_id,
                workflow_id,
                workflow_title,
                definition_json,
                definition_sha256,
                user_goal,
                approved_plan_md,
                idempotency_key,
                reasoning_effort,
                run_dir,
                trigger_dedupe_key,
                trigger_payload_json,
                &now
            ],
        )?;
        Ok(WorkflowRunRecord {
            revision: 1,
            id,
            session_id: session_id.into(),
            workspace_id: workspace_id.into(),
            workflow_id: workflow_id.into(),
            workflow_title: workflow_title.into(),
            definition_json: definition_json.into(),
            definition_sha256: definition_sha256.into(),
            user_goal: user_goal.into(),
            approved_plan_md: approved_plan_md.map(String::from),
            idempotency_key: idempotency_key.map(String::from),
            reasoning_effort: reasoning_effort.map(String::from),
            run_dir: run_dir.map(String::from),
            trigger_dedupe_key: trigger_dedupe_key.map(String::from),
            trigger_payload_json: trigger_payload_json.map(String::from),
            worktree_path: None,
            worktree_branch: None,
            worktree_base_ref: None,
            worktree_cleanup: None,
            worktree_ttl_hours: None,
            worktree_status: None,
            worktree_cleaned_at: None,
            status: "running".into(),
            current_step_idx: 0,
            created_at: now.clone(),
            updated_at: now,
            completed_at: None,
            steps: Vec::new(),
        })
    }

    pub fn set_workflow_run_dir(&self, run_id: &str, run_dir: &str) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        let now = now_iso();
        conn.execute(
            "UPDATE workflow_runs SET run_dir = ?1, updated_at = ?2 WHERE id = ?3",
            params![run_dir, &now, run_id],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_workflow_run_worktree(
        &self,
        run_id: &str,
        worktree_path: &str,
        worktree_branch: Option<&str>,
        worktree_base_ref: &str,
        worktree_cleanup: &str,
        worktree_ttl_hours: u64,
        worktree_status: &str,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        let now = now_iso();
        conn.execute(
            "UPDATE workflow_runs
             SET worktree_path = ?1, worktree_branch = ?2, worktree_base_ref = ?3,
                 worktree_cleanup = ?4, worktree_ttl_hours = ?5, worktree_status = ?6,
                 worktree_cleaned_at = NULL, updated_at = ?7
             WHERE id = ?8",
            params![
                worktree_path,
                worktree_branch,
                worktree_base_ref,
                worktree_cleanup,
                worktree_ttl_hours as i64,
                worktree_status,
                &now,
                run_id
            ],
        )?;
        Ok(())
    }

    pub fn update_workflow_run_worktree_status(
        &self,
        run_id: &str,
        status: &str,
        cleaned_at: Option<&str>,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        let now = now_iso();
        conn.execute(
            "UPDATE workflow_runs
             SET worktree_status = ?1, worktree_cleaned_at = ?2, updated_at = ?3
             WHERE id = ?4",
            params![status, cleaned_at, &now, run_id],
        )?;
        Ok(())
    }

    pub fn set_workflow_run_state(
        &self,
        run_id: &str,
        status: &str,
        current_step_idx: usize,
        approved_plan_md: Option<&str>,
        completed_at: Option<&str>,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        let now = now_iso();
        // Driver callbacks can still be unwinding after an abort.
        conn.execute(
            "UPDATE workflow_runs
             SET status = ?1,
                 current_step_idx = ?2,
                 approved_plan_md = COALESCE(?3, approved_plan_md),
                 updated_at = ?4,
                 completed_at = COALESCE(?5, completed_at)
             WHERE id = ?6 AND status NOT IN ('aborted', 'completed')",
            params![
                status,
                current_step_idx as i64,
                approved_plan_md,
                &now,
                completed_at,
                run_id
            ],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_workflow_step_run(
        &self,
        run_id: &str,
        session_id: &str,
        step_idx: usize,
        step_id: &str,
        step_title: &str,
        step_kind: &str,
        attempt: u32,
        is_escalation: bool,
        revise_to_step_id: Option<&str>,
        status: &str,
        check_command: Option<&str>,
        check_exit_code: Option<i32>,
        check_output: Option<&str>,
    ) -> SqlResult<WorkflowStepRunRecord> {
        self.create_workflow_step_run_full(
            run_id,
            session_id,
            step_idx,
            step_id,
            step_title,
            step_kind,
            attempt,
            is_escalation,
            revise_to_step_id,
            status,
            check_command,
            check_exit_code,
            check_output,
            None,
            None,
            None,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_workflow_step_run_full(
        &self,
        run_id: &str,
        session_id: &str,
        step_idx: usize,
        step_id: &str,
        step_title: &str,
        step_kind: &str,
        attempt: u32,
        is_escalation: bool,
        revise_to_step_id: Option<&str>,
        status: &str,
        check_command: Option<&str>,
        check_exit_code: Option<i32>,
        check_output: Option<&str>,
        gate_form: Option<&str>,
        gate_payload_json: Option<&str>,
        artifact_dir: Option<&str>,
        side_effecting: bool,
    ) -> SqlResult<WorkflowStepRunRecord> {
        let conn = self.conn.lock().unwrap();
        let id = new_id();
        let now = now_iso();
        let inserted = conn.execute(
            "INSERT INTO workflow_step_runs (
                id, run_id, session_id, step_idx, step_id, step_title, step_kind,
                attempt, is_escalation, revise_to_step_id, status,
                user_message_id, assistant_message_id, provider_session_id,
                decision, decision_note, check_command, check_exit_code, check_output,
                started_at, ended_at,
                gate_form, gate_payload_json, gate_answer_json, artifact_dir, side_effecting
             ) SELECT
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11,
                NULL, NULL, NULL,
                NULL, NULL, ?12, ?13, ?14,
                ?15, NULL,
                ?16, ?17, NULL, ?18, ?19
             WHERE EXISTS (
                 SELECT 1 FROM workflow_runs WHERE id = ?2 AND status NOT IN ('aborted', 'completed')
             )",
            params![
                &id,
                run_id,
                session_id,
                step_idx as i64,
                step_id,
                step_title,
                step_kind,
                attempt as i64,
                if is_escalation { 1 } else { 0 },
                revise_to_step_id,
                status,
                check_command,
                check_exit_code,
                check_output,
                &now,
                gate_form,
                gate_payload_json,
                artifact_dir,
                if side_effecting { 1 } else { 0 },
            ],
        )?;
        if inserted == 0 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        conn.execute(
            "UPDATE workflow_runs SET updated_at = ?1 WHERE id = ?2",
            params![&now, run_id],
        )?;
        Ok(WorkflowStepRunRecord {
            id,
            run_id: run_id.into(),
            session_id: session_id.into(),
            step_idx,
            step_id: step_id.into(),
            step_title: step_title.into(),
            step_kind: step_kind.into(),
            attempt,
            is_escalation,
            revise_to_step_id: revise_to_step_id.map(String::from),
            status: status.into(),
            gate_revision: 1,
            gate_form: gate_form.map(String::from),
            gate_payload_json: gate_payload_json.map(String::from),
            gate_answer_json: None,
            artifact_dir: artifact_dir.map(String::from),
            side_effecting,
            user_message_id: None,
            assistant_message_id: None,
            assistant_output_md: None,
            assistant_provider_id: None,
            assistant_model_id: None,
            usage: None,
            provider_session_id: None,
            decision: None,
            decision_note: None,
            check_command: check_command.map(String::from),
            check_exit_code,
            check_output: check_output.map(String::from),
            started_at: now,
            ended_at: None,
        })
    }

    pub fn set_workflow_step_artifact_dir(
        &self,
        step_run_id: &str,
        artifact_dir: &str,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE workflow_step_runs SET artifact_dir = ?1 WHERE id = ?2",
            params![artifact_dir, step_run_id],
        )?;
        Ok(())
    }

    pub fn finish_skipped_gate(
        &self,
        step_run_id: &str,
        decision_note: Option<&str>,
        gate_answer_json: Option<&str>,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        let now = now_iso();
        conn.execute(
            "UPDATE workflow_step_runs
             SET status = 'skipped',
                 decision = 'approved',
                 decision_note = ?1,
                 gate_answer_json = ?2,
                 ended_at = ?3
             WHERE id = ?4",
            params![decision_note, gate_answer_json, &now, step_run_id],
        )?;
        Ok(())
    }

    pub fn attach_workflow_step_messages(
        &self,
        step_run_id: &str,
        user_message_id: &str,
        assistant_message_id: &str,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE workflow_step_runs
             SET user_message_id = ?1, assistant_message_id = ?2
             WHERE id = ?3",
            params![user_message_id, assistant_message_id, step_run_id],
        )?;
        Ok(())
    }

    pub fn finish_workflow_step_skill(
        &self,
        step_run_id: &str,
        status: &str,
        provider_session_id: Option<&str>,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        let now = now_iso();
        conn.execute(
            "UPDATE workflow_step_runs
             SET status = ?1, provider_session_id = ?2, ended_at = ?3
             WHERE id = ?4 AND status != 'aborted'",
            params![status, provider_session_id, &now, step_run_id],
        )?;
        Ok(())
    }

    /// Record a failed model attempt and its safe diagnostic in the same write.
    pub(crate) fn fail_workflow_skill(
        &self,
        step_run_id: &str,
        provider_session_id: Option<&str>,
        diagnostic: &str,
    ) -> SqlResult<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE workflow_step_runs
             SET status = 'failed', provider_session_id = ?1, check_output = ?2, ended_at = ?3
             WHERE id = ?4 AND step_kind = 'skill' AND status = 'running'",
            params![provider_session_id, diagnostic, now_iso(), step_run_id],
        )?;
        Ok(())
    }

    pub fn finish_workflow_step_check(
        &self,
        step_run_id: &str,
        status: &str,
        exit_code: Option<i32>,
        output: &str,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        let now = now_iso();
        conn.execute(
            "UPDATE workflow_step_runs
             SET status = ?1, check_exit_code = ?2, check_output = ?3, ended_at = ?4
             WHERE id = ?5 AND status != 'aborted'",
            params![status, exit_code, output, &now, step_run_id],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_workflow_gate(
        &self,
        run_id: &str,
        step_run_id: &str,
        next_run_status: &str,
        next_step_idx: usize,
        step_status: &str,
        decision: &str,
        note: Option<&str>,
        approved_plan_md: Option<&str>,
    ) -> SqlResult<()> {
        let _ = self.resolve_workflow_gate_checked(
            run_id,
            step_run_id,
            None,
            next_run_status,
            next_step_idx,
            step_status,
            decision,
            note,
            approved_plan_md,
        )?;
        Ok(())
    }

    /// Atomically resolves an awaiting gate with optional optimistic concurrency on `gate_revision`.
    /// Returns `Ok(false)` without mutating state if the gate is no longer awaiting_decision or
    /// `expected_gate_revision` does not match.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_workflow_gate_checked(
        &self,
        run_id: &str,
        step_run_id: &str,
        expected_gate_revision: Option<i64>,
        next_run_status: &str,
        next_step_idx: usize,
        step_status: &str,
        decision: &str,
        note: Option<&str>,
        approved_plan_md: Option<&str>,
    ) -> SqlResult<bool> {
        self.resolve_workflow_gate_with_answer(
            run_id,
            step_run_id,
            expected_gate_revision,
            next_run_status,
            next_step_idx,
            step_status,
            decision,
            note,
            None,
            approved_plan_md,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_workflow_gate_with_answer(
        &self,
        run_id: &str,
        step_run_id: &str,
        expected_gate_revision: Option<i64>,
        next_run_status: &str,
        next_step_idx: usize,
        step_status: &str,
        decision: &str,
        note: Option<&str>,
        gate_answer_json: Option<&str>,
        approved_plan_md: Option<&str>,
    ) -> SqlResult<bool> {
        let mut conn = self.conn.lock().unwrap();
        let now = now_iso();
        let completed_at = if matches!(next_run_status, "completed" | "aborted") {
            Some(now.as_str())
        } else {
            None
        };
        let tx = conn.transaction()?;
        let updated = tx.execute(
            "UPDATE workflow_step_runs
             SET status = ?1,
                 decision = ?2,
                 decision_note = ?3,
                 gate_answer_json = ?4,
                 gate_revision = gate_revision + 1,
                 ended_at = ?5
             WHERE id = ?6
               AND run_id = ?7
               AND status = 'awaiting_decision'
               AND (?8 IS NULL OR gate_revision = ?8)",
            params![
                step_status,
                decision,
                note,
                gate_answer_json,
                &now,
                step_run_id,
                run_id,
                expected_gate_revision
            ],
        )?;
        if updated == 0 {
            return Ok(false);
        }
        tx.execute(
            "UPDATE workflow_runs
             SET status = ?1,
                 current_step_idx = ?2,
                 approved_plan_md = COALESCE(?3, approved_plan_md),
                 updated_at = ?4,
                 completed_at = COALESCE(?5, completed_at)
             WHERE id = ?6",
            params![
                next_run_status,
                next_step_idx as i64,
                approved_plan_md,
                &now,
                completed_at,
                run_id
            ],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn abort_workflow_run_in_db(
        &self,
        run_id: &str,
        note: Option<&str>,
    ) -> SqlResult<Option<WorkflowRunRecord>> {
        {
            let mut conn = self.conn.lock().unwrap();
            let now = now_iso();
            let tx = conn.transaction()?;
            tx.execute(
                "UPDATE workflow_step_runs
                 SET status = 'aborted',
                     decision = CASE WHEN step_kind = 'gate' THEN 'aborted' ELSE decision END,
                     decision_note = COALESCE(?1, decision_note),
                     ended_at = ?2
                 WHERE run_id = ?3 AND status IN ('running', 'awaiting_decision', 'unknown')
                   AND EXISTS (
                       SELECT 1 FROM workflow_runs WHERE id = ?3 AND status NOT IN ('aborted', 'completed')
                   )",
                params![note, &now, run_id],
            )?;
            tx.execute(
                "UPDATE workflow_runs
                 SET status = 'aborted', updated_at = ?1, completed_at = COALESCE(completed_at, ?1)
                 WHERE id = ?2 AND status IN ('running', 'awaiting_decision', 'interrupted', 'unknown')",
                params![&now, run_id],
            )?;
            tx.commit()?;
        }
        self.get_workflow_run(run_id)
    }

    pub fn count_step_attempts(&self, run_id: &str, step_id: &str) -> SqlResult<u32> {
        let conn = self.conn.lock().unwrap();
        let cnt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM workflow_step_runs WHERE run_id = ?1 AND step_id = ?2 AND is_escalation = 0",
            params![run_id, step_id],
            |r| r.get(0),
        )?;
        Ok(cnt as u32)
    }

    pub fn latest_step_provider_session_id(
        &self,
        run_id: &str,
        step_id: &str,
    ) -> SqlResult<Option<String>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT provider_session_id
             FROM workflow_step_runs
             WHERE run_id = ?1 AND step_id = ?2 AND provider_session_id IS NOT NULL
             ORDER BY started_at DESC, attempt DESC
             LIMIT 1",
            params![run_id, step_id],
            |r| r.get(0),
        )
        .optional()
    }

    pub fn get_workflow_run(&self, run_id: &str) -> SqlResult<Option<WorkflowRunRecord>> {
        let conn = self.conn.lock().unwrap();
        Self::query_workflow_run_locked(&conn, "WHERE id = ?1", params![run_id])
    }

    pub fn get_workflow_run_by_idempotency_key(
        &self,
        idempotency_key: &str,
    ) -> SqlResult<Option<WorkflowRunRecord>> {
        let conn = self.conn.lock().unwrap();
        Self::query_workflow_run_locked(
            &conn,
            "WHERE idempotency_key = ?1 LIMIT 1",
            params![idempotency_key],
        )
    }

    pub fn get_active_workflow_run_for_session(
        &self,
        session_id: &str,
    ) -> SqlResult<Option<WorkflowRunRecord>> {
        let conn = self.conn.lock().unwrap();
        Self::query_workflow_run_locked(
            &conn,
            "WHERE session_id = ?1 AND status IN ('running', 'awaiting_decision', 'unknown') LIMIT 1",
            params![session_id],
        )
    }

    pub fn has_active_trigger_run(
        &self,
        workflow_id: &str,
        trigger_dedupe_key: &str,
    ) -> SqlResult<bool> {
        let conn = self.conn.lock().unwrap();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM workflow_runs
                 WHERE workflow_id = ?1
                   AND trigger_dedupe_key = ?2
                   AND status IN ('running', 'awaiting_decision', 'unknown')
                 LIMIT 1",
                params![workflow_id, trigger_dedupe_key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn count_running_workflow_runs(&self, workflow_id: Option<&str>) -> SqlResult<usize> {
        let conn = self.conn.lock().unwrap();
        let cnt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM workflow_runs
             WHERE status = 'running'
               AND (?1 IS NULL OR workflow_id = ?1)",
            params![workflow_id],
            |r| r.get(0),
        )?;
        Ok(cnt as usize)
    }

    pub fn count_workflow_runs_since(
        &self,
        workflow_id: Option<&str>,
        since_iso: &str,
    ) -> SqlResult<usize> {
        let conn = self.conn.lock().unwrap();
        let cnt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM workflow_runs
             WHERE created_at >= ?1
               AND (?2 IS NULL OR workflow_id = ?2)",
            params![since_iso, workflow_id],
            |r| r.get(0),
        )?;
        Ok(cnt as usize)
    }

    pub fn list_trigger_states(
        &self,
        trigger_id: Option<&str>,
    ) -> SqlResult<Vec<TriggerStateRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT trigger_id, dedupe_key, watermark_json, last_checked_at,
                    last_fired_at, last_run_id, last_error
             FROM trigger_states
             WHERE (?1 IS NULL OR trigger_id = ?1)
             ORDER BY trigger_id ASC, dedupe_key ASC",
        )?;
        let rows = stmt
            .query_map(params![trigger_id], |r| {
                Ok(TriggerStateRecord {
                    trigger_id: r.get(0)?,
                    dedupe_key: r.get(1)?,
                    watermark_json: r.get(2)?,
                    last_checked_at: r.get(3)?,
                    last_fired_at: r.get(4)?,
                    last_run_id: r.get(5)?,
                    last_error: r.get(6)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?;
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_trigger_state(
        &self,
        trigger_id: &str,
        dedupe_key: &str,
        watermark_json: Option<&str>,
        last_checked_at: &str,
        last_fired_at: Option<&str>,
        last_run_id: Option<&str>,
        last_error: Option<&str>,
    ) -> SqlResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO trigger_states (
                trigger_id, dedupe_key, watermark_json, last_checked_at,
                last_fired_at, last_run_id, last_error
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(trigger_id, dedupe_key) DO UPDATE SET
                watermark_json = COALESCE(excluded.watermark_json, trigger_states.watermark_json),
                last_checked_at = excluded.last_checked_at,
                last_fired_at = COALESCE(excluded.last_fired_at, trigger_states.last_fired_at),
                last_run_id = COALESCE(excluded.last_run_id, trigger_states.last_run_id),
                last_error = excluded.last_error",
            params![
                trigger_id,
                dedupe_key,
                watermark_json,
                last_checked_at,
                last_fired_at,
                last_run_id,
                last_error
            ],
        )?;
        Ok(())
    }

    pub fn list_open_gates(&self) -> SqlResult<Vec<OpenGateRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT wsr.id, wsr.gate_revision, wsr.run_id,
                    wr.workflow_id, wr.workflow_title,
                    wr.workspace_id, w.name,
                    wsr.step_id, wsr.step_title, wsr.is_escalation,
                    wsr.revise_to_step_id,
                    wsr.gate_form, wsr.gate_payload_json, wsr.artifact_dir,
                    wsr.check_command, wsr.check_exit_code,
                    wsr.check_output, wsr.started_at
             FROM workflow_step_runs wsr
             JOIN workflow_runs wr ON wr.id = wsr.run_id
             JOIN workspaces w ON w.id = wr.workspace_id
             WHERE wsr.step_kind = 'gate'
               AND wsr.status = 'awaiting_decision'
               AND wr.status = 'awaiting_decision'
             ORDER BY wsr.started_at ASC, wsr.id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(OpenGateRecord {
                    gate_id: r.get(0)?,
                    gate_revision: r.get(1)?,
                    run_id: r.get(2)?,
                    workflow_id: r.get(3)?,
                    workflow_title: r.get(4)?,
                    workspace_id: r.get(5)?,
                    workspace_name: r.get(6)?,
                    step_id: r.get(7)?,
                    step_title: r.get(8)?,
                    is_escalation: r.get::<_, i64>(9)? != 0,
                    revise_to_step_id: r.get(10)?,
                    gate_form: r.get(11)?,
                    gate_payload_json: r.get(12)?,
                    artifact_dir: r.get(13)?,
                    check_command: r.get(14)?,
                    check_exit_code: r.get(15)?,
                    check_output: r.get(16)?,
                    started_at: r.get(17)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn list_workflow_runs(&self) -> SqlResult<Vec<WorkflowRunRecord>> {
        self.list_workflow_runs_filtered(None, None)
    }

    pub fn list_workflow_runs_filtered(
        &self,
        status: Option<&str>,
        workspace_id: Option<&str>,
    ) -> SqlResult<Vec<WorkflowRunRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut r_stmt = conn.prepare(
            "SELECT id, session_id, workspace_id, workflow_id, workflow_title,
                    definition_json, definition_sha256, user_goal, approved_plan_md,
                    idempotency_key, reasoning_effort,
                    run_dir, trigger_dedupe_key, trigger_payload_json,
                    worktree_path, worktree_branch, worktree_base_ref,
                    worktree_cleanup, worktree_ttl_hours, worktree_status, worktree_cleaned_at,
                    status, current_step_idx, created_at, updated_at, completed_at, revision
             FROM workflow_runs
             WHERE (?1 IS NULL OR status = ?1)
               AND (?2 IS NULL OR workspace_id = ?2)
             ORDER BY updated_at DESC, created_at DESC",
        )?;
        let mut runs = r_stmt
            .query_map(params![status, workspace_id], Self::map_workflow_run_row)?
            .collect::<SqlResult<Vec<_>>>()?;

        for run in &mut runs {
            run.steps = Self::load_workflow_steps_locked(&conn, &run.id)?;
        }
        Ok(runs)
    }

    fn query_workflow_run_locked<P: rusqlite::Params>(
        conn: &Connection,
        where_clause: &str,
        params: P,
    ) -> SqlResult<Option<WorkflowRunRecord>> {
        let sql = format!(
            "SELECT id, session_id, workspace_id, workflow_id, workflow_title,
                    definition_json, definition_sha256, user_goal, approved_plan_md,
                    idempotency_key, reasoning_effort,
                    run_dir, trigger_dedupe_key, trigger_payload_json,
                    worktree_path, worktree_branch, worktree_base_ref,
                    worktree_cleanup, worktree_ttl_hours, worktree_status, worktree_cleaned_at,
                    status, current_step_idx, created_at, updated_at, completed_at, revision
             FROM workflow_runs {where_clause}"
        );
        let Some(mut run) = conn
            .query_row(&sql, params, Self::map_workflow_run_row)
            .optional()?
        else {
            return Ok(None);
        };
        run.steps = Self::load_workflow_steps_locked(conn, &run.id)?;
        Ok(Some(run))
    }

    fn map_workflow_run_row(r: &rusqlite::Row<'_>) -> SqlResult<WorkflowRunRecord> {
        Ok(WorkflowRunRecord {
            id: r.get(0)?,
            session_id: r.get(1)?,
            workspace_id: r.get(2)?,
            workflow_id: r.get(3)?,
            workflow_title: r.get(4)?,
            definition_json: r.get(5)?,
            definition_sha256: r.get(6)?,
            user_goal: r.get(7)?,
            approved_plan_md: r.get(8)?,
            idempotency_key: r.get(9)?,
            reasoning_effort: r.get(10)?,
            run_dir: r.get(11)?,
            trigger_dedupe_key: r.get(12)?,
            trigger_payload_json: r.get(13)?,
            worktree_path: r.get(14)?,
            worktree_branch: r.get(15)?,
            worktree_base_ref: r.get(16)?,
            worktree_cleanup: r.get(17)?,
            worktree_ttl_hours: r.get::<_, Option<i64>>(18)?.map(|v| v.max(0) as u64),
            worktree_status: r.get(19)?,
            worktree_cleaned_at: r.get(20)?,
            status: r.get(21)?,
            current_step_idx: r.get::<_, i64>(22)? as usize,
            created_at: r.get(23)?,
            updated_at: r.get(24)?,
            completed_at: r.get(25)?,
            revision: r.get(26)?,
            steps: Vec::new(),
        })
    }

    pub fn list_session_worktrees(&self) -> SqlResult<Vec<WorktreeEntryRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT s.id, s.status, w.id, w.name, w.root_path,
                    s.worktree_path, s.worktree_branch, s.worktree_base_ref,
                    COALESCE(s.worktree_status, 'active'), s.worktree_cleaned_at, s.created_at
             FROM sessions s
             JOIN workspaces w ON w.id = s.workspace_id
             WHERE s.worktree_path IS NOT NULL
             ORDER BY s.updated_at DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(WorktreeEntryRecord {
                    owner_kind: "session".into(),
                    owner_id: r.get(0)?,
                    owner_status: r.get(1)?,
                    workspace_id: r.get(2)?,
                    workspace_name: r.get(3)?,
                    workspace_root: r.get(4)?,
                    worktree_path: r.get(5)?,
                    worktree_branch: r.get(6)?,
                    worktree_base_ref: r.get(7)?,
                    worktree_cleanup: Some("keep".into()),
                    worktree_ttl_hours: None,
                    worktree_status: r.get(8)?,
                    worktree_cleaned_at: r.get(9)?,
                    completed_at: None,
                    created_at: r.get(10)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn list_run_worktrees(&self) -> SqlResult<Vec<WorktreeEntryRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT r.id, r.status, w.id, w.name, w.root_path,
                    r.worktree_path, r.worktree_branch, r.worktree_base_ref,
                    r.worktree_cleanup, r.worktree_ttl_hours,
                    COALESCE(r.worktree_status, 'active'), r.worktree_cleaned_at,
                    r.completed_at, r.created_at
             FROM workflow_runs r
             JOIN workspaces w ON w.id = r.workspace_id
             WHERE r.worktree_path IS NOT NULL
             ORDER BY r.updated_at DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(WorktreeEntryRecord {
                    owner_kind: "run".into(),
                    owner_id: r.get(0)?,
                    owner_status: r.get(1)?,
                    workspace_id: r.get(2)?,
                    workspace_name: r.get(3)?,
                    workspace_root: r.get(4)?,
                    worktree_path: r.get(5)?,
                    worktree_branch: r.get(6)?,
                    worktree_base_ref: r.get(7)?,
                    worktree_cleanup: r.get(8)?,
                    worktree_ttl_hours: r.get::<_, Option<i64>>(9)?.map(|v| v.max(0) as u64),
                    worktree_status: r.get(10)?,
                    worktree_cleaned_at: r.get(11)?,
                    completed_at: r.get(12)?,
                    created_at: r.get(13)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn list_reapable_worktree_runs(&self) -> SqlResult<Vec<WorktreeEntryRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT r.id, r.status, w.id, w.name, w.root_path,
                    r.worktree_path, r.worktree_branch, r.worktree_base_ref,
                    r.worktree_cleanup, r.worktree_ttl_hours,
                    COALESCE(r.worktree_status, 'active'), r.worktree_cleaned_at,
                    r.completed_at, r.created_at
             FROM workflow_runs r
             JOIN workspaces w ON w.id = r.workspace_id
             WHERE r.worktree_path IS NOT NULL
               AND r.status IN ('completed', 'aborted')
               AND COALESCE(r.worktree_cleanup, 'on_finish') != 'keep'
               AND COALESCE(r.worktree_status, 'active') IN ('active', 'retained_dirty', 'cleanup_failed')
             ORDER BY COALESCE(r.completed_at, r.updated_at) ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(WorktreeEntryRecord {
                    owner_kind: "run".into(),
                    owner_id: r.get(0)?,
                    owner_status: r.get(1)?,
                    workspace_id: r.get(2)?,
                    workspace_name: r.get(3)?,
                    workspace_root: r.get(4)?,
                    worktree_path: r.get(5)?,
                    worktree_branch: r.get(6)?,
                    worktree_base_ref: r.get(7)?,
                    worktree_cleanup: r.get(8)?,
                    worktree_ttl_hours: r.get::<_, Option<i64>>(9)?.map(|v| v.max(0) as u64),
                    worktree_status: r.get(10)?,
                    worktree_cleaned_at: r.get(11)?,
                    completed_at: r.get(12)?,
                    created_at: r.get(13)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn session_has_active_worktree(&self, session_id: &str) -> SqlResult<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT 1 FROM sessions
                 WHERE id = ?1 AND worktree_path IS NOT NULL
                   AND COALESCE(worktree_status, 'active') != 'cleaned'",
                params![session_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn workflow_run_has_non_cleaned_worktree(&self, run_id: &str) -> SqlResult<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT 1 FROM workflow_runs
                 WHERE id = ?1 AND worktree_path IS NOT NULL
                   AND COALESCE(worktree_status, 'active') != 'cleaned'",
                params![run_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    fn load_workflow_steps_locked(
        conn: &Connection,
        run_id: &str,
    ) -> SqlResult<Vec<WorkflowStepRunRecord>> {
        let mut s_stmt = conn.prepare(
            "SELECT wsr.id, wsr.run_id, wsr.session_id, wsr.step_idx, wsr.step_id,
                    wsr.step_title, wsr.step_kind, wsr.attempt, wsr.is_escalation,
                    wsr.revise_to_step_id, wsr.status, wsr.gate_revision,
                    wsr.gate_form, wsr.gate_payload_json, wsr.gate_answer_json,
                    wsr.artifact_dir, wsr.side_effecting,
                    wsr.user_message_id, wsr.assistant_message_id, m.content_md,
                    wsr.provider_session_id, wsr.decision, wsr.decision_note,
                    wsr.check_command, wsr.check_exit_code, wsr.check_output,
                    wsr.started_at, wsr.ended_at, m.provider_id, m.model_id,
                    u.input_tokens, u.output_tokens, u.cache_read_tokens, u.reasoning_tokens, u.usage_source
             FROM workflow_step_runs wsr
             LEFT JOIN messages m ON m.id = wsr.assistant_message_id
             LEFT JOIN usage_events u ON u.rowid = (
                 SELECT rowid FROM usage_events
                 WHERE message_id = wsr.assistant_message_id AND tool_invocation_id IS NULL
                 ORDER BY rowid DESC LIMIT 1
             )
             WHERE wsr.run_id = ?1
             ORDER BY wsr.rowid ASC",
        )?;
        let rows = s_stmt
            .query_map(params![run_id], |r| {
                Ok(WorkflowStepRunRecord {
                    id: r.get(0)?,
                    run_id: r.get(1)?,
                    session_id: r.get(2)?,
                    step_idx: r.get::<_, i64>(3)? as usize,
                    step_id: r.get(4)?,
                    step_title: r.get(5)?,
                    step_kind: r.get(6)?,
                    attempt: r.get::<_, i64>(7)? as u32,
                    is_escalation: r.get::<_, i64>(8)? != 0,
                    revise_to_step_id: r.get(9)?,
                    status: r.get(10)?,
                    gate_revision: r.get(11)?,
                    gate_form: r.get(12)?,
                    gate_payload_json: r.get(13)?,
                    gate_answer_json: r.get(14)?,
                    artifact_dir: r.get(15)?,
                    side_effecting: r.get::<_, i64>(16)? != 0,
                    user_message_id: r.get(17)?,
                    assistant_message_id: r.get(18)?,
                    assistant_output_md: r.get(19)?,
                    provider_session_id: r.get(20)?,
                    decision: r.get(21)?,
                    decision_note: r.get(22)?,
                    check_command: r.get(23)?,
                    check_exit_code: r.get(24)?,
                    check_output: r.get(25)?,
                    started_at: r.get(26)?,
                    ended_at: r.get(27)?,
                    assistant_provider_id: r.get(28)?,
                    assistant_model_id: r.get(29)?,
                    usage: match r.get::<_, Option<String>>(34)? {
                        Some(usage_source) => Some(WorkflowStepUsage {
                            input_tokens: r.get(30)?,
                            output_tokens: r.get(31)?,
                            cache_read_tokens: r.get(32)?,
                            reasoning_tokens: r.get(33)?,
                            usage_source,
                        }),
                        None => None,
                    },
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_multi_turn_session_bindings_and_usage_across_reloads() {
        let db = CockpitDb::open_in_memory().unwrap();
        let sess = db
            .create_session(
                None,
                Mode::Chat,
                "Test chat",
                Some("gemini"),
                Some("gemini-4-neon-high"),
            )
            .unwrap();

        let u = db
            .append_message(&sess.id, "user", None, None, "Hello", "[]")
            .unwrap();
        assert_eq!(u.seq, 1);

        let a = db
            .append_message(
                &sess.id,
                "assistant",
                Some("gemini"),
                Some("gemini-4-neon-high"),
                "",
                "[]",
            )
            .unwrap();
        assert_eq!(a.seq, 2);

        db.upsert_session_binding(
            &sess.id,
            "gemini",
            "agy_cli",
            "gemini-4-neon-high",
            "conv_123",
            a.seq,
        )
        .unwrap();
        db.update_assistant_message(&a.id, "Hi there", Some("thought"), Some("SUCCESS"))
            .unwrap();
        db.record_usage_event(
            &sess.id,
            Some(&a.id),
            None,
            "gemini",
            "gemini-4-neon-high",
            "driver",
            Mode::Chat,
            Some(120),
            Some(45),
            Some(80),
            None,
            Some(15),
            Some(950),
            "exact",
            None,
        )
        .unwrap();

        let reloaded = db.list_sessions().unwrap();
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].messages.len(), 2);
        assert_eq!(reloaded[0].messages[1].content_md, "Hi there");
        assert_eq!(
            reloaded[0].messages[1]
                .usage
                .as_ref()
                .unwrap()
                .cache_read_tokens,
            Some(80)
        );
        assert_eq!(
            reloaded[0].messages[1]
                .usage
                .as_ref()
                .unwrap()
                .cache_write_tokens,
            None
        );

        let binding = db
            .get_active_binding(&sess.id, "gemini", "agy_cli", "gemini-4-neon-high")
            .unwrap()
            .unwrap();
        assert_eq!(binding.provider_session_id, "conv_123");
        assert_eq!(binding.last_synced_msg_seq, 2);
    }

    #[test]
    fn sha256_matches_nist_fips_180_4_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn workflow_runs_enforce_single_active_per_session_preserve_gates_on_recovery_and_delete_cleanly(
    ) {
        let db = CockpitDb::open_in_memory().unwrap();
        let ws = db
            .upsert_workspace("cockpit", "/tmp/ws", Some("codex"), Some("gpt-5.3-codex"))
            .unwrap();
        let s1 = db
            .create_session(
                Some(&ws.id),
                Mode::Work,
                "S1",
                Some("codex"),
                Some("gpt-5.3-codex"),
            )
            .unwrap();
        let s2 = db
            .create_session(
                Some(&ws.id),
                Mode::Work,
                "S2",
                Some("codex"),
                Some("gpt-5.3-codex"),
            )
            .unwrap();

        let r1 = db
            .create_workflow_run(
                &s1.id,
                &ws.id,
                "quick-change",
                "Quick Change",
                "{}",
                "abc",
                "Fix bug",
            )
            .unwrap();
        assert!(db.has_blocking_workflow_run(&s1.id).unwrap());

        // Second active run on same session must fail unique partial index.
        assert!(db
            .create_workflow_run(
                &s1.id,
                &ws.id,
                "quick-change",
                "Quick Change",
                "{}",
                "abc",
                "Second"
            )
            .is_err());

        // Park s1 at a human gate; leave s2 actively running.
        db.set_workflow_run_state(&r1.id, "awaiting_decision", 1, None, None)
            .unwrap();
        let g1 = db
            .create_workflow_step_run(
                &r1.id,
                &s1.id,
                1,
                "approve_plan",
                "Approve Plan",
                "gate",
                1,
                false,
                Some("plan"),
                "awaiting_decision",
                None,
                None,
                None,
            )
            .unwrap();

        let r2 = db
            .create_workflow_run(
                &s2.id,
                &ws.id,
                "quick-change",
                "Quick Change",
                "{}",
                "abc",
                "Crash me",
            )
            .unwrap();
        let _step2 = db
            .create_workflow_step_run(
                &r2.id, &s2.id, 0, "plan", "Plan", "skill", 1, false, None, "running", None, None,
                None,
            )
            .unwrap();

        assert_eq!(db.recover_interrupted_workflow_runs().unwrap(), 1);

        let r1_after = db.get_workflow_run(&r1.id).unwrap().unwrap();
        assert_eq!(r1_after.status, "awaiting_decision");
        assert_eq!(r1_after.steps[0].id, g1.id);
        assert_eq!(r1_after.steps[0].status, "awaiting_decision");

        let r2_after = db.get_workflow_run(&r2.id).unwrap().unwrap();
        assert_eq!(r2_after.status, "interrupted");
        assert_eq!(r2_after.steps[0].status, "interrupted");

        // Deleting s1 must delete workflow_step_runs and workflow_runs without FK violation.
        db.delete_session(&s1.id).unwrap();
        assert!(db.get_workflow_run(&r1.id).unwrap().is_none());
    }

    #[test]
    fn side_effecting_in_flight_step_recovers_as_unknown_and_blocks_session() {
        let db = CockpitDb::open_in_memory().unwrap();
        let ws = db
            .upsert_workspace("cockpit", "/tmp/ws", Some("codex"), Some("gpt-5.3-codex"))
            .unwrap();
        let s1 = db
            .create_session(
                Some(&ws.id),
                Mode::Work,
                "SideEffect",
                Some("codex"),
                Some("gpt-5.3-codex"),
            )
            .unwrap();

        let run = db
            .create_workflow_run(&s1.id, &ws.id, "push", "Push", "{}", "sha", "Push branch")
            .unwrap();
        let _step = db
            .create_workflow_step_run_full(
                &run.id,
                &s1.id,
                0,
                "push",
                "Push PR",
                "script",
                1,
                false,
                None,
                "running",
                Some("git push"),
                None,
                None,
                None,
                None,
                None,
                true,
            )
            .unwrap();

        assert_eq!(db.recover_interrupted_workflow_runs().unwrap(), 1);
        let after = db.get_workflow_run(&run.id).unwrap().unwrap();
        assert_eq!(after.status, "unknown");
        assert_eq!(after.steps[0].status, "unknown");
        assert!(after.steps[0].side_effecting);
        assert!(db.has_blocking_workflow_run(&s1.id).unwrap());

        // Aborting an unknown run unblocks the session cleanly.
        let aborted = db
            .abort_workflow_run_in_db(&run.id, Some("Manual abort"))
            .unwrap()
            .unwrap();
        assert_eq!(aborted.status, "aborted");
        assert_eq!(aborted.steps[0].status, "aborted");
        assert!(!db.has_blocking_workflow_run(&s1.id).unwrap());

        // A late step result or driver callback must not revive the aborted run.
        db.finish_workflow_step_check(&aborted.steps[0].id, "completed", Some(0), "late")
            .unwrap();
        db.set_workflow_run_state(&run.id, "running", 1, None, None)
            .unwrap();
        assert!(db
            .create_workflow_step_run(
                &run.id, &s1.id, 1, "next", "Next", "skill", 1, false, None, "running", None, None,
                None,
            )
            .is_err());
        assert_eq!(db.get_workflow_run(&run.id).unwrap().unwrap(), aborted);
    }
}

pub mod collaboration;
