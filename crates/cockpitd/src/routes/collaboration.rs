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
impl Assignment {
    pub(super) fn start(
        team: &DriverTeam,
        j: &Job,
        provider: &str,
        model: &str,
        role: Option<&Role>,
        wake: bool,
    ) -> Outcome<Self> {
        let w = j.worker.as_ref().ok_or("Worker context required")?;
        let payload = json!({"job":j,"worker":w,"provider":provider,"model":model,"role":role});
        if !team
            .state
            .db
            .begin_assignment(&team.driver, &w.run, &j.name, &payload.to_string(), wake)
            .map_err(err)?
        {
            return Err("Budget consumed or assignment unavailable".into());
        }
        Ok(Self {
            state: team.state.clone(),
            driver: team.driver.clone(),
            run: w.run.clone(),
            name: j.name.clone(),
            active: true,
        })
    }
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
            #[derive(Deserialize)]
            struct Saved {
                job: Job,
                worker: Worker,
                provider: String,
                model: String,
                role: Option<Role>,
            }
            let mut s: Saved = serde_json::from_str(&raw).map_err(err)?;
            s.job.task = instruction.clone();
            s.job.worker = Some(s.worker.clone());
            let team = DriverTeam {
                acp: false,
                state: state.clone(),
                driver: id.clone(),
                roles: vec![],
                primary: (s.provider.clone(), s.model.clone()),
            };
            let guard = Some(Assignment::start(
                &team,
                &s.job,
                &s.provider,
                &s.model,
                s.role.as_ref(),
                true,
            )?);
            tokio::spawn(async move {
                let mut guard = guard;
                let future = consult_inner(
                    state,
                    ConsultBody {
                        driver_id: Some(id),
                        thread: None,
                        agent: Some(format!("@{name}")),
                        session_policy: Default::default(),
                        preview: false,
                        reply_only: true,
                        provider_id: s.provider,
                        model_id: s.model,
                        user_text: instruction,
                    },
                    s.role.as_ref(),
                    Some(s.worker),
                    None,
                );
                let response = tokio::select! {r=future=>r,_=stopped(&guard)=>return};
                let ok = response.status().is_success();
                if let Ok(bytes) = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024).await
                {
                    if let Ok(data) = serde_json::from_slice(&bytes) {
                        let _ = guard.as_mut().unwrap().finish(&data, ok);
                    }
                }
            });
        }
    }
    Ok(json!({}))
}
