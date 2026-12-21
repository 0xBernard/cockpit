//! Optional host policy for triggered review turns. Neither workflow authors
//! nor payloads choose the executable. Never reconstruct identity from files
//! that an earlier step in the same workflow could have edited.
use super::*;
use crate::workflow::schema::{OutputSchema, OutputSpec};
use serde_json::{json, Value};
use std::process::Stdio;
use tokio::{io::AsyncWriteExt, process::Command};

const FAILURE: &str = "Review authorization unavailable";
use crate::workflow::diagnostics::REVIEW_STOP as STOP;

pub(super) struct Guard<'a> {
    executable: &'a str,
    env: &'a BTreeMap<String, String>,
    event: Value,
}

fn hook_timeout(env: &BTreeMap<String, String>) -> Result<Duration, &'static str> {
    let seconds = match env.get("WORKFLOW_REVIEW_GUARD_TIMEOUT_SECS") {
        None => 40,
        Some(raw) => raw
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|s| *s > 0)
            .ok_or(FAILURE)?,
    };
    Ok(Duration::from_secs(seconds.into()))
}

#[test]
fn review_timeout_is_configurable_and_never_accidentally_unbounded() {
    let mut env = BTreeMap::new();
    assert_eq!(hook_timeout(&env).unwrap().as_secs(), 40);
    let key = "WORKFLOW_REVIEW_GUARD_TIMEOUT_SECS";
    env.insert(key.into(), "75".into());
    assert_eq!(hook_timeout(&env).unwrap().as_secs(), 75);
    for invalid in ["0", "-1", "not a duration"] {
        env.insert(key.into(), invalid.into());
        assert!(hook_timeout(&env).is_err());
    }
}

pub(super) fn is_review(
    env: &BTreeMap<String, String>,
    id: &str,
    skill: Option<&str>,
    output: Option<&OutputSpec>,
) -> bool {
    id == "review"
        || skill == Some("review")
        || env
            .get("WORKFLOW_REVIEW_STEP_IDS")
            .is_some_and(|ids| ids.split(',').any(|s| s.trim() == id))
        || output.is_some_and(|o| o.schema == OutputSchema::Findings)
}

impl<'a> Guard<'a> {
    pub(super) async fn reserve(
        env: &'a BTreeMap<String, String>,
        run: &WorkflowRunRecord,
        id: &str,
        skill: Option<&str>,
        output: Option<&OutputSpec>,
        prompt: &mut String,
    ) -> Result<Option<Self>, &'static str> {
        if !is_review(env, id, skill, output) {
            return Ok(None);
        }
        let listed = |key: &str| {
            env.get(key)
                .is_some_and(|ids| ids.split(',').any(|s| s.trim() == run.workflow_id))
        };
        let required = listed("WORKFLOW_EXTERNAL_TASK_ID_REQUIRED");
        let Some(executable) = env.get("WORKFLOW_REVIEW_GUARD") else {
            return if required { Err(FAILURE) } else { Ok(None) };
        };
        let Some(payload) = run.trigger_payload_json.as_deref() else {
            return if required { Err(FAILURE) } else { Ok(None) };
        };
        let trigger: Value = serde_json::from_str(payload).map_err(|_| FAILURE)?;
        if required
            && !trigger
                .get("external_task_id")
                .and_then(Value::as_str)
                .is_some_and(crate::plan_run::Request::valid_external_task_id)
        {
            return Err(FAILURE);
        }
        let guard = Self {
            executable,
            env,
            event: json!({"phase":"reserve","trigger":trigger,"cockpit_run_id":run.id,
                "attempt_id":new_id()}),
        };
        let response = guard.invoke().await?;
        match response["action"].as_str() {
            Some("skip") if !required => Ok(None),
            Some("allow") => {
                if let Some(context) = response["context"].as_str() {
                    prompt.push_str("\n\n");
                    prompt.push_str(context);
                }
                Ok(Some(guard))
            }
            Some("stop") => Err(STOP),
            _ => Err(FAILURE),
        }
    }

    pub(super) async fn report(mut self, findings: Option<&Value>) -> Result<(), &'static str> {
        self.event["phase"] = json!("report");
        self.event["findings"] = json!(findings);
        match self.invoke().await?["action"].as_str() {
            Some("continue") => Ok(()),
            Some("stop") => Err(STOP),
            _ => Err(FAILURE),
        }
    }

    async fn invoke(&self) -> Result<Value, &'static str> {
        if !Path::new(self.executable).is_absolute() {
            return Err(FAILURE);
        }
        tokio::time::timeout(hook_timeout(self.env)?, async {
            let mut child = Command::new(self.executable)
                .arg("review-guard")
                .envs(self.env)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|_| FAILURE)?;
            let mut stdin = child.stdin.take().ok_or(FAILURE)?;
            stdin
                .write_all(self.event.to_string().as_bytes())
                .await
                .map_err(|_| FAILURE)?;
            drop(stdin);
            let out = child.wait_with_output().await.map_err(|_| FAILURE)?;
            if !out.status.success() {
                return Err(FAILURE);
            }
            let response: Value = serde_json::from_slice(&out.stdout).map_err(|_| FAILURE)?;
            if response["action"] != "skip" && response["attempt_id"] != self.event["attempt_id"] {
                return Err(FAILURE);
            }
            Ok(response)
        })
        .await
        .map_err(|_| FAILURE)?
    }
}

// The originating system owns this stop. A second local gate (or a generic
// failure hook that closes a different active attempt) would duplicate it.
pub(super) fn stop(
    db: &CockpitDb,
    sink: &dyn WorkflowEventSink,
    run_id: &str,
    step: &str,
    reason: &str,
) {
    let _ = db.fail_workflow_skill(step, None, reason);
    if let Ok(Some(run)) = db.abort_workflow_run_in_db(run_id, Some(reason)) {
        sink.on_workflow_event(WorkflowEvent::RunUpdated { run });
    }
}
