//! Compare context cost and actual exploration by provider and model.
//! Token estimates describe text volume only, never billing or avoided charges.
use super::{params, CockpitDb, SqlResult};
use crate::tools::Selection;

#[derive(Debug, serde::Serialize)]
pub struct IndexUsage {
    pub provider: String,
    pub model: String,
    pub status: String,
    pub turns: u64,
    pub context_tokens_estimate: u64,
    pub full_file_tokens_estimate: u64,
    pub selection_ms: u64,
    pub index_calls: u64,
    pub other_read_calls: u64,
    pub reported_turns: u64,
    pub reported_input_tokens: Option<u64>,
}

impl CockpitDb {
    pub(crate) fn record_index_turn(&self, message: &str, stats: &Selection) -> SqlResult<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO code_index_turns(message_id,status,context_tokens,full_file_tokens,elapsed_ms) VALUES (?1,?2,?3,?4,?5)",
            params![message,stats.status,stats.tokens,stats.full_file_tokens,stats.elapsed_ms],
        )?;
        Ok(())
    }

    pub fn index_usage(&self, workspace_id: &str) -> SqlResult<Vec<IndexUsage>> {
        let conn = self.conn.lock().unwrap();
        // Aggregate per turn first. Joining rounds directly to invocations
        // would multiply input tokens when several calls ran in parallel.
        let mut stmt = conn.prepare_cached(
            "WITH turns AS (
                SELECT m.provider_id, m.model_id, i.*,
                (SELECT COUNT(*) FROM tool_invocations t WHERE t.session_id=m.session_id AND t.message_id=m.id
                    AND t.tool_name='CodeIndex') AS index_calls,
                (SELECT COUNT(*) FROM tool_invocations t WHERE t.session_id=m.session_id AND t.message_id=m.id
                    AND t.tool_name IN ('Read','Grep','Glob')) AS other_reads,
                (SELECT SUM(u.input_tokens) FROM usage_events u WHERE u.message_id=m.id
                    AND u.tool_invocation_id IS NULL AND u.usage_source='exact') AS input_tokens
                FROM sessions s JOIN messages m ON s.id=m.session_id
                JOIN code_index_turns i ON m.id=i.message_id
                WHERE s.workspace_id=?1 AND m.stop_reason IS NOT NULL
            )
            SELECT provider_id,model_id,status,COUNT(*),SUM(context_tokens),SUM(full_file_tokens),
                SUM(elapsed_ms),SUM(index_calls),SUM(other_reads),COUNT(input_tokens),SUM(input_tokens)
            FROM turns GROUP BY provider_id,model_id,status ORDER BY provider_id,model_id,status"
        )?;
        let rows = stmt.query_map([workspace_id], |r| {
            Ok(IndexUsage {
                provider: r.get(0)?,
                model: r.get(1)?,
                status: r.get(2)?,
                turns: r.get(3)?,
                context_tokens_estimate: r.get(4)?,
                full_file_tokens_estimate: r.get(5)?,
                selection_ms: r.get(6)?,
                index_calls: r.get(7)?,
                other_read_calls: r.get(8)?,
                reported_turns: r.get(9)?,
                reported_input_tokens: r.get(10)?,
            })
        })?;
        rows.collect()
    }
}
