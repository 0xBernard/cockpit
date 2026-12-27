use super::*;
use crate::webhooks::{NotificationEvent, NotificationKind, NotificationSeverity};
use cockpit_core::{
    config::ToolLimitPolicy,
    delegation::{DelegationKind, DelegationStatus, NewDelegation},
    permissions::PermissionProfile,
    store::knowledge::{Role, RoleWorkspaceAccess},
    team::{Job, Worker},
    timeouts::TimeoutSource,
};
use serde_json::Value;
type Outcome<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

pub(super) struct Assignment {
    state: Arc<DaemonState>,
    driver: String,
    run: String,
    name: String,
    reservation_id: Option<String>,
    active: bool,
    verifier: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_delegation_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub delegation_depth: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_profile: Option<PermissionProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_limits: Option<ToolLimitPolicy>,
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
            let outcome = state
                .db
                .begin_assignment_with_budget(
                    &driver,
                    &w.run,
                    &self.job.name,
                    &payload,
                    wake,
                    self.milestone_id.as_deref(),
                    self.parent_delegation_id.as_deref(),
                    0,
                    0.0,
                )
                .map_err(err)?;
            if let Some(warning) = outcome.warning {
                state.sink.emit_notification(
                    NotificationEvent::new(
                        NotificationKind::BudgetWarning,
                        NotificationSeverity::Warning,
                        "Milestone budget warning",
                        warning,
                    )
                    .with_context(
                        Some(driver.clone()),
                        self.parent_delegation_id.clone(),
                        self.milestone_id.clone(),
                    ),
                );
            }
            if !outcome.allowed {
                if let Some(reason) = outcome.blocked_reason {
                    if reason.to_ascii_lowercase().contains("budget")
                        || reason.to_ascii_lowercase().contains("exhausted")
                    {
                        state.sink.emit_notification(
                            NotificationEvent::new(
                                NotificationKind::BudgetExhausted,
                                NotificationSeverity::Error,
                                "Milestone budget exhausted",
                                reason.clone(),
                            )
                            .with_context(
                                Some(driver.clone()),
                                self.parent_delegation_id.clone(),
                                self.milestone_id.clone(),
                            ),
                        );
                    }
                    return Err(reason);
                }
                return Err("Budget consumed or assignment unavailable".into());
            }
            Some(Assignment {
                state: state.clone(),
                driver: driver.clone(),
                run: w.run.clone(),
                name: self.job.name.clone(),
                reservation_id: outcome.reservation_id,
                active: true,
                verifier: !self.job.checks.is_empty(),
            })
        } else {
            None
        };
        let is_verifier = !self.job.checks.is_empty();
        let is_coord_plan = self.job.name == "coordinator_plan";
        let is_coord_synth = self.job.name == "coordinator_synthesis";
        let timeout_source = if is_verifier {
            TimeoutSource::SwarmVerifier
        } else if is_coord_plan || is_coord_synth {
            TimeoutSource::SwarmPlanning
        } else if self.worker.is_some() {
            TimeoutSource::SwarmWorker
        } else {
            TimeoutSource::BoardConsultation
        };
        let stage = if is_verifier {
            if self.job.task.contains("Recheck corrections") {
                "recheck"
            } else {
                "review"
            }
        } else if is_coord_plan {
            "planning"
        } else if is_coord_synth {
            "synthesis"
        } else if self.worker.is_some() {
            if self.job.task.contains("Correct confirmed issues") {
                "correction"
            } else {
                "implementation"
            }
        } else {
            "consultation"
        };
        let is_retry = matches!(stage, "recheck" | "correction");
        let independent_verifier = self
            .worker
            .as_ref()
            .is_some_and(|w| w.independent_review && is_verifier);
        let workspace_access = self.worker.as_ref().map(|w| {
            if w.root.is_none() {
                RoleWorkspaceAccess::None
            } else if w.readonly {
                RoleWorkspaceAccess::ReadOnly
            } else {
                RoleWorkspaceAccess::WorkspaceWrite
            }
        });
        let workspace_root = self
            .worker
            .as_ref()
            .and_then(|w| w.root.as_ref().map(|p| p.display().to_string()));
        let role_perm = self
            .role
            .as_ref()
            .and_then(|r| r.permission_profile.clone());

        let ctx = ConsultInvocationContext {
            parent_profile: self.parent_profile,
            parent_delegation_id: self.parent_delegation_id,
            delegation_depth: self.delegation_depth,
            timeout_source: Some(timeout_source),
            stage: Some(stage.into()),
            is_retry,
            force_no_continuation: self.worker.is_some(),
        };

        let call_tool_limits = self
            .worker
            .as_ref()
            .and_then(|w| w.tool_limits)
            .or(self.tool_limits);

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
                workspace_access,
                workspace_root,
                permission_profile: role_perm,
                fresh_context: independent_verifier,
                exclude_implementer_conclusions: independent_verifier,
                timeouts: None,
                tool_limits: call_tool_limits,
                milestone_id: self.milestone_id,
                delegation_id: None,
            };
            adviser_reply(
                consult_inner(state, body, self.role.as_ref(), self.worker, None, ctx),
                guard,
            )
            .await
        })
    }
}
impl Assignment {
    pub(super) fn finish(&mut self, data: &Value, ok: bool) -> Outcome<()> {
        let tool_limit_reached = data["tool_limit_reached"].as_bool() == Some(true)
            || matches!(
                data["stop_reason"].as_str(),
                Some("tool_round_limit" | "tool_round_limit_synthesized")
            );
        let failure = data["failure"]
            .as_str()
            .or_else(|| data["error"]["message"].as_str());
        let text = failure.unwrap_or_default().to_lowercase();
        let status = if tool_limit_reached
            || text.contains("tool_round_limit")
            || text.contains("tool call limit")
        {
            "failed"
        } else if [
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
        let input_tokens = actual["input_tokens"].as_u64();
        let output_tokens = actual["output_tokens"].as_u64();
        let used = input_tokens
            .unwrap_or(0)
            .saturating_add(output_tokens.unwrap_or(0));
        let usage_available = input_tokens.is_some() || output_tokens.is_some();
        let actual_cost = actual["estimated_cost_usd"].as_f64();
        let evidence = if self.verifier && status == "done" {
            data["answer"].as_str().and_then(coverage_counts)
        } else {
            None
        };
        self.state
            .db
            .end_assignment_with_evidence(
                &self.driver,
                &self.run,
                &self.name,
                status,
                used,
                self.reservation_id.as_deref(),
                actual_cost,
                usage_available,
                evidence.as_ref(),
            )
            .map_err(err)?;
        self.active = false;
        Ok(())
    }
}
impl Drop for Assignment {
    fn drop(&mut self) {
        if self.active {
            let _ = self.state.db.end_assignment_with_budget(
                &self.driver,
                &self.run,
                &self.name,
                "interrupted",
                0,
                self.reservation_id.as_deref(),
                None,
                false,
            );
        }
    }
}
// Parse only explicit coverage. A successful call says nothing about how
// many files were inspected or whether all of them were readable.
fn coverage_counts(reply: &str) -> Option<cockpit_core::store::AssignmentEvidence> {
    #[derive(Deserialize)]
    struct Report {
        coverage: cockpit_core::team::VerificationCoverage,
    }
    let data = reply
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let coverage = serde_json::from_str::<Report>(data).ok()?.coverage;
    Some(cockpit_core::store::AssignmentEvidence {
        inspected: coverage.inspected_files.len(),
        omitted: coverage.omitted_files.len(),
        complete: Some(coverage.complete && coverage.omitted_files.is_empty()),
    })
}

pub(super) async fn assignments(
    State(state): State<Arc<DaemonState>>,
    Path(id): Path<String>,
) -> Response {
    let session = id.clone();
    match tokio::task::spawn_blocking(move || state.db.assignment_summaries(&session)).await {
        Ok(Ok(Some(rows))) => Json(json!({"session_id":id, "assignments":rows})).into_response(),
        Ok(Ok(None)) => error_response(StatusCode::NOT_FOUND, "not_found", "Session missing."),
        _ => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "Cannot load assignments.",
        ),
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
        Action::Progress => {
            let raw = db.progress(&id).map_err(err)?;
            return Ok(augment_board_or_progress(&state, &id, raw));
        }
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
            let milestone_id = turn.milestone_id.clone();
            let child = db
                .branch(&id, workers, tokens)
                .map_err(|_| "Use an idle source session outside an isolated checkout")?;
            let bg_del = db
                .create_delegation(NewDelegation {
                    id: None,
                    milestone_id: milestone_id.clone(),
                    parent_session_id: Some(id.clone()),
                    parent_delegation_id: None,
                    child_session_id: Some(child.clone()),
                    kind: DelegationKind::Swarm,
                    role_name: Some("background_swarm".into()),
                    stage: Some("swarm".into()),
                    depth: 0,
                    status: DelegationStatus::Running,
                })
                .ok();
            if let Some(ref del) = bg_del {
                state.sink.emit_delegation("created", del.clone());
            }
            let r = send_turn_with_parent_delegation(
                state.clone(),
                child.clone(),
                turn,
                bg_del.as_ref().map(|d| d.id.clone()),
            )
            .await;
            if !r.status().is_success() {
                if let Some(del) = bg_del {
                    if let Ok(Some(updated)) = db.update_delegation_status(
                        &del.id,
                        cockpit_core::delegation::DelegationCompletion {
                            status: DelegationStatus::Failed,
                            error_message: Some("Background swarm failed to start".into()),
                            ..Default::default()
                        },
                    ) {
                        state.sink.emit_delegation("failed", updated);
                    }
                }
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
