use crate::{migrations, Mode};
use rusqlite::{params, Connection, OptionalExtension, Result as SqlResult};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub fn now_iso() -> String {
    // UTC ISO-8601 timestamp without external datetime crate overhead.
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_rfc3339(secs)
}

fn format_unix_rfc3339(unix_secs: u64) -> String {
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub memory_rel_path: Option<String>,
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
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
    pub message_count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub workspace_id: Option<String>,
    pub mode: String,
    pub title: String,
    pub active_provider: Option<String>,
    pub active_model: Option<String>,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub messages: Vec<MessageRecord>,
    pub bindings: Vec<SessionBindingRecord>,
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

    pub fn list_workspaces(&self) -> SqlResult<Vec<WorkspaceRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, root_path, memory_rel_path, default_provider, default_model, created_at, last_opened_at
             FROM workspaces ORDER BY COALESCE(last_opened_at, created_at) DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(WorkspaceRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    root_path: r.get(2)?,
                    memory_rel_path: r.get(3)?,
                    default_provider: r.get(4)?,
                    default_model: r.get(5)?,
                    created_at: r.get(6)?,
                    last_opened_at: r.get(7)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_workspace(&self, workspace_id: &str) -> SqlResult<Option<WorkspaceRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, name, root_path, memory_rel_path, default_provider, default_model, created_at, last_opened_at
             FROM workspaces WHERE id = ?1",
            params![workspace_id],
            |r| {
                Ok(WorkspaceRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    root_path: r.get(2)?,
                    memory_rel_path: r.get(3)?,
                    default_provider: r.get(4)?,
                    default_model: r.get(5)?,
                    created_at: r.get(6)?,
                    last_opened_at: r.get(7)?,
                })
            },
        )
        .optional()
    }

    pub fn get_session_meta(&self, session_id: &str) -> SqlResult<Option<SessionMeta>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT s.id, s.workspace_id, s.mode, s.title, s.status,
                    (SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id)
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
                    message_count: r.get(5)?,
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
            conn.execute(
                "UPDATE workspaces SET name = ?1, last_opened_at = ?2 WHERE id = ?3",
                params![name, &now, &existing_id],
            )?;
            return conn.query_row(
                "SELECT id, name, root_path, memory_rel_path, default_provider, default_model, created_at, last_opened_at
                 FROM workspaces WHERE id = ?1",
                params![existing_id],
                |r| {
                    Ok(WorkspaceRecord {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        root_path: r.get(2)?,
                        memory_rel_path: r.get(3)?,
                        default_provider: r.get(4)?,
                        default_model: r.get(5)?,
                        created_at: r.get(6)?,
                        last_opened_at: r.get(7)?,
                    })
                },
            );
        }

        let id = new_id();
        conn.execute(
            "INSERT INTO workspaces (id, name, root_path, memory_rel_path, default_provider, default_model, created_at, last_opened_at)
             VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?6)",
            params![&id, name, root_path, default_provider, default_model, &now],
        )?;
        Ok(WorkspaceRecord {
            id,
            name: name.into(),
            root_path: root_path.into(),
            memory_rel_path: None,
            default_provider: default_provider.map(String::from),
            default_model: default_model.map(String::from),
            created_at: now.clone(),
            last_opened_at: Some(now),
        })
    }

    pub fn create_session(
        &self,
        workspace_id: Option<&str>,
        mode: Mode,
        title: &str,
        active_provider: Option<&str>,
        active_model: Option<&str>,
    ) -> SqlResult<SessionRecord> {
        let conn = self.conn.lock().unwrap();
        let id = new_id();
        let now = now_iso();
        let mode_str = match mode {
            Mode::Chat => "chat",
            Mode::Work => "work",
        };
        conn.execute(
            "INSERT INTO sessions (id, workspace_id, mode, title, active_provider, active_model, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'idle', ?7, ?7)",
            params![&id, workspace_id, mode_str, title, active_provider, active_model, &now],
        )?;
        Ok(SessionRecord {
            id,
            workspace_id: workspace_id.map(String::from),
            mode: mode_str.into(),
            title: title.into(),
            active_provider: active_provider.map(String::from),
            active_model: active_model.map(String::from),
            status: "idle".into(),
            created_at: now.clone(),
            updated_at: now,
            messages: Vec::new(),
            bindings: Vec::new(),
        })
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
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET active_provider = ?1, active_model = ?2, updated_at = ?3 WHERE id = ?4",
            params![provider_id, model_id, now_iso(), session_id],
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
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM usage_events WHERE session_id = ?1",
            params![session_id],
        )?;
        conn.execute(
            "DELETE FROM tool_invocations WHERE session_id = ?1",
            params![session_id],
        )?;
        conn.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session_id],
        )?;
        conn.execute(
            "DELETE FROM session_bindings WHERE session_id = ?1",
            params![session_id],
        )?;
        conn.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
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

    pub fn list_sessions(&self) -> SqlResult<Vec<SessionRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut s_stmt = conn.prepare(
            "SELECT id, workspace_id, mode, title, active_provider, active_model, status, created_at, updated_at
             FROM sessions ORDER BY updated_at DESC",
        )?;
        let mut sessions = s_stmt
            .query_map([], |r| {
                Ok(SessionRecord {
                    id: r.get(0)?,
                    workspace_id: r.get(1)?,
                    mode: r.get(2)?,
                    title: r.get(3)?,
                    active_provider: r.get(4)?,
                    active_model: r.get(5)?,
                    status: r.get(6)?,
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                    messages: Vec::new(),
                    bindings: Vec::new(),
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?;

        for session in &mut sessions {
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
                let mut t_stmt = conn.prepare(
                    "SELECT id, session_id, message_id, call_id, tool_name, is_subagent,
                            target_provider, target_model, target_provider_session_id,
                            args_json, result_text, is_error, started_at, ended_at, duration_ms
                     FROM tool_invocations WHERE message_id = ?1 ORDER BY started_at ASC",
                )?;
                msg.tool_invocations = t_stmt
                    .query_map(params![&msg.id], |r| {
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
                    .query_row(
                        "SELECT id, session_id, message_id, tool_invocation_id, workspace_id,
                                provider_id, model_id, role_kind, mode,
                                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
                                latency_ms, usage_source, raw_usage_json, created_at
                         FROM usage_events WHERE message_id = ?1 AND role_kind = 'driver' LIMIT 1",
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

        Ok(sessions)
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
        assert_eq!(reloaded[0].messages[1].usage.as_ref().unwrap().cache_read_tokens, Some(80));
        assert_eq!(reloaded[0].messages[1].usage.as_ref().unwrap().cache_write_tokens, None);

        let binding = db
            .get_active_binding(&sess.id, "gemini", "agy_cli", "gemini-4-neon-high")
            .unwrap()
            .unwrap();
        assert_eq!(binding.provider_session_id, "conv_123");
        assert_eq!(binding.last_synced_msg_seq, 2);
    }
}
