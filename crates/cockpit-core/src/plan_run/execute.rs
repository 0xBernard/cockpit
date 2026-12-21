//! A plan is a single, normal workflow run. The journal only owns sequencing,
//! observation and the local Git handoff between runs.
use super::{controller::Outcome, git, Controller, ItemResult, Journal, Mode};
use crate::{
    config::WorktreeCleanupPolicy,
    store::{now_iso, WorkflowRunRecord},
    workflow::{truncate_utf8_prefix, LocalWorkflow, StartWorkflowRequest},
    worktree::WorktreeRunOverride,
};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

impl Journal {
    fn task_trigger(&self) -> Option<String> {
        self.snapshot
            .request
            .task_id()
            .map(|id| serde_json::json!({"external_task_id":id}).to_string())
    }

    fn parents(&self) -> Outcome<Vec<(String, String)>> {
        if self.run.mode != Mode::Linked {
            return Ok(Vec::new());
        }
        self.run.items[..self.index]
            .iter()
            .map(|item| {
                if item.status != "verified" {
                    return Err("A prerequisite has not passed".into());
                }
                Ok((
                    item.branch.clone().ok_or("Missing parent branch")?,
                    item.head.clone().ok_or("Missing parent commit")?,
                ))
            })
            .collect()
    }

    fn assert_refs(&self, root: &Path) -> Outcome<()> {
        for (name, sha) in self.parents()? {
            if git::tip(root, &name)?.as_ref() != Some(&sha) {
                return Err("A verified parent branch moved".into());
            }
        }
        if let Some(branch) = &self.run.items[self.index].branch {
            let current = git::tip(root, branch)?;
            if current.is_some() && current != self.candidate {
                return Err("The output branch changed outside this run".into());
            }
        }
        Ok(())
    }

    fn goal(&self) -> String {
        self.snapshot.request.items[self.index]
            .steps
            .join("\n\n")
            .trim()
            .to_string()
    }

    fn publish(&mut self, root: &Path) -> Outcome<()> {
        let sha = self.candidate.as_deref().ok_or("Missing saved candidate")?;
        let branch = self.run.items[self.index]
            .branch
            .as_deref()
            .ok_or("Missing output branch")?;
        // Crash after update-ref but before save_local: acknowledge that exact
        // commit. Never advance an output ref that somebody else created.
        if git::tip(root, branch)?.as_deref() != Some(sha) {
            git::publish(root, branch, None, sha, &self.parents()?)?;
        }
        self.run.items[self.index].head = self.candidate.take();
        Ok(())
    }
}

impl ItemResult {
    fn observe(&mut self, child: &WorkflowRunRecord) {
        self.workflow_run_id = Some(child.id.clone());
        // Count only the last attempt at each step, never retries or escalations.
        let mut latest = std::collections::HashMap::new();
        for step in child.steps.iter().filter(|s| !s.is_escalation) {
            latest.insert(step.step_idx, step);
        }
        self.completed = latest
            .values()
            .filter(|s| matches!(s.status.as_str(), "completed" | "skipped"))
            .count();
        self.checks_passed = latest
            .values()
            .filter(|s| {
                s.step_kind == "check" && s.status == "completed" && s.check_exit_code == Some(0)
            })
            .count();
        if child.status == "completed" {
            self.summary = child
                .steps
                .iter()
                .rev()
                .filter(|s| s.status == "completed")
                .find_map(|s| s.assistant_output_md.as_deref())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{} completed.", child.workflow_title));
            self.normalize_handoff();
            if self.summary.len() > 2048 {
                self.summary = truncate_utf8_prefix(&self.summary, 2048);
            }
        }
    }

    // Human-readable stack cards are independent of workflow validation.
    // Also handle older journals that stored the entire (possibly clipped)
    // assistant reply when either optional handoff field was absent.
    pub(crate) fn normalize_handoff(&mut self) {
        let text = self.summary.trim();
        let body = text
            .split_once('\n')
            .filter(|(tag, _)| tag.trim().eq_ignore_ascii_case("```json") || tag.trim() == "```")
            .map(|(_, rest)| rest.strip_suffix("```").unwrap_or(rest))
            .unwrap_or(text)
            .trim();
        if !body.starts_with(['{', '[']) {
            return;
        }
        let report = match serde_json::from_str::<serde_json::Value>(body) {
            Ok(value) => value,
            // Don't mistake Markdown links, checklists or bracketed prose for JSON.
            Err(_) if body[1..].trim_start().starts_with(['"', '{']) => serde_json::Value::Null,
            Err(_) => return,
        };
        if let Some(checks) = report["manual_checks"].as_array() {
            self.manual_checks = checks
                .iter()
                .filter_map(|s| s.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(20)
                .map(|check| truncate_utf8_prefix(check, 512))
                .collect();
        }
        self.summary = report["summary"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_utf8_prefix(s, 2048))
            .unwrap_or_else(|| "Workflow finished. Open the workflow for details.".into());
    }
}

impl Controller {
    pub(super) fn find_child(&self, job: &Journal) -> Outcome<Option<WorkflowRunRecord>> {
        let child = self
            .db
            .get_workflow_run_by_idempotency_key(&job.child_key())
            .map_err(|_| "Could not read the workflow result")?;
        if let Some(c) = &child {
            let item = &job.run.items[job.index];
            if c.workflow_id != job.run.workflow_id
                || c.workspace_id != job.run.workspace_id
                || c.user_goal != job.goal()
                || c.trigger_payload_json != job.task_trigger()
                || c.worktree_base_ref != item.base
                || item.workflow_run_id.as_ref().is_some_and(|id| id != &c.id)
            {
                return Err("The workflow no longer matches this plan".into());
            }
        }
        Ok(child)
    }

    fn launch(
        &self,
        job: &Journal,
        workflow: LocalWorkflow,
        receipt: Option<crate::workflow::diagnostics::FailureReceipt>,
    ) -> Outcome<WorkflowRunRecord> {
        let base = job.run.items[job.index].base.clone();
        let req = StartWorkflowRequest {
            workspace_id: Some(job.run.workspace_id.clone()),
            workflow_id: job.run.workflow_id.clone(),
            provider_id: workflow.provider_id,
            model_id: workflow.model_id,
            reasoning_effort: job.snapshot.request.reasoning_effort.clone(),
            user_goal: job.goal(),
            idempotency_key: Some(job.child_key()),
            trigger_payload_json: job.task_trigger(),
            // No approved_plan_md, skipped checks or gate
            // decisions. The workflow keeps its own approval policy.
            worktree: Some(WorktreeRunOverride {
                enabled: Some(base.is_some()),
                base_ref: base,
                detached: Some(true),
                fetch_before_create: Some(false),
                cleanup: Some(if job.run.mode == Mode::ReadOnly {
                    WorktreeCleanupPolicy::OnFinish
                } else {
                    WorktreeCleanupPolicy::Keep
                }),
                force_cleanup_dirty: Some(false),
                delete_branch_on_cleanup: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let started = self
            .workflows
            .start_stack_child(
                workflow.definition,
                req,
                &job.run.id,
                &job.snapshot.request.allowed,
                receipt,
            )
            .map_err(|e| e.to_string())?;
        if started.replayed {
            return Err(
                "A workflow already exists for this plan. Inspect it before continuing.".into(),
            );
        }
        Ok(started.run)
    }

    pub(super) fn close_gate(&self, job: &Journal) -> Outcome<()> {
        if job.in_flight {
            if let Some(child) = self.find_child(job)? {
                if child.status == "awaiting_decision" {
                    self.workflows
                        .abort_run(&child.id, Some("Plan stack stopped or expired"))
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(())
    }

    fn abort_child(&self, child: &WorkflowRunRecord) -> Outcome<()> {
        self.workflows
            .abort_run(&child.id, Some("Plan stack stopped"))
            .map_err(|e| e.to_string())?;
        // The runner updates the row *before* its process cancellation finishes.
        // Keep ownership of this repository until the driver exits.
        while self.workflows.local_driver_active(child) {
            thread::sleep(Duration::from_millis(25));
        }
        Ok(())
    }

    fn wait_for_workflow(
        &self,
        job: &mut Journal,
        mut child: WorkflowRunRecord,
        cancel: &AtomicBool,
    ) -> Outcome<Option<WorkflowRunRecord>> {
        let mut last = None;
        loop {
            let progress = (
                child.status.clone(),
                child.current_step_idx,
                child.steps.len(),
            );
            if last.as_ref() != Some(&progress) {
                let item = &mut job.run.items[job.index];
                item.observe(&child);
                job.run.phase = if child.status == "awaiting_decision" {
                    format!("Waiting at a workflow gate · {}", item.title)
                } else {
                    format!(
                        "{} · plan {} of {}",
                        child.workflow_title,
                        job.index + 1,
                        job.run.items.len()
                    )
                };
                last = Some(progress);
                if let Err(e) = self.checkpoint(job, false) {
                    self.abort_child(&child)?;
                    return Err(e);
                }
            }
            if cancel.load(Ordering::Acquire) || self.now() >= job.run.stop_at {
                if child.status == "awaiting_decision"
                    && self.closing.load(Ordering::Acquire)
                    && self.now() < job.run.stop_at
                    && job.requested.as_deref() != Some("stop")
                {
                    // Recovery reconnects this existing gate, even across a clean restart.
                    return Ok(None);
                }
                self.abort_child(&child)?;
                if self.now() >= job.run.stop_at {
                    job.in_flight = false;
                }
                return Err("The workflow was stopped".into());
            }
            if !matches!(child.status.as_str(), "running" | "awaiting_decision") {
                return Ok(Some(child));
            }
            thread::sleep(Duration::from_millis(200));
            let observed = self.db.get_workflow_run(&child.id);
            if observed.is_err() {
                self.abort_child(&child)?;
                return Err("Could not observe the workflow".into());
            }
            child = observed
                .ok()
                .flatten()
                .ok_or("Workflow no longer exists. No replacement was launched.")?;
        }
    }

    /// Only the live initial driver can supply a matching guarded receipt.
    /// No child resume, publication, deletion or direct lock manipulation.
    fn isolate(
        &self,
        job: &mut Journal,
        child: &WorkflowRunRecord,
        cancel: &AtomicBool,
        receipt: &crate::workflow::diagnostics::FailureReceipt,
    ) -> Outcome<bool> {
        if job.candidate.is_some()
            || job.run.mode != Mode::Linked
            || job.run.items.len() != 1
            || job.run.items[0].head.is_some()
            || !job.snapshot.request.isolate_guarded_failure
        {
            return Ok(false);
        }
        let Some((step_id, code)) = receipt.get() else {
            return Ok(false);
        };
        let review_stop = *code == "review_limit";
        let detail = if review_stop {
            if child.status != "aborted" || job.snapshot.request.task_id().is_none() {
                return Ok(false);
            }
            crate::workflow::diagnostics::REVIEW_STOP.to_string()
        } else {
            if child.status != "interrupted" {
                return Ok(false);
            }
            crate::workflow::diagnostics::describe(code)
        };
        if !child.steps.last().is_some_and(|s| {
            s.id == *step_id
                && (review_stop
                    || job
                        .snapshot
                        .isolation_steps
                        .as_ref()
                        .is_none_or(|steps| steps.contains(&s.step_id)))
                && s.step_idx == child.current_step_idx
                && s.step_kind == "skill"
                && !s.is_escalation
                && !s.side_effecting
                && s.status == "failed"
                && s.check_output.as_deref() == Some(detail.as_str())
                && s.ended_at.is_some()
                && (review_stop || s.assistant_message_id.is_some())
        }) {
            return Ok(false);
        }
        let stopping = || cancel.load(Ordering::Acquire) || self.closing.load(Ordering::Acquire);
        for _ in 0..80 {
            if !self.workflows.local_driver_active(child) || stopping() {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        if stopping()
            || self.workflows.local_driver_active(child)
            || self.find_child(job)?.as_ref() != Some(child)
        {
            return Ok(false);
        }
        let (root, _) = self.verify(job)?;
        job.assert_refs(&root)?;
        let worktree = Path::new(
            child
                .worktree_path
                .as_deref()
                .ok_or("Missing workflow checkout")?,
        );
        let base = job
            .snapshot
            .base
            .as_deref()
            .ok_or("Missing approved base")?;
        if git::detached(&root, worktree, base)? != base
            || stopping()
            || self.now() >= job.run.stop_at
            || job.requested.is_some()
        {
            return Ok(false);
        }
        let reason = format!("{detail} Guarded step stopped. Partial work isolated.");
        job.in_flight = false;
        job.finish("blocked", &reason);
        job.run.isolated_failure = Some((*code).to_owned());
        Ok(true)
    }

    fn complete_plan(
        &self,
        job: &mut Journal,
        child: &WorkflowRunRecord,
        cancel: &AtomicBool,
    ) -> Outcome<()> {
        let item = &job.run.items[job.index];
        if child.status != "completed" {
            return Err(format!(
                "Workflow {}. Open the workflow run for details.",
                child.status
            ));
        }
        if item.checks_passed != item.checks_total || item.completed != item.total {
            return Err("The workflow ended with unresolved steps or checks".into());
        }
        if job.run.mode == Mode::ReadOnly {
            return Ok(());
        }
        let base = item.base.clone().ok_or("Missing plan base")?;
        let path = Path::new(
            child
                .worktree_path
                .as_deref()
                .ok_or("Missing workflow worktree")?,
        );
        let (root, _) = self.verify(job)?;
        job.assert_refs(&root)?;
        let sha = git::prepare_worktree(
            &root,
            &base,
            path,
            &job.snapshot.request.allowed,
            &item.title,
        )?;
        job.candidate = Some(sha);
        self.checkpoint(job, false)?;
        if cancel.load(Ordering::Acquire) || self.now() >= job.run.stop_at {
            return Err("Stopped before saving the branch".into());
        }
        self.publish_plan(job, &root)
    }

    // A restart can resume between saving the candidate and publishing it.
    // Cleanup is best-effort in both paths and never invalidates a saved plan.
    fn publish_plan(&self, job: &mut Journal, root: &Path) -> Outcome<()> {
        job.publish(root)?;
        let item = &job.run.items[job.index];
        let Ok(Some(child)) = self.find_child(job) else {
            return Ok(());
        };
        if child.status != "completed"
            || child.worktree_branch.is_some()
            || child.worktree_cleaned_at.is_some()
            || item.workflow_run_id.as_ref() != Some(&child.id)
        {
            return Ok(());
        }
        if let (Some(path), Some(base), Some(branch), Some(sha)) = (
            child.worktree_path.as_deref(),
            item.base.as_deref(),
            item.branch.as_deref(),
            item.head.as_deref(),
        ) {
            let (status, at) = match git::cleanup(root, Path::new(path), base, branch, sha) {
                Ok(()) => ("cleaned", Some(now_iso())),
                Err(_) if !Path::new(path).is_dir() => ("cleanup_failed", None),
                Err(_) => ("retained_dirty", None),
            };
            let _ = self
                .db
                .update_workflow_run_worktree_status(&child.id, status, at.as_deref());
        }
        Ok(())
    }

    pub(super) fn execute(&self, job: &mut Journal, cancel: &AtomicBool) -> Outcome<()> {
        while job.index < job.run.items.len() {
            let i = job.index;
            if job.candidate.is_some() {
                let (root, _) = self.verify(job)?;
                job.assert_refs(&root)?;
                if cancel.load(Ordering::Acquire) || self.now() >= job.run.stop_at {
                    return Err("Stopped before saving the branch".into());
                }
                self.publish_plan(job, &root)?;
                job.run.items[i].status = "verified".into();
            } else {
                let receipt = job
                    .snapshot
                    .request
                    .isolate_guarded_failure
                    .then(crate::workflow::diagnostics::FailureReceipt::default);
                let child = if job.in_flight {
                    self.find_child(job)?
                        .ok_or("Missing workflow. Nothing was restarted.")?
                } else {
                    let (root, workflow) = self.verify(job)?;
                    job.assert_refs(&root)?;
                    if job
                        .snapshot
                        .request
                        .last_start
                        .is_some_and(|t| self.now() > t)
                    {
                        job.finish("missed", "The latest start time for a new plan has passed");
                        return Ok(());
                    }
                    let base = job
                        .parents()?
                        .pop()
                        .map(|p| p.1)
                        .or_else(|| job.snapshot.base.clone());
                    job.run.items[i].base = base;
                    self.check_storage(
                        &root,
                        &job.snapshot.request,
                        job.run.items[i].base.is_some(),
                    )?;
                    if !self.checkpoint(job, true)? {
                        return Ok(());
                    }
                    match self.launch(job, workflow, receipt.clone()) {
                        Ok(child) => child,
                        Err(e) => {
                            job.in_flight = self.find_child(job)?.is_some();
                            return Err(e);
                        }
                    }
                };
                let Some(child) = self.wait_for_workflow(job, child, cancel)? else {
                    return Ok(());
                };
                if let Some(proof) = receipt.as_ref() {
                    if self.isolate(job, &child, cancel, proof)? {
                        return Ok(());
                    }
                }
                if matches!(child.status.as_str(), "unknown" | "interrupted") {
                    return Err(
                        crate::workflow::diagnostics::interruption(&child).unwrap_or_else(|| {
                            "Workflow interrupted. Inspect the existing run before retrying.".into()
                        }),
                    );
                }
                job.in_flight = false;
                match self.complete_plan(job, &child, cancel) {
                    Ok(()) => job.run.items[i].status = "verified".into(),
                    Err(e)
                        if job.run.mode != Mode::Linked
                            && job.candidate.is_none()
                            && !cancel.load(Ordering::Acquire) =>
                    {
                        job.run.items[i].status = "blocked".into();
                        job.run.items[i].reason = e;
                    }
                    Err(e) => return Err(e),
                }
            }
            job.index += 1;
            if job.index < job.run.items.len() && !self.checkpoint(job, false)? {
                return Ok(());
            }
        }
        job.run.phase = "Finished".into();
        if job.run.items.iter().all(|r| r.status == "verified") {
            job.finish("completed", "");
        } else {
            job.finish(
                "blocked",
                "Some plans could not be completed. Check their workflow runs.",
            );
        }
        Ok(())
    }
}
