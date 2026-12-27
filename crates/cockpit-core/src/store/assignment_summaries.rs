//! An assignment is identified by driver session, swarm run and job name.
//! Project an explicit list of fields. Never serialize a saved call, plan,
//! worktree manifest, reply, or the session's conversation.

use super::CockpitDb;
use rusqlite::{OptionalExtension, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct AssignmentEvidence {
    pub inspected: usize,
    pub omitted: usize,
    pub complete: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct AssignmentSummary {
    run: String,
    name: String,
    role: String,
    kind: &'static str,
    status: String,
    model: String,
    provider: String,
    depends_on: Vec<String>,
    checks: Vec<String>,
    updated: String,
    used: u64,
    evidence: AssignmentEvidence,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Fields {
    name: String,
    role: String,
    depends_on: Vec<String>,
    checks: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Saved {
    job: Fields,
    model: String,
    provider: String,
    evidence_v1: AssignmentEvidence,
}

fn label(value: String) -> String {
    if value.len() > 160 || value.chars().any(char::is_control) {
        return String::new();
    }
    value
}

fn job_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

impl Saved {
    fn summary(self, run: String, status: String, updated: String, used: u64) -> AssignmentSummary {
        let Fields {
            name,
            role,
            depends_on,
            checks,
        } = self.job;
        let kind = if !checks.is_empty() {
            "verifier"
        } else if matches!(name.as_str(), "coordinator_plan" | "coordinator_synthesis") {
            "coordinator"
        } else {
            "worker"
        };
        AssignmentSummary {
            run,
            name,
            role: label(role),
            kind,
            status,
            updated,
            used,
            provider: label(self.provider),
            model: label(self.model),
            depends_on: depends_on
                .into_iter()
                .filter(|s| job_name(s))
                .take(16)
                .collect(),
            checks: checks.into_iter().filter(|s| job_name(s)).take(4).collect(),
            evidence: self.evidence_v1,
        }
    }
}

impl CockpitDb {
    pub fn assignment_summaries(&self, driver: &str) -> Result<Option<Vec<AssignmentSummary>>> {
        let db = self.conn.lock().unwrap();
        let Some(streaming) = db
            .query_row(
                "SELECT status='streaming' FROM sessions WHERE id=?1",
                [driver],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let mut stmt = db.prepare_cached(
            "SELECT run, name, status, updated, used, payload FROM assignments
             WHERE driver=?1 ORDER BY status IN ('running','stopping') DESC,
             updated DESC, run DESC, name LIMIT 100",
        )?;
        let mut rows = stmt.query([driver])?;
        let mut summaries = Vec::new();
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            if !job_name(&name) {
                continue;
            }
            let mut saved =
                serde_json::from_slice::<Saved>(row.get_ref(5)?.as_bytes()?).unwrap_or_default();
            saved.job.name = name;
            summaries.push(saved.summary(row.get(0)?, row.get(2)?, row.get(3)?, row.get(4)?));
        }

        // The coordinator persists a validated plan before dispatch. Show
        // pending jobs only for this streaming turn, never a prior one. The
        // coordinator's tool call ID is the exact run ID used in assignments.
        if streaming {
            let active = db.query_row(
                "SELECT call_id, ended_at, result_text, message_id FROM tool_invocations
                 WHERE session_id=?1 AND tool_name='swarm_plan' AND is_error=0
                   AND ended_at IS NOT NULL AND length(result_text)<=512000
                   AND message_id=(SELECT id FROM messages WHERE session_id=?1 ORDER BY seq DESC LIMIT 1)
                 ORDER BY rowid DESC LIMIT 1",
                [driver],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            ).optional()?;
            if let Some((run, updated, plan, message)) = active {
                let mut skipped = db.prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM tool_invocations
                     WHERE session_id=?1 AND message_id=?2 AND tool_name='swarm/@'||?3
                     AND is_subagent=1 AND args_json->>'skipped'=1)",
                )?;
                let jobs = serde_json::from_str::<Vec<Fields>>(&plan).unwrap_or_default();
                for job in jobs.into_iter().take(24) {
                    if !job_name(&job.name)
                        || summaries.iter().any(|s| s.run == run && s.name == job.name)
                    {
                        continue;
                    }
                    let was_skipped: bool =
                        skipped.query_row([driver, &message, &job.name], |r| r.get(0))?;
                    let state = if was_skipped {
                        "skipped_missing_prereqs"
                    } else {
                        "waiting"
                    };
                    let saved = Saved {
                        job,
                        ..Default::default()
                    };
                    summaries.insert(
                        0,
                        saved.summary(run.clone(), state.into(), updated.clone(), 0),
                    );
                }
            }
        }
        summaries.truncate(100);
        Ok(Some(summaries))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn active_assignments_and_dependencies_survive_a_long_history() {
        let db = CockpitDb::open_in_memory().unwrap();
        let id = db
            .create_session(None, crate::Mode::Chat, "driver", None, None)
            .unwrap()
            .id;
        let payload = json!({
            "job":{"name":"stale","depends_on":["other"],"role":"@driver","task":"secret"},
            "worker":{"root":"secret"}, "model":"test-model","provider":"test"
        })
        .to_string();
        db.begin_assignment(&id, "active", "check", &payload, false)
            .unwrap();
        for i in 0..105 {
            let run = format!("previous-{i}");
            db.begin_assignment(&id, &run, "check", &payload, false)
                .unwrap();
            db.end_assignment(&id, &run, "check", "done", 23).unwrap();
        }
        let jobs = db.assignment_summaries(&id).unwrap().unwrap();
        assert_eq!(jobs.len(), 100);
        assert_eq!(jobs[0].run, "active");
        assert_eq!(jobs[0].name, "check");
        assert_eq!(jobs[0].depends_on, ["other"]);
        assert_eq!(jobs[1].used, 23);
        assert!(!json!(jobs).to_string().contains("secret"));
    }
}
