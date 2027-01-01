use super::git;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    ReadOnly,
    #[default]
    Linked,
    Independent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub title: String,
    /// Sections in one document are supplied together to one workflow.
    pub steps: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub workspace_id: String,
    pub workflow_id: String,
    pub workflow_scope: String,
    pub items: Vec<Item>,
    /// Opaque caller-supplied task reference, covered by the preview digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_task_id: Option<String>,
    pub mode: Mode,
    pub branch_prefix: String,
    pub allowed: Vec<String>,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    /// One isolated branch. Only a live, guarded terminal failure can be classified.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub isolate_guarded_failure: bool,
    /// Per-filesystem admission floor. Omit zero to retain existing request digests.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub min_free_bytes: u64,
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
pub struct StageModel {
    pub step_id: String,
    pub title: String,
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Preview {
    #[serde(default)]
    pub models: Vec<StageModel>,
    pub digest: String,
    pub base: Option<String>,
    pub branches: Vec<String>,
    pub workflow_title: String,
    pub gate_count: usize,
    pub step_count: usize,
    pub check_count: usize,
    pub provider_id: String,
    pub model_id: String,
    pub commands: Vec<String>,
    pub request: Request,
    pub readiness: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permission_notes: Vec<String>,
    /// Absent on legacy guarded stacks, where every step had to qualify.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation_steps: Option<Vec<String>>,
}

impl Preview {
    pub(super) fn validate_model_selections(
        &self,
        workflows: &crate::PipelineRunner,
    ) -> Result<(), String> {
        use crate::model_policy::validate_selection;
        validate_selection(
            self.request.provider_id.as_deref().unwrap_or_default(),
            self.request.model_id.as_deref().unwrap_or_default(),
        )?;
        if !self.provider_id.is_empty() || !self.model_id.is_empty() {
            workflows.check_registered_model(&self.provider_id, &self.model_id)?;
        }
        for stage in &self.models {
            workflows.check_registered_model(&stage.provider_id, &stage.model_id)?;
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ItemResult {
    pub title: String,
    pub status: String,
    pub workflow_run_id: Option<String>,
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
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_task_id: Option<String>,
    pub workspace_id: String,
    #[serde(default)]
    pub workflow_id: String,
    #[serde(default)]
    pub workflow_title: String,
    pub mode: Mode,
    pub created_at: u64,
    pub start_at: u64,
    pub stop_at: u64,
    pub status: String,
    pub phase: String,
    pub reason: String,
    pub items: Vec<ItemResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated_failure: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Journal {
    pub run: Run,
    pub snapshot: Preview,
    pub repository: String,
    pub index: usize,
    /// Durable intent precedes dispatch. Never guess that a lost reply means no run.
    pub in_flight: bool,
    /// Durable intent precedes creation of the local branch.
    pub candidate: Option<String>,
    pub requested: Option<String>,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl Request {
    pub(crate) fn task_id(&self) -> Option<&str> {
        self.external_task_id.as_deref()
    }

    pub(crate) fn valid_external_task_id(id: &str) -> bool {
        (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_graphic())
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        crate::model_policy::validate_selection(
            self.provider_id.as_deref().unwrap_or_default(),
            self.model_id.as_deref().unwrap_or_default(),
        )?;
        if serde_json::to_vec(self)
            .map_err(|_| "Invalid local run")?
            .len()
            > 256 * 1024
        {
            return Err("Keep the run under 256 KiB".into());
        }
        if !(1..=32).contains(&self.items.len())
            || self.items.iter().map(|i| i.steps.len()).sum::<usize>() > 100
            || self.items.iter().any(|i| {
                i.title.trim().is_empty()
                    || i.title.len() > 256
                    || i.title.chars().any(char::is_control)
                    || i.steps.is_empty()
                    || i.steps
                        .iter()
                        .any(|s| s.trim().is_empty() || s.contains('\0'))
            })
        {
            return Err(
                "Supply 1–32 titled plans with up to 100 nonempty sections in total".into(),
            );
        }
        if let Some(id) = &self.external_task_id {
            if !Self::valid_external_task_id(id) {
                return Err("Use 1–128 visible ASCII characters for the external task ID.".into());
            }
        }
        if self.isolate_guarded_failure && (self.mode != Mode::Linked || self.items.len() != 1) {
            return Err("Guarded failure isolation requires one linked plan.".into());
        }
        if !(1..=1440).contains(&self.timeout_minutes) {
            return Err("Choose a time limit from 1 to 1440 minutes".into());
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
        if !matches!(self.workflow_scope.as_str(), "workspace" | "global")
            || self.workflow_id.trim().is_empty()
        {
            return Err("Choose a workflow from this project".into());
        }
        for field in [&self.provider_id, &self.model_id, &self.reasoning_effort]
            .into_iter()
            .flatten()
        {
            if field.trim().is_empty() || field.len() > 256 || field.chars().any(char::is_control) {
                return Err("Choose valid workflow model settings".into());
            }
        }
        if self
            .reasoning_effort
            .as_deref()
            .is_some_and(|v| !matches!(v, "low" | "medium" | "high" | "xhigh"))
        {
            return Err("Choose a supported reasoning effort".into());
        }
        if self.mode == Mode::ReadOnly {
            if !self.allowed.is_empty() {
                return Err("Read-only workflows cannot save edits".into());
            }
        } else {
            if self.allowed.is_empty() || self.allowed.len() > 64 {
                return Err(
                    "Choose the whole project or 1–64 files or directories for edits".into(),
                );
            }
            git::validate_scope(&self.allowed)?;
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
        }
        Ok(())
    }
}

impl Journal {
    pub(super) fn new(snapshot: Preview, repository: String, now: u64) -> Self {
        let q = &snapshot.request;
        let start_at = q.start_at.unwrap_or(now);
        let stop_at = q
            .stop_at
            .unwrap_or_else(|| start_at.saturating_add(q.timeout_minutes * 60));
        let scheduled = start_at > now;
        let items = q
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| ItemResult {
                title: item.title.clone(),
                status: "waiting".into(),
                branch: snapshot.branches.get(i).cloned(),
                total: snapshot.step_count,
                checks_total: snapshot.check_count,
                ..Default::default()
            })
            .collect();
        let run = Run {
            id: crate::store::new_id(),
            external_task_id: q.task_id().map(str::to_owned),
            workspace_id: q.workspace_id.clone(),
            workflow_id: q.workflow_id.clone(),
            workflow_title: snapshot.workflow_title.clone(),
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
            items,
            isolated_failure: None,
        };
        Self {
            run,
            snapshot,
            repository,
            index: 0,
            in_flight: false,
            candidate: None,
            requested: None,
        }
    }

    pub(crate) fn child_key(&self) -> String {
        let mode = if self.run.mode == Mode::ReadOnly {
            "read_only"
        } else {
            "write"
        };
        format!("local-stack:{mode}:{}:{}", self.run.id, self.index)
    }

    pub(super) fn finish(&mut self, status: &str, reason: &str) {
        self.run.status = status.into();
        self.run.isolated_failure = None;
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
