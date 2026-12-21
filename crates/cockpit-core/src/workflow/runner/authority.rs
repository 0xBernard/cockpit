//! Keep externally owned runs fenced while executing. An unconfirmed response
//! after launch is an uncertain attempt, never permission for an automatic retry.
use super::*;
use crate::workflow::checks::ShellCheckResult;

pub(super) struct Authority {
    command: Option<String>,
    cutoff: Option<u64>,
    run_dir: PathBuf,
    payload: Option<String>,
    env: BTreeMap<String, String>,
}

impl Authority {
    pub(super) fn new(
        config: &Config,
        workspace: &WorkspaceRecord,
        home: &Path,
        data: &Path,
        root: &Path,
        run: &WorkflowRunRecord,
        run_dir: &Path,
    ) -> Self {
        let command = run
            .trigger_dedupe_key
            .as_ref()
            .and_then(|_| config.trigger_resume_checks.get(&run.workflow_id))
            .cloned();
        let mut env = resolve_workspace_env(config, workspace, home, data, root);
        env.insert(
            "COCKPIT_TRIGGER_JSON".into(),
            run_dir.join("trigger.json").display().to_string(),
        );
        env.insert("COCKPIT_RUN_ID".into(), run.id.clone());
        env.insert("COCKPIT_WORKFLOW_ID".into(), run.workflow_id.clone());
        env.insert("COCKPIT_RUN_DIR".into(), run_dir.display().to_string());
        Self {
            command,
            cutoff: managed::deadline(run.trigger_payload_json.as_deref()),
            run_dir: run_dir.to_owned(),
            payload: run.trigger_payload_json.clone(),
            env,
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.command.is_some() || self.cutoff.is_some()
    }

    fn remaining(&self) -> Duration {
        let Some(end) = self.cutoff else {
            return Duration::MAX;
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or(Duration::MAX);
        Duration::from_secs(end).saturating_sub(now)
    }

    pub(super) fn expired(&self) -> bool {
        self.remaining().is_zero()
    }

    pub(super) async fn verify(&self) -> bool {
        let Some(command) = &self.command else {
            return self.cutoff.is_none();
        };
        if self.expired()
            || command.trim().is_empty()
            || self.payload.is_none()
            || std::fs::read_to_string(self.run_dir.join("trigger.json")).ok() != self.payload
        {
            return false;
        }
        let (_tx, mut rx) = watch::channel(false);
        let check = run_shell_check(
            &self.run_dir,
            command,
            self.remaining().min(Duration::from_secs(30)),
            &self.env,
            &mut rx,
        )
        .await;
        !self.expired() && !check.timed_out && !check.cancelled && check.exit_code == Some(0)
    }

    pub(super) async fn revoked(&self) {
        if !self.enabled() {
            return std::future::pending().await;
        }
        loop {
            let interval = Duration::from_secs(if self.cutoff.is_some() { 8 } else { 60 });
            tokio::time::sleep(interval.min(self.remaining())).await;
            if !self.verify().await {
                return;
            }
        }
    }

    pub(super) async fn shell(
        &self,
        root: &Path,
        command: &str,
        timeout: Duration,
        env: &BTreeMap<String, String>,
        cancel: &mut watch::Receiver<bool>,
        terminal_script: bool,
    ) -> Option<ShellCheckResult> {
        if !self.enabled() {
            return Some(run_shell_check(root, command, timeout, env, cancel).await);
        }
        let (tx, mut rx) = watch::channel(*cancel.borrow());
        let check = run_shell_check(root, command, timeout, env, &mut rx);
        tokio::pin!(check);
        let result = tokio::select! {
            result=&mut check=>result,
            _=wait_cancelled(cancel)=>{
                let _=tx.send(true);
                return Some(check.await);
            },
            _=self.revoked()=>{
                let _=tx.send(true);
                // Await process-group cleanup before releasing the repository.
                let _=check.await;
                return None;
            },
        };
        // A terminal delivery may itself have closed the upstream lease.
        (result.cancelled
            || (terminal_script && result.exit_code == Some(0))
            || self.verify().await)
            .then_some(result)
    }
}

pub(super) fn pause(
    db: &CockpitDb,
    sink: &Arc<dyn WorkflowEventSink>,
    run_id: &str,
    step: &str,
    idx: usize,
    started: bool,
) {
    let status = if started { "unknown" } else { "interrupted" };
    let why="Trigger ownership could not be confirmed. Inspect the claim and partial results before resuming.";
    if db
        .finish_workflow_step_check(step, status, None, why)
        .is_err()
        || db
            .set_workflow_run_state(run_id, status, idx, None, None)
            .is_err()
    {
        eprintln!("Could not persist ownership interruption for {run_id}");
    }
    if let Ok(Some(run)) = db.get_workflow_run(run_id) {
        sink.on_workflow_event(WorkflowEvent::RunUpdated { run });
    }
}
