use super::{git, Agent};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    ReadOnly,
    Linked,
    Independent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub title: String,
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub workspace_id: String,
    pub items: Vec<Item>,
    pub mode: Mode,
    pub branch_prefix: String,
    pub allowed: Vec<String>,
    pub checks: Vec<String>,
    pub writer: Agent,
    pub reviewer: Agent,
    pub repairs: usize,
    pub max_sessions: usize,
    pub timeout_minutes: u64,
    pub start_at: Option<u64>,
    pub last_start: Option<u64>,
    pub stop_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submission {
    pub request: Request,
    pub digest: String,
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preview {
    pub digest: String,
    pub base: Option<String>,
    pub branches: Vec<String>,
    pub max_sessions: usize,
    pub request: Request,
    pub readiness: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ItemResult {
    pub title: String,
    pub status: String,
    pub branch: Option<String>,
    pub base: Option<String>,
    pub head: Option<String>,
    pub completed: usize,
    pub total: usize,
    pub summary: String,
    pub manual_checks: Vec<String>,
    pub checks_passed: usize,
    pub checks_total: usize,
    pub reason: String,
    pub repairs: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub workspace_id: String,
    pub mode: Mode,
    pub created_at: u64,
    pub start_at: u64,
    pub stop_at: u64,
    pub status: String,
    pub phase: String,
    pub reason: String,
    pub sessions: usize,
    pub max_sessions: usize,
    pub items: Vec<ItemResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Journal {
    pub run: Run,
    pub snapshot: Preview,
    pub repository: String,
    pub index: usize,
    /// Never automatically replay an interrupted provider call.
    pub in_flight: bool,
    /// Unreferenced commit persisted before the compare-and-swap of the branch.
    pub candidate: Option<String>,
    pub repair: Option<String>,
    pub requested: Option<String>,
}

fn valid_agent(a: &Agent) -> bool {
    !a.model.is_empty()
        && a.model != "default"
        && a.model.len() <= 128
        && a.model.as_bytes()[0].is_ascii_alphanumeric()
        && a.model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
        && matches!(a.effort.as_str(), "low" | "medium" | "high" | "xhigh")
}

impl Request {
    pub(super) fn validate(&self) -> Result<usize, String> {
        if serde_json::to_vec(self)
            .map_err(|_| "Invalid local run")?
            .len()
            > 256 * 1024
        {
            return Err("Keep the run under 256 KiB".into());
        }
        let count = self.items.len();
        let steps: usize = self.items.iter().map(|i| i.steps.len()).sum();
        if !(1..=32).contains(&count)
            || steps > 100
            || self.items.iter().any(|i| {
                i.title.trim().is_empty()
                    || i.title.len() > 256
                    || i.steps.is_empty()
                    || i.steps.iter().any(|s| s.trim().is_empty())
            })
        {
            return Err("Supply 1–32 titled items with up to 100 nonempty steps in total".into());
        }
        if self.repairs > 1
            || !(1..=1440).contains(&self.timeout_minutes)
            || !(1..=200).contains(&self.max_sessions)
        {
            return Err("Choose 0–1 repairs, 1–1440 minutes and 1–200 sessions".into());
        }
        match (self.start_at, self.last_start, self.stop_at) {
            (None, None, None) => (),
            (Some(s), Some(l), Some(e))
                if s <= l && l < e && e <= 253402300799 && e - s <= self.timeout_minutes * 60 => {}
            _ => {
                return Err(
                    "Choose a start, latest start and hard stop within the time limit".into(),
                )
            }
        }
        if !valid_agent(&self.reviewer)
            || (self.mode != Mode::ReadOnly && !valid_agent(&self.writer))
        {
            return Err(
                "Choose an explicit model and supported reasoning effort for each role".into(),
            );
        }
        let worst = if self.mode == Mode::ReadOnly {
            if !self.checks.is_empty() || !self.allowed.is_empty() || self.repairs != 0 {
                return Err(
                    "Read-only runs cannot edit files, run project commands or repair".into(),
                );
            }
            count
        } else {
            if self.allowed.is_empty() || self.allowed.len() > 64 {
                return Err(
                    "Choose the whole project or 1–64 files or directories for edits".into(),
                );
            }
            git::validate_scope(&self.allowed)?;
            if self.checks.is_empty()
                || self.checks.len() > 10
                || self.checks.iter().any(|s| {
                    s.trim().is_empty() || s.len() > 1024 || s.contains(['\n', '\r', '\0'])
                })
            {
                return Err("Choose 1–10 trusted, single-line verification commands".into());
            }
            let prefix = &self.branch_prefix;
            if prefix.is_empty()
                || prefix.len() > 60
                || !prefix.as_bytes()[0].is_ascii_alphanumeric()
                || !prefix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_/".contains(&b))
            {
                return Err("Choose a short branch prefix with letters, digits, hyphens, slashes or underscores".into());
            }
            git::validate_branch(prefix)?;
            steps + count * (1 + 2 * self.repairs)
        };
        if worst > self.max_sessions {
            return Err(format!(
                "This run may need {worst} sessions. Reduce the work or increase the limit."
            ));
        }
        Ok(worst)
    }
}

impl Journal {
    pub(super) fn new(snapshot: Preview, repository: String, now: u64) -> Self {
        let q = &snapshot.request;
        let start_at = q.start_at.unwrap_or(now);
        let stop_at = q
            .stop_at
            .unwrap_or(u64::MAX)
            .min(start_at.saturating_add(q.timeout_minutes * 60));
        let scheduled = start_at > now;
        let items = q
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| ItemResult {
                title: item.title.clone(),
                status: "waiting".into(),
                branch: snapshot.branches.get(i).cloned(),
                total: item.steps.len(),
                checks_total: q.checks.len(),
                ..Default::default()
            })
            .collect();
        let run = Run {
            id: crate::store::new_id(),
            workspace_id: q.workspace_id.clone(),
            mode: q.mode,
            created_at: now,
            start_at,
            stop_at,
            status: if scheduled { "scheduled" } else { "queued" }.into(),
            phase: if scheduled {
                "Scheduled"
            } else {
                "Waiting for capacity"
            }
            .into(),
            reason: String::new(),
            sessions: 0,
            max_sessions: snapshot.max_sessions,
            items,
        };
        Self {
            run,
            snapshot,
            repository,
            index: 0,
            in_flight: false,
            candidate: None,
            repair: None,
            requested: None,
        }
    }

    pub(super) fn finish(&mut self, status: &str, reason: &str) {
        self.run.status = status.into();
        self.run.reason = reason.into();
        self.requested = None;
        if let Some(item) = self.run.items.get_mut(self.index) {
            if item.status == "running" && status != "paused" {
                item.status = if status == "stopped" {
                    "stopped"
                } else {
                    "blocked"
                }
                .into();
                item.reason = reason.into();
            }
        }
    }
}
