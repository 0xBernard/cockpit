use super::*;
use cockpit_core::{
    store::knowledge::Role,
    team::{Job, Worker},
};
use serde_json::Value;
type Outcome<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub(super) struct Assignment {
    state: Arc<DaemonState>,
    driver: String,
    run: String,
    name: String,
    active: bool,
}
// This is also the on-disk payload for resuming one assignment. Job.worker
// is skipped by serde and must travel separately in both directions.
#[derive(Deserialize, Serialize)]
pub(super) struct Call {
    pub job: Job,
    pub worker: Option<Worker>,
    pub provider: String,
    pub model: String,
    pub role: Option<Role>,
}

impl Call {
    // Claim synchronously so a rejected wake never looks like a successful launch.
    pub(super) fn prepare(
        self,
        state: Arc<DaemonState>,
        driver: String,
        wake: bool,
    ) -> Outcome<impl std::future::Future<Output = Outcome<String>>> {
        let guard = if let Some(w) = &self.worker {
            let payload = serde_json::to_string(&self).map_err(err)?;
            if !state
                .db
                .begin_assignment(&driver, &w.run, &self.job.name, &payload, wake)
                .map_err(err)?
            {
                return Err("Budget consumed or assignment unavailable".into());
            }
            Some(Assignment {
                state: state.clone(),
                driver: driver.clone(),
                run: w.run.clone(),
                name: self.job.name.clone(),
                active: true,
            })
        } else {
            None
        };
        Ok(async move {
            let body = ConsultBody {
                driver_id: Some(driver),
                thread: None,
                agent: Some(if self.worker.is_some() {
                    format!("@{}", self.job.name)
                } else {
                    self.job.role
                }),
                session_policy: Default::default(),
                preview: false,
                reply_only: true,
                provider_id: self.provider,
                model_id: self.model,
                user_text: self.job.task,
            };
            adviser_reply(
                consult_inner(state, body, self.role.as_ref(), self.worker, None),
                guard,
            )
            .await
        })
    }
}
impl Assignment {
    pub(super) fn finish(&mut self, data: &Value, ok: bool) -> Outcome<()> {
        let failure = data["failure"]
            .as_str()
            .or_else(|| data["error"]["message"].as_str());
        let text = failure.unwrap_or_default().to_lowercase();
        let status = if [
            "quota",
            "rate limit",
            "rate_limit",
            "429",
            "usage limit",
            "too many requests",
            "insufficient_quota",
        ]
        .iter()
        .any(|s| text.contains(s))
        {
            "paused"
        } else if ok && failure.is_none() {
            "done"
        } else {
            "failed"
        };
        let actual = &data["actual"];
        let used = actual["input_tokens"]
            .as_u64()
            .unwrap_or(0)
            .saturating_add(actual["output_tokens"].as_u64().unwrap_or(0));
        self.state
            .db
            .end_assignment(&self.driver, &self.run, &self.name, status, used)
            .map_err(err)?;
        self.active = false;
        Ok(())
    }
}
impl Drop for Assignment {
    fn drop(&mut self) {
        if self.active {
            let _ =
                self.state
                    .db
                    .end_assignment(&self.driver, &self.run, &self.name, "interrupted", 0);
        }
    }
}
pub(super) async fn stopped(g: &Option<Assignment>) {
    if let Some(g) = g {
        loop {
            tokio::time::sleep(Duration::from_millis(350)).await;
            if !matches!(g.state.db.assignment(&g.driver,&g.run,&g.name),Ok((s,_)) if s=="running")
            {
                return;
            }
        }
    }
    std::future::pending::<()>().await
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum Action {
    Progress,
    Branch,
    Background {
        turn: SendTurnBody,
        workers: u32,
        tokens: u32,
    },
    Preset {
        name: String,
        save: bool,
    },
    Review {
        call: String,
        approval: Option<String>,
        undo: Option<String>,
    },
    Stop {
        run: String,
        name: String,
    },
    Wake {
        run: String,
        name: String,
        instruction: String,
    },
}
pub(super) async fn handle(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
    Json(action): Json<Action>,
) -> Response {
    local_response(execute(state, id, action).await)
}
async fn execute(state: Arc<DaemonState>, id: String, action: Action) -> Outcome<Value> {
    let db = &state.db;
    let meta = db
        .get_session_meta(&id)
        .map_err(err)?
        .ok_or("Session missing")?;
    match action {
        Action::Progress => return db.progress(&id).map_err(err),
        Action::Branch => {
            return Ok(
                json!({"id":db.branch(&id,16,0).map_err(|_|"Branch an idle session outside an isolated checkout")?}),
            )
        }
        Action::Background {
            turn,
            workers,
            tokens,
        } => {
            if !(2..=16).contains(&workers)
                || tokens == 0
                || cockpit_core::team::command(&turn.user_text).is_none()
            {
                return Err("Invalid swarm task or limits".into());
            }
            let child = db
                .branch(&id, workers, tokens)
                .map_err(|_| "Use an idle source session outside an isolated checkout")?;
            let r = send_turn(State(state.clone()), Path(child.clone()), Json(turn)).await;
            if !r.status().is_success() {
                let b = axum::body::to_bytes(r.into_body(), 65536)
                    .await
                    .map_err(err)?;
                return Err(format!(
                    "Branch {child} could not start. {}",
                    String::from_utf8_lossy(&b)
                ));
            }
            return Ok(json!({"id":child}));
        }
        Action::Preset { name, save } => {
            if name.trim().is_empty() || name.len() > 80 {
                return Err("Invalid preset name".into());
            }
            db.team_preset(&id, &name, save).map_err(err)?;
        }
        Action::Review {
            call,
            approval,
            undo,
        } => {
            let ws = db
                .get_workspace(meta.workspace_id.as_deref().ok_or("Workspace required")?)
                .map_err(err)?
                .ok_or("Workspace missing")?;
            let root = meta.worktree_path.unwrap_or(ws.root_path);
            let args = db.checkout(&id, &call).map_err(err)?;
            return tokio::task::spawn_blocking(move || {
                let field = |k: &str| args[k].as_str().ok_or("Missing checkout data");
                cockpit_core::review::review(
                    std::path::Path::new(&root),
                    std::path::Path::new(field("worktree")?),
                    field("branch")?,
                    field("base_commit")?,
                    approval.as_deref(),
                    undo.as_deref(),
                )
            })
            .await
            .map_err(err)?;
        }
        Action::Stop { run, name } => {
            db.end_assignment(&id, &run, &name, "stopping", 0)
                .map_err(err)?;
        }
        Action::Wake {
            run,
            name,
            instruction,
        } => {
            if instruction.trim().is_empty() || instruction.len() > 8000 {
                return Err("Provide a short new instruction".into());
            }
            let (_, raw) = db.assignment(&id, &run, &name).map_err(err)?;
            let mut call: Call = serde_json::from_str(&raw).map_err(err)?;
            if call.job.name != name || call.worker.as_ref().map(|w| &w.run) != Some(&run) {
                return Err("Saved assignment does not match this worker".into());
            }
            call.job.task = instruction;
            tokio::spawn(call.prepare(state, id, true)?);
        }
    }
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_assignment_roundtrips_the_worker_outside_job() {
        let payload = json!({
            "job":{"role":"@driver","name":"writer","task":"write","checks":[]},
            "worker":{"run":"r","root":null,"readonly":false,"board":"[]"},
            "provider":"fixture","model":"mock","role":null
        });
        let call: Call = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(serde_json::to_value(&call).unwrap(), payload);
        let mut worker = call.worker.unwrap();
        for (root, readonly, required) in [
            (None, false, "No project access"),
            (Some("project"), true, "Never edit"),
            (Some("tree"), false, "manual review"),
        ] {
            worker.root = root.map(PathBuf::from);
            worker.readonly = readonly;
            let text = worker_context("@writer", &worker);
            assert!(text.contains(required) && text.contains("No delegation"));
            assert!(text.ends_with("[]\n\n"));
        }
    }

    #[tokio::test]
    async fn failed_consult_never_returns_partial_text_as_success() {
        let reply = async { Json(json!({"answer":"partial","failure":"quota"})).into_response() };
        assert_eq!(adviser_reply(reply, None).await.unwrap_err(), "quota");
    }
}
