//! Rehearse a stack with the real workflow driver, Git and SQLite, no providers.
//! A controllable clock makes sleep and missed starts deterministic.
use super::{Controller, Item, Mode, Request, Run, Submission};
use crate::{
    config::Config,
    store::{new_id, WorkflowRunRecord},
    workflow::GateDecision,
    BackendRegistry, CockpitDb, PipelineRunner, TurnExecutor,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc, RwLock,
    },
    time::{Duration, Instant},
};

const NOW: u64 = 2_000_000_000;

fn git_output(dir: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir).env_clear();
    for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let out = cmd
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

// Commands are trusted fixture definitions. Neither a goal nor a caller can
// override them. The "hold" signal pauses a real child at a known point.
#[cfg(not(windows))]
const SCRIPT: &str = r#"
case "$COCKPIT_USER_GOAL" in
  fail) exit 7 ;;
  empty) exit 0 ;;
  outside) echo unwanted > other; exit 0 ;;
  hold)
    echo waiting > "$COCKPIT_OUT/ready"
    while [ ! -f "$COCKPIT_OUT/go" ]; do sleep 0.05; done ;;
esac
printf '%s\n' "$COCKPIT_USER_GOAL" >> page
"#;
#[cfg(windows)]
const SCRIPT: &str = r#"if "%COCKPIT_USER_GOAL%"=="fail" (exit /b 7) else if "%COCKPIT_USER_GOAL%"=="empty" (exit /b 0) else if "%COCKPIT_USER_GOAL%"=="outside" (echo unwanted>other) else (echo %COCKPIT_USER_GOAL%>>page)"#;

fn workflow(command: &str) -> String {
    format!(
        r#"
id = "render"
title = "Render note"

[[steps]]
kind = "script"
id = "write"
title = "Write goal"
command = {}
timeout_secs = 20
"#,
        serde_json::to_string(command).unwrap()
    )
}

fn runner(root: &Path, db: Arc<CockpitDb>) -> Arc<PipelineRunner> {
    Arc::new(PipelineRunner::new(
        db.clone(),
        Arc::new(TurnExecutor::new(db)),
        Arc::new(RwLock::new(Config::default())),
        Arc::new(RwLock::new(BackendRegistry::new())),
        root.into(),
        Some(root.join("workflows")),
    ))
}

struct Fixture {
    root: PathBuf,
    now: Arc<AtomicU64>,
    db: Arc<CockpitDb>,
    workflows: Arc<PipelineRunner>,
    controller: Arc<Controller>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("cockpit-rehearsal-{}", new_id()));
        fs::create_dir_all(root.join("workflows")).unwrap();
        fs::write(root.join("workflows/render.toml"), workflow(SCRIPT)).unwrap();
        let db = Arc::new(CockpitDb::open(root.join("data/state.db")).unwrap());
        let workflows = runner(&root, db.clone());
        let now = Arc::new(AtomicU64::new(NOW));
        let clock = now.clone();
        let controller = Controller::for_test(
            db.clone(),
            workflows.clone(),
            Arc::new(move || clock.load(SeqCst)),
        );
        Self {
            root,
            now,
            db,
            workflows,
            controller,
        }
    }

    fn request(&self, project: &str, goals: &[&str]) -> Request {
        let dir = self.root.join(project);
        fs::create_dir(&dir).unwrap();
        git_output(&dir, &["init", "-q"]);
        fs::write(dir.join("page"), "base\n").unwrap();
        git_output(&dir, &["add", "page"]);
        git_output(&dir, &["commit", "-qm", "base"]);
        let workspace = self
            .db
            .upsert_workspace(project, dir.to_str().unwrap(), None, None)
            .unwrap();
        Request {
            workspace_id: workspace.id,
            workflow_id: "render".into(),
            workflow_scope: "global".into(),
            items: goals
                .iter()
                .enumerate()
                .map(|(n, goal)| Item {
                    title: format!("Item {n}"),
                    steps: vec![(*goal).into()],
                })
                .collect(),
            branch_prefix: "local".into(),
            allowed: vec!["page".into()],
            timeout_minutes: 30,
            ..Default::default()
        }
    }

    fn submission(&self, request: Request) -> Submission {
        let p = self.controller.preview(request).unwrap();
        assert!(p.readiness.is_none(), "{:?}", p.readiness);
        Submission {
            request: p.request,
            digest: p.digest,
            key: new_id(),
        }
    }

    fn start(&self, request: Request) -> String {
        self.controller.start(self.submission(request)).unwrap().id
    }

    fn children(&self) -> Vec<WorkflowRunRecord> {
        self.db.list_workflow_runs().unwrap()
    }

    async fn until(&self, id: &str, done: impl Fn(&Run) -> bool) -> Run {
        let until = Instant::now() + Duration::from_secs(12);
        loop {
            self.controller.tick().unwrap();
            let run = self.controller.get(id).unwrap();
            if done(&run) {
                return run;
            }
            assert!(
                matches!(run.status.as_str(), "running" | "queued" | "scheduled")
                    && Instant::now() < until,
                "Unexpected or stalled result: {run:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait(&self, id: &str, status: &str) -> Run {
        self.until(id, |r| r.status == status).await
    }

    fn child(&self, run: &Run, index: usize) -> Option<WorkflowRunRecord> {
        self.db
            .get_workflow_run(run.items[index].workflow_run_id.as_deref()?)
            .unwrap()
    }

    async fn gate(&self, id: &str, index: usize) -> WorkflowRunRecord {
        let parked = self
            .until(id, |run| {
                self.child(run, index)
                    .is_some_and(|child| child.status == "awaiting_decision")
            })
            .await;
        self.child(&parked, index).unwrap()
    }

    /// Snapshot both journals as they would be after a crash. Stop the live
    /// worker before taking over the worktree with a fresh controller.
    async fn restart(&self, id: &str, interrupted: usize) -> Arc<Controller> {
        let copy = self.root.join("crash.db");
        rusqlite::Connection::open(self.root.join("data/state.db"))
            .unwrap()
            .execute("VACUUM INTO ?1", [copy.to_str().unwrap()])
            .unwrap();
        self.controller.action(id, "stop").unwrap();
        self.wait(id, "stopped").await;
        let db = Arc::new(CockpitDb::open(copy).unwrap());
        let workflows = runner(&self.root, db.clone());
        assert_eq!(db.recover_interrupted_workflow_runs().unwrap(), interrupted);
        workflows.recover_writer_reservations().unwrap();
        let clock = self.now.clone();
        let recovered = Controller::for_test(db, workflows, Arc::new(move || clock.load(SeqCst)));
        recovered.recover().unwrap();
        recovered
    }

    #[cfg(not(windows))]
    async fn held(&self, id: &str) -> PathBuf {
        let marker = |r: &Run| {
            self.child(r, 0)?
                .steps
                .first()?
                .artifact_dir
                .as_ref()
                .map(PathBuf::from)
        };
        let run = self
            .until(id, |r| marker(r).is_some_and(|p| p.join("ready").exists()))
            .await;
        marker(&run).unwrap().join("go")
    }
}

fn scheduled(request: Request) -> Request {
    Request {
        start_at: Some(NOW + 60),
        last_start: Some(NOW + 120),
        stop_at: Some(NOW + 1800),
        ..request
    }
}

#[tokio::test]
async fn missed_window_cannot_roll_over_or_replay_after_a_clock_change() {
    let f = Fixture::new();
    let id = f.start(scheduled(f.request("repo", &["draft"])));
    f.controller.tick().unwrap();
    assert_eq!(f.controller.get(&id).unwrap().status, "scheduled");
    f.now.store(NOW + 121, SeqCst);
    f.wait(&id, "missed").await;
    f.now.store(NOW + 61, SeqCst);
    f.controller.tick().unwrap();
    assert_eq!(f.controller.get(&id).unwrap().status, "missed");
    assert!(f.children().is_empty());
}

#[tokio::test]
async fn one_shot_fires_once_after_wake_and_recovery() {
    let f = Fixture::new();
    let id = f.start(scheduled(f.request("repo", &["draft"])));
    f.controller.tick().unwrap();
    assert!(f.children().is_empty());
    f.now.store(NOW + 65, SeqCst);
    let run = f.wait(&id, "completed").await;
    f.controller.recover().unwrap();
    f.controller.tick().unwrap();
    assert_eq!(f.children().len(), 1);
    assert_eq!(f.child(&run, 0).unwrap().status, "completed");
    let saved = format!("{}:page", run.items[0].head.as_deref().unwrap());
    let page = git_output(&f.root.join("repo"), &["show", &saved]);
    assert_eq!(page.lines().collect::<Vec<_>>(), ["base", "draft"]);
    assert_eq!(run.items[0].completed, 1);
    assert_eq!(run.items[0].status, "verified");
}

#[tokio::test]
async fn script_escalation_aborted_by_operator_only_blocks_dependent_items() {
    for mode in [Mode::Linked, Mode::Independent] {
        let f = Fixture::new();
        let mut request = f.request("repo", &["first", "fail", "later"]);
        request.mode = mode;
        let id = f.start(request);
        let failed = f.gate(&id, 1).await;
        assert!(failed.steps.iter().any(|s| s.is_escalation));
        assert_eq!(f.children().len(), 2);
        f.workflows.abort_run(&failed.id, None).unwrap();
        let run = f.wait(&id, "blocked").await;
        assert_eq!(run.items[0].status, "verified");
        assert_eq!(run.items[1].status, "blocked");
        assert!(run.items[1].head.is_none());
        if mode == Mode::Linked {
            assert_eq!(run.items[2].status, "waiting");
            assert!(run.items[2].workflow_run_id.is_none());
            assert_eq!(f.children().len(), 2);
        } else {
            assert_eq!(run.items[2].status, "verified");
            assert_eq!(run.items[2].base, run.items[0].base);
            assert_eq!(f.children().len(), 3);
        }
        assert_eq!(
            git_output(&f.root.join("repo"), &["status", "--porcelain"]),
            ""
        );
    }
}

#[tokio::test]
async fn approving_a_failed_check_does_not_publish_its_edits_or_start_the_next_plan() {
    let f = Fixture::new();
    // The ordinary runner validates gate ownership against the wall clock.
    f.now.store(crate::store::now_unix_secs(), SeqCst);
    fs::write(
        f.root.join("workflows/render.toml"),
        workflow(SCRIPT)
            + r#"
[[steps]]
kind = "check"
id = "verify"
title = "Check edits"
command = "exit 7"
max_auto_fix_attempts = 0
"#,
    )
    .unwrap();
    let id = f.start(f.request("repo", &["draft", "later"]));
    let failed = f.gate(&id, 0).await;
    let gate = failed.steps.last().unwrap();
    assert!(gate.is_escalation);
    assert_eq!(gate.check_exit_code, Some(7));
    let child = f
        .workflows
        .decide_gate(&failed.id, GateDecision::Approve { note: None })
        .unwrap();
    assert_eq!(child.status, "completed");
    let stack = f.wait(&id, "blocked").await;
    assert_eq!(stack.items[0].checks_total, 1);
    assert_eq!(stack.items[0].checks_passed, 0);
    assert!(stack.items[0].head.is_none());
    assert!(stack.items[1].workflow_run_id.is_none());
    assert_eq!(
        git_output(&f.root.join("repo"), &["branch", "--list", "local/*"]),
        ""
    );
    assert_eq!(f.children().len(), 1);
}

#[tokio::test]
async fn empty_or_out_of_scope_changes_never_publish_the_branch() {
    for goal in ["empty", "outside"] {
        let f = Fixture::new();
        let id = f.start(f.request("repo", &[goal, "later"]));
        let run = f.wait(&id, "blocked").await;
        assert_eq!(f.children().len(), 1);
        assert_eq!(f.child(&run, 0).unwrap().status, "completed");
        assert!(run.items[0].head.is_none());
        assert!(run.items[1].workflow_run_id.is_none());
        let repo = f.root.join("repo");
        assert_eq!(git_output(&repo, &["branch", "--list", "local/*"]), "");
        assert_eq!(git_output(&repo, &["status", "--porcelain"]), "");
    }
}

#[tokio::test]
async fn a_changed_workflow_invalidates_both_preview_and_scheduled_start() {
    let f = Fixture::new();
    let req = f.request("repo", &["draft"]);
    let old = f.submission(req.clone());
    let id = f.start(scheduled(req));
    fs::write(
        f.root.join("workflows/render.toml"),
        workflow("echo changed >> page"),
    )
    .unwrap();
    assert!(f.controller.start(old).is_err());
    f.now.store(NOW + 62, SeqCst);
    f.wait(&id, "blocked").await;
    assert!(f.children().is_empty());
}

#[tokio::test]
async fn read_only_does_not_accept_a_workflow_with_scripts() {
    let f = Fixture::new();
    let mut request = f.request("repo", &["draft"]);
    request.mode = Mode::ReadOnly;
    request.allowed.clear();
    if let Ok(p) = f.controller.preview(request) {
        assert!(p.readiness.is_some());
    }
    assert!(f.children().is_empty());
}

#[cfg(not(windows))]
#[tokio::test]
async fn pause_finishes_the_running_item_and_resumes_at_its_verified_tip() {
    let f = Fixture::new();
    let id = f.start(f.request("repo", &["hold", "next"]));
    let release = f.held(&id).await;
    f.controller.action(&id, "pause").unwrap();
    fs::write(release, "go").unwrap();
    let paused = f.wait(&id, "paused").await;
    assert_eq!(paused.items[0].status, "verified");
    assert_eq!(paused.items[1].status, "waiting");
    assert_eq!(f.children().len(), 1);
    f.controller.action(&id, "resume").unwrap();
    let run = f.wait(&id, "completed").await;
    assert_eq!(run.items[1].base, paused.items[0].head);
    assert_eq!(
        run.items[0].workflow_run_id,
        paused.items[0].workflow_run_id
    );
    assert_eq!(f.children().len(), 2);
}

#[cfg(not(windows))]
#[tokio::test]
async fn pause_between_items_rechecks_the_next_start_window() {
    let f = Fixture::new();
    let id = f.start(scheduled(f.request("repo", &["hold", "next"])));
    f.now.store(NOW + 60, SeqCst);
    let release = f.held(&id).await;
    f.controller.action(&id, "pause").unwrap();
    fs::write(release, "go").unwrap();
    let paused = f.wait(&id, "paused").await;
    f.now.store(NOW + 121, SeqCst);
    f.controller.action(&id, "resume").unwrap();
    let missed = f.wait(&id, "missed").await;
    assert_eq!(missed.items[0].head, paused.items[0].head);
    assert!(missed.items[1].head.is_none());
    assert_eq!(f.children().len(), 1);
}

#[cfg(not(windows))]
#[tokio::test]
async fn distinct_detached_worktrees_from_one_workspace_run_and_publish_independently() {
    let f = Fixture::new();
    let mut req = f.request("repo", &["hold"]);
    let first = f.start(req.clone());
    let release_first = f.held(&first).await;
    req.branch_prefix = "independent".into();
    let second = f.start(req);
    let release_second = f.held(&second).await;
    let checkout = |id: &str| {
        f.child(&f.controller.get(id).unwrap(), 0)
            .unwrap()
            .worktree_path
            .unwrap()
    };
    assert_ne!(checkout(&first), checkout(&second));
    assert_eq!(f.db.local_compute_in_use().unwrap(), 2);
    fs::write(release_second, "go").unwrap();
    let b = f.wait(&second, "completed").await;
    assert_eq!(f.controller.get(&first).unwrap().status, "running");
    fs::write(release_first, "go").unwrap();
    let a = f.wait(&first, "completed").await;
    assert_ne!(a.items[0].branch, b.items[0].branch);
    for run in [a, b] {
        let item = &run.items[0];
        assert_eq!(
            git_output(
                &f.root.join("repo"),
                &["rev-parse", item.branch.as_deref().unwrap()]
            ),
            item.head.as_deref().unwrap()
        );
    }
    assert_eq!(
        fs::read_to_string(f.root.join("repo/page")).unwrap(),
        "base\n"
    );
}

#[cfg(not(windows))]
#[tokio::test]
async fn two_projects_can_run_but_competing_writers_wait_and_stop_cancels_the_child() {
    let f = Fixture::new();
    let req = f.request("a", &["hold"]);
    let a = f.start(req.clone());
    f.held(&a).await;
    // A fresh request key does not give a second writer the same output branch.
    let competing = f.start(req);
    let b = f.start(f.request("b", &["hold"]));
    let release = f.held(&b).await;
    assert_eq!(f.controller.get(&competing).unwrap().status, "queued");
    assert_eq!(f.children().len(), 2);
    f.controller.action(&competing, "stop").unwrap();
    f.controller.action(&a, "stop").unwrap();
    let stopped = f.wait(&a, "stopped").await;
    assert_eq!(f.child(&stopped, 0).unwrap().status, "aborted");
    assert!(stopped.items[0].head.is_none());
    assert!(f.controller.action(&a, "resume").is_err());
    fs::write(release, "go").unwrap();
    f.wait(&b, "completed").await;
}

#[cfg(not(windows))]
#[tokio::test]
async fn restart_with_an_interrupted_child_never_replays_the_workflow() {
    let f = Fixture::new();
    let id = f.start(f.request("repo", &["hold"]));
    f.held(&id).await;
    let recovered = f.restart(&id, 1).await;
    recovered.tick().unwrap();
    let parent = recovered.get(&id).unwrap();
    assert_eq!(parent.status, "uncertain");
    assert!(recovered.action(&id, "resume").is_err());
    let child_id = parent.items[0].workflow_run_id.as_deref().unwrap();
    assert!(recovered.workflows.resume_run(child_id, true).is_err());
    assert_eq!(recovered.db.list_workflow_runs().unwrap().len(), 1);
}

#[tokio::test]
async fn stopping_or_expiring_a_recovered_stack_closes_its_gate_before_redispatch() {
    for expire in [false, true] {
        let f = Fixture::new();
        f.now.store(crate::store::now_unix_secs(), SeqCst);
        fs::write(
            f.root.join("workflows/render.toml"),
            workflow(SCRIPT)
                + r#"
[[steps]]
kind = "gate"
id = "accept"
title = "Accept edits"
"#,
        )
        .unwrap();
        let id = f.start(f.request("repo", &["draft", "next"]));
        let child = f.gate(&id, 0).await;
        let gate = child.steps.last().unwrap();
        let recovered = f.restart(&id, 0).await;
        let parent = recovered.get(&id).unwrap();
        assert_eq!(parent.status, "queued");
        assert_eq!(parent.items[0].workflow_run_id.as_ref(), Some(&child.id));
        let approve = || {
            recovered.workflows.decide_gate_checked(
                &child.id,
                &gate.id,
                gate.gate_revision,
                GateDecision::Approve { note: None },
            )
        };
        // The recovered parent has no worker yet. Its parked child still
        // protects the approved output refs, but allows unrelated branches.
        let mut competitor = recovered.db.local(&id).unwrap();
        competitor.run.id = new_id();
        assert!(recovered
            .workflows
            .reserve_stack(&competitor)
            .unwrap()
            .is_none());
        competitor.snapshot.branches = vec!["other".into()];
        assert!(recovered
            .workflows
            .reserve_stack(&competitor)
            .unwrap()
            .is_some());
        // Even a matching gate revision cannot restart the child until the
        // stack has reacquired its branch reservations and capacity slot.
        assert!(approve().is_err());
        if expire {
            f.now.store(parent.stop_at, SeqCst);
        } else {
            recovered.action(&id, "stop").unwrap();
        }
        recovered.tick().unwrap();
        assert_eq!(
            recovered
                .db
                .get_workflow_run(&child.id)
                .unwrap()
                .unwrap()
                .status,
            "aborted"
        );
        assert!(approve().is_err());
        assert_eq!(recovered.db.list_workflow_runs().unwrap().len(), 1);
        assert!(recovered.get(&id).unwrap().items[1]
            .workflow_run_id
            .is_none());
    }
}

#[tokio::test]
async fn recovery_after_publishing_only_accepts_the_exact_saved_commit() {
    for (moved, already_removed) in [(false, false), (true, false), (false, true)] {
        let f = Fixture::new();
        let id = f.start(f.request("repo", &["draft"]));
        let finished = f.wait(&id, "completed").await;
        let repo = f.root.join("repo");
        let branch = finished.items[0].branch.as_deref().unwrap();
        let saved = finished.items[0].head.as_deref().unwrap();
        // Recreate the original worker checkout and the last checkpoint
        // before the branch update was acknowledged. A restart must only
        // release the checkout if that exact result is still published.
        let child = f.child(&finished, 0).unwrap();
        let path = child.worktree_path.as_deref().unwrap();
        let base = finished.items[0].base.as_deref().unwrap();
        if !already_removed {
            git_output(&repo, &["worktree", "add", "--detach", path, base]);
            git_output(
                Path::new(path),
                &["restore", "--source", saved, "--worktree", "--", "page"],
            );
        }
        f.db.update_workflow_run_worktree_status(&child.id, "active", None)
            .unwrap();
        let mut job = f.db.local(&id).unwrap();
        job.index = 0;
        job.run.status = "running".into();
        job.run.items[0].status = "running".into();
        job.candidate = job.run.items[0].head.take();
        f.db.save_local(&job).unwrap();
        f.controller.recover().unwrap();
        assert_eq!(f.controller.get(&id).unwrap().status, "paused");
        if moved {
            git_output(&repo, &["branch", "-f", branch, "HEAD"]);
        }
        let expected = git_output(&repo, &["rev-parse", branch]);
        assert_eq!(expected != saved, moved);
        f.controller.action(&id, "resume").unwrap();
        let status = if moved { "blocked" } else { "completed" };
        let run = f.wait(&id, status).await;
        assert_eq!(run.items[0].head.as_deref(), (!moved).then_some(saved));
        assert_eq!(git_output(&repo, &["rev-parse", branch]), expected);
        assert_eq!(Path::new(path).try_exists().unwrap(), moved);
        assert_eq!(
            f.child(&run, 0).unwrap().worktree_cleaned_at.is_some(),
            !moved
        );
        assert_eq!(f.children().len(), 1);
    }
}

#[test]
fn disk_floor_is_optional_pinned_and_checked_on_preview_and_submission() {
    let f = Fixture::new();
    let mut req = f.request("private-project", &["one"]);
    let old = f.controller.preview(req.clone()).unwrap();
    let legacy = serde_json::to_value(&old.request).unwrap();
    assert!(legacy.get("min_free_bytes").is_none());
    let restored: Request = serde_json::from_value(legacy).unwrap();
    assert_eq!(f.controller.preview(restored).unwrap().digest, old.digest);
    req.min_free_bytes = 1;
    let small = f.controller.preview(req.clone()).unwrap();
    assert!(small.readiness.is_none());
    assert_ne!(small.digest, old.digest);
    req.min_free_bytes = u64::MAX;
    let p = f.controller.preview(req).unwrap();
    let why = p.readiness.unwrap();
    assert!(why.starts_with("Storage check failed. Workspace"));
    assert!(why.contains(&u64::MAX.to_string()));
    assert!(!why.contains("private-project"));
    let error = f
        .controller
        .start(Submission {
            request: p.request,
            digest: p.digest,
            key: new_id(),
        })
        .unwrap_err();
    assert!(error.starts_with("Storage check failed."));
    assert!(f.controller.list().unwrap().is_empty());
    assert!(f.children().is_empty());
}

#[tokio::test]
async fn unreadable_worktree_destination_after_admission_starts_no_child() {
    let f = Fixture::new();
    let mut req = f.request("private-project", &["one"]);
    req.min_free_bytes = 1;
    let submission = f.submission(req.clone());
    let id = f.controller.start(submission.clone()).unwrap().id;
    // Preview must not have created any directory. Make the destination unusable.
    fs::write(f.root.join("data/worktrees"), "keep me").unwrap();
    let why = f.controller.preview(req).unwrap().readiness.unwrap();
    assert!(why.starts_with("Storage check failed."));
    assert!(why.contains("Workflow worktrees"));
    assert!(!why.contains("private-project"));
    let run = f.wait(&id, "blocked").await;
    assert_eq!(run.reason, why);
    assert!(run.isolated_failure.is_none());
    assert_eq!(f.controller.start(submission).unwrap().id, id);
    assert!(f.children().is_empty());
    assert_eq!(
        fs::read_to_string(f.root.join("data/worktrees")).unwrap(),
        "keep me"
    );
}

#[cfg(not(windows))]
#[tokio::test]
async fn disk_admission_rechecks_after_a_verified_plan() {
    let f = Fixture::new();
    let mut request = f.request("repo", &["hold", "next"]);
    request.min_free_bytes = 1;
    let id = f.start(request);
    let release = f.held(&id).await;
    f.controller.action(&id, "pause").unwrap();
    fs::write(release, "go").unwrap();
    let paused = f.wait(&id, "paused").await;
    assert_eq!(paused.items[0].status, "verified");
    let dir = f.root.join("data/worktrees");
    if dir.exists() {
        fs::rename(&dir, f.root.join("saved-worktrees")).unwrap();
    }
    std::os::unix::fs::symlink("missing-device", &dir).unwrap();
    f.controller.action(&id, "resume").unwrap();
    let blocked = f.wait(&id, "blocked").await;
    assert!(blocked.reason.starts_with("Storage check failed."));
    assert_eq!(blocked.items[0].head, paused.items[0].head);
    assert!(blocked.items[1].workflow_run_id.is_none());
    assert!(blocked.isolated_failure.is_none());
    assert_eq!(f.children().len(), 1);
}

#[tokio::test]
async fn capacity_zero_stops_admission_even_for_previously_queued_work() {
    let f = Fixture::new();
    f.now.store(crate::store::now_unix_secs(), SeqCst);
    let req = f.request("repo", &["draft"]);
    let id = f.start(req.clone());
    let mut cfg = Config::default();
    cfg.daemon.local_run_capacity = 0;
    let disabled = Controller::new(
        f.db.clone(),
        f.workflows.clone(),
        Arc::new(RwLock::new(cfg)),
    );
    assert!(disabled.preview(req).unwrap().readiness.is_some());
    disabled.tick().unwrap();
    assert_eq!(disabled.get(&id).unwrap().status, "queued");
    assert!(f.children().is_empty());
    disabled.action(&id, "stop").unwrap();
}

#[test]
fn configured_resource_still_serializes_independent_outputs() {
    let f = Fixture::new();
    let a = f.request("one", &["write"]);
    let b = f.request("two", &["write"]);
    let mut config = Config::default();
    for id in [&a.workspace_id, &b.workspace_id] {
        config.workspaces.entry(id.clone()).or_default().resource_id = Some("exclusive".into());
    }
    let workflows = PipelineRunner::new(
        f.db.clone(),
        Arc::new(TurnExecutor::new(f.db.clone())),
        Arc::new(RwLock::new(config)),
        Arc::new(RwLock::new(BackendRegistry::new())),
        f.root.clone(),
        Some(f.root.join("workflows")),
    );
    let first = f.db.local(&f.start(a)).unwrap();
    let second = f.db.local(&f.start(b)).unwrap();
    let hold = workflows.reserve_stack(&first).unwrap().unwrap();
    assert!(workflows.reserve_stack(&second).unwrap().is_none());
    drop(hold);
    assert!(workflows.reserve_stack(&second).unwrap().is_some());
}

#[tokio::test]
async fn a_busy_journal_excludes_only_its_own_output_branches() {
    let f = Fixture::new();
    let req = f.request("project-a", &["one"]);
    let id = f.start(req.clone());
    let mut stale = f.db.local(&id).unwrap();
    stale.run.status = "running".into();
    stale.in_flight = true;
    f.db.save_local(&stale).unwrap();
    let waiting = f.start(req.clone());
    let other = f.start(Request {
        branch_prefix: "different".into(),
        ..req
    });
    f.wait(&other, "completed").await;
    assert_eq!(f.controller.get(&waiting).unwrap().status, "queued");
    assert_eq!(f.children().len(), 1);
}

#[tokio::test]
async fn recovery_does_not_infer_workflow_permission_from_an_old_queue_record() {
    let f = Fixture::new();
    let id = f.start(f.request("repo", &["first"]));
    // The earlier run format had a writer instead of a selected workflow.
    f.db.exec_batch_for_test(
        "UPDATE local_runs SET journal =
        json_set(json_remove(journal, '$.run.workflow_id', '$.run.workflow_title'),
        '$.snapshot.request.writer', json_object('model', 'fixture'))",
    )
    .unwrap();
    for _ in 0..2 {
        f.controller.recover().unwrap();
        f.controller.tick().unwrap();
        let old = f.controller.get(&id).unwrap();
        assert_eq!(old.status, "blocked");
        assert_eq!(old.items[0].title, "Item 0");
        assert!(f.children().is_empty());
    }
}

fn handoff(text: &str) -> super::ItemResult {
    let mut result = super::ItemResult {
        summary: text.to_owned(),
        ..Default::default()
    };
    result.normalize_handoff();
    result
}

#[test]
fn stack_handoff_reads_summary_and_checks_independently() {
    for raw in [
        r#"{"items":[],"summary":"Reordered tasks."}"#,
        r#"{"summary":" Reordered tasks. ","manual_checks":null}"#,
        r#"{"summary":"Reordered tasks.","manual_checks":"invalid"}"#,
        "```json\n{\"summary\":\"Reordered tasks.\"}\n```",
    ] {
        let result = handoff(raw);
        assert_eq!(result.summary, "Reordered tasks.");
        assert!(result.manual_checks.is_empty());
    }
    let checks = handoff(r#"{"items":[],"manual_checks":[null,"","  Try a new list.  ",8]}"#);
    assert_eq!(checks.manual_checks, ["Try a new list."]);
    assert!(!checks.summary.contains("items"));
    let full = handoff(r#"{"summary":"A","manual_checks":["B","C"]}"#);
    assert_eq!(full.summary, "A");
    assert_eq!(full.manual_checks, ["B", "C"]);
}

#[test]
fn stack_handoff_never_invents_an_all_clear_or_prints_a_findings_payload() {
    for raw in [
        r#"{"items":[]}"#,
        r#"{"items":[{"severity":"MINOR"}]}"#,
        r#"{"summary":"  ","manual_checks":[]}"#,
        r#"{"summary":123}"#,
        r#"{"items":[{"id":"clipped"#,
        r#"[{"title":"raw"}]"#,
    ] {
        let result = handoff(raw);
        assert_eq!(
            result.summary,
            "Workflow finished. Open the workflow for details."
        );
        assert!(result.manual_checks.is_empty());
    }
    for raw in [
        "# Notes\n\n**Try it**",
        "[See changes](changes.md)",
        "[ ] follow up",
        "```rust\nfn main() {}\n```",
    ] {
        assert_eq!(handoff(raw).summary, raw);
    }
}

#[test]
fn stack_handoff_bounds_unicode_and_filters_blank_checks_before_limiting() {
    let long = "界".repeat(1000);
    let report = serde_json::json!({"summary":long,"manual_checks":vec![long.clone();21]});
    let result = handoff(&report.to_string());
    assert_eq!(result.manual_checks.len(), 20);
    assert_eq!(
        result.summary,
        crate::workflow::truncate_utf8_prefix(&long, 2048)
    );
    assert_eq!(
        result.manual_checks[0],
        crate::workflow::truncate_utf8_prefix(&long, 512)
    );
}

#[tokio::test]
async fn stack_handoff_cleans_up_existing_history_without_replaying_the_run() {
    let f = Fixture::new();
    let req = f.request("history", &["one"]);
    let sub = f.submission(req);
    let mut job = super::Journal::new(
        f.controller.preview(sub.request).unwrap(),
        "repo".into(),
        NOW,
    );
    job.run.status = "completed".into();
    job.run.items[0].status = "verified".into();
    job.run.items[0].summary = r#"{"items":[],"summary":"Existing run."}"#.into();
    f.db.insert_local(&job, "existing", "fingerprint").unwrap();
    assert_eq!(
        f.controller.list().unwrap()[0].items[0].summary,
        "Existing run."
    );
    assert_eq!(
        f.controller.get(&job.run.id).unwrap().items[0].summary,
        "Existing run."
    );
    assert!(f.children().is_empty());
}

#[tokio::test]
async fn unreadable_completed_history_cannot_block_recovery_or_be_replayed() {
    let f = Fixture::new();
    let valid = f.start(scheduled(f.request("valid", &["work"])));
    let db = rusqlite::Connection::open(f.root.join("data/state.db")).unwrap();
    db.execute_batch(
        "INSERT INTO local_runs VALUES('broken','k','f','repo','completed',0,'{}');
        INSERT INTO local_runs VALUES('truncated','k2','f2','repo','completed',0,'{');
        INSERT INTO local_runs VALUES('invalid-bytes','k3','f3','repo','completed',0,CAST(X'80' AS TEXT));",
    )
    .unwrap();
    f.controller.recover().unwrap();
    let history = f.controller.list().unwrap();
    assert_eq!(history.len(), 4);
    assert_eq!(history[0].id, valid);
    assert_eq!(history[0].status, "scheduled");
    assert!(history[1..]
        .iter()
        .all(|r| r.status == "unavailable" && !r.reason.is_empty()));
    assert!(f.controller.get("broken").is_err());
    assert!(f.controller.action("broken", "resume").is_err());
    assert!(f.db.local_by_key("k", "f").is_err());
    f.controller.tick().unwrap();
    let original: String = db
        .query_row(
            "SELECT journal FROM local_runs WHERE id='broken'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(original, "{}");
    assert!(f.children().is_empty());
    db.execute(
        "UPDATE local_runs SET status='running' WHERE id='broken'",
        [],
    )
    .unwrap();
    assert!(f.controller.recover().is_err());
}

#[cfg(not(windows))]
#[tokio::test]
async fn gate_retains_its_branch_but_yields_compute_to_another_worktree() {
    let f = Fixture::new();
    let mut req = f.request("waiting", &["fail"]);
    let a = f.start(req.clone());
    let gate = f.gate(&a, 0).await;
    let same = f.start(req.clone());
    req.branch_prefix = "other".into();
    req.items[0].steps = vec!["hold".into()];
    let b = f.start(req);
    let release_b = f.held(&b).await;
    let c = f.start(f.request("c", &["hold"]));
    let release_c = f.held(&c).await;
    assert_ne!(
        gate.worktree_path,
        f.child(&f.controller.get(&b).unwrap(), 0)
            .unwrap()
            .worktree_path
    );
    assert_eq!(f.db.local_compute_in_use().unwrap(), 2);
    assert_eq!(f.controller.get(&same).unwrap().status, "queued");
    let approve = || {
        f.workflows
            .decide_gate(&gate.id, GateDecision::Approve { note: None })
    };
    assert!(matches!(
        approve(),
        Err(crate::workflow::WorkflowError::SessionBusy(_))
    ));
    assert_eq!(f.gate(&a, 0).await.id, gate.id);
    f.controller.action(&same, "stop").unwrap();
    fs::write(release_b, "go").unwrap();
    f.wait(&b, "completed").await;
    approve().unwrap();
    f.wait(&a, "blocked").await;
    fs::write(release_c, "go").unwrap();
    f.wait(&c, "completed").await;
}

#[test]
fn guarded_isolation_is_opt_in_and_requires_one_linked_skill_plan() {
    let f = Fixture::new();
    let mut req = f.request("repo", &["one", "two"]);
    assert!(serde_json::to_value(&req)
        .unwrap()
        .get("isolate_guarded_failure")
        .is_none());
    req.isolate_guarded_failure = true;
    assert!(f.controller.preview(req.clone()).is_err());
    req.items.pop();
    req.mode = Mode::Independent;
    assert!(f.controller.preview(req.clone()).is_err());
    req.mode = Mode::Linked;
    if let Ok(preview) = f.controller.preview(req) {
        assert!(preview.readiness.is_some());
    }
}

struct FailedGuarded(&'static str);

impl crate::Backend for FailedGuarded {
    fn id(&self) -> crate::ProviderId {
        crate::ProviderId(
            if self.0 == "ordinary" {
                "ordinary"
            } else {
                "studio-west"
            }
            .into(),
        )
    }

    fn guarded_transport(&self) -> Option<&'static str> {
        (self.0 != "ordinary").then_some("fixture_strict")
    }

    fn capabilities(&self) -> crate::BackendCapabilities {
        crate::BackendCapabilities {
            supports_resume: false,
            supports_streaming: false,
            supports_native_tools: false,
            supports_mcp_injection: false,
            supports_attachments: false,
            supports_tool_disable: true,
            supports_readonly_sandbox: true,
            usage_granularity: crate::UsageGranularity::ExactTokens,
            sandbox: crate::SandboxCapabilities::full(),
        }
    }

    fn health_check(&self) -> crate::BackendFuture<'_, crate::BackendHealth> {
        unimplemented!()
    }

    fn list_models(&self) -> crate::BackendFuture<'_, Vec<crate::ModelSpec>> {
        unimplemented!()
    }

    fn close_session<'a>(&'a self, _: &'a str) -> crate::BackendFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn send_turn(&self, req: crate::TurnRequest) -> crate::BackendFuture<'_, crate::TurnHandle> {
        let code = self.0;
        Box::pin(async move {
            let (handle, tx, _) = crate::TurnHandle::channel(2);
            if code == "ordinary" {
                tx.send(crate::TurnEvent::TurnError {
                    code: "guarded_terminal_upstream".into(),
                    message: "simulated".into(),
                    retryable: false,
                })
                .await
                .unwrap();
                return Ok(handle);
            }
            assert_eq!(req.env.len(), 1);
            assert_eq!(req.env["COCKPIT_WRITE_SCOPE"], r#"["page"]"#);
            let page = req.workspace_root.unwrap().join("page");
            assert_eq!(fs::read_to_string(&page).unwrap(), "base\n");
            if !code.starts_with("guarded_unstarted_") {
                fs::write(page, "partial").unwrap();
            }
            tx.send(crate::TurnEvent::TurnError {
                code: code.into(),
                message: "sensitive".into(),
                retryable: false,
            })
            .await
            .unwrap();
            Ok(handle)
        })
    }
}

fn guarded_fixture(code: &'static str) -> (Fixture, Request) {
    guarded_with_policy(code, None)
}

fn guarded_with_policy(code: &'static str, policy: Option<&Path>) -> (Fixture, Request) {
    let mut f = Fixture::new();
    let mut req = f.request("repo", &["one"]);
    req.provider_id = Some("studio-west".into());
    req.model_id = Some("m".into());
    let mut cfg = Config::default();
    cfg.providers.insert(
        "studio-west".into(),
        crate::config::ProviderConfig {
            enabled: true,
            transport: "fixture_strict".into(),
            ..Default::default()
        },
    );
    let mut reg = BackendRegistry::new();
    if let Some(path) = policy {
        cfg.workspace_defaults
            .env
            .insert("WORKFLOW_REVIEW_GUARD".into(), path.display().to_string());
        cfg.workspace_defaults
            .env
            .insert("WORKFLOW_EXTERNAL_TASK_ID_REQUIRED".into(), "render".into());
    }
    cfg.providers.insert(
        "ordinary".into(),
        crate::config::ProviderConfig {
            enabled: true,
            transport: "ordinary".into(),
            ..Default::default()
        },
    );
    reg.register(Arc::new(FailedGuarded("ordinary")));
    reg.register(Arc::new(FailedGuarded(code)));
    f.workflows = Arc::new(PipelineRunner::new(
        f.db.clone(),
        Arc::new(TurnExecutor::new(f.db.clone())),
        Arc::new(RwLock::new(cfg)),
        Arc::new(RwLock::new(reg)),
        f.root.clone(),
        Some(f.root.join("workflows")),
    ));
    let clock = f.now.clone();
    f.controller = Controller::for_test(
        f.db.clone(),
        f.workflows.clone(),
        Arc::new(move || clock.load(SeqCst)),
    );
    fs::write(
        f.root.join("workflows/render.toml"),
        r#"id = "render"
title = "Render note"
[[steps]]
kind = "skill"
id = "write"
title = "Write"
sandbox = "workspace_write"
prompt = "Edit page"
"#,
    )
    .unwrap();
    req.isolate_guarded_failure = true;
    (f, req)
}

#[tokio::test]
async fn guarded_isolation_does_not_trust_a_matching_error_message() {
    // Same sanitized diagnostic as a confirmed terminal upstream error.
    let (f, req) = guarded_fixture("upstream");
    let id = f.start(req);
    let run = f.wait(&id, "uncertain").await;
    assert!(run.reason.contains("provider returned a server error"));
    assert!(run.isolated_failure.is_none());
}

#[tokio::test]
async fn guarded_isolation_separates_access_denials_from_uncertain_failures() {
    for (code, isolated) in [
        ("guarded_unstarted_auth", Some("auth")),
        ("guarded_terminal_auth", Some("auth")),
        ("guarded_unstarted_quota", Some("quota")),
        ("guarded_terminal_tool_limit", Some("tool_limit")),
        ("auth", None),
        ("guarded_unstarted_upstream", None),
    ] {
        let (f, req) = guarded_fixture(code);
        let id = f.start(req);
        let status = if isolated.is_some() {
            "blocked"
        } else {
            "uncertain"
        };
        let run = f.wait(&id, status).await;
        assert_eq!(run.isolated_failure.as_deref(), isolated);
        assert!(!run.reason.contains("sensitive"));
        assert!(run.items[0].head.is_none());
        assert_eq!(f.children().len(), 1);
        assert_eq!(
            fs::read_to_string(f.root.join("repo/page")).unwrap(),
            "base\n"
        );
    }
}

#[tokio::test]
async fn guarded_isolation_confirms_failure_and_releases_writer_for_fresh_attempt() {
    let (f, mut req) = guarded_fixture("guarded_terminal_upstream");
    let first = f.start(req.clone());
    let run = f.wait(&first, "blocked").await;
    assert_eq!(run.isolated_failure.as_deref(), Some("upstream"));
    assert!(!run.reason.contains("sensitive"));
    assert!(run.items[0].head.is_none());
    let path = PathBuf::from(f.child(&run, 0).unwrap().worktree_path.unwrap());
    assert_eq!(fs::read_to_string(path.join("page")).unwrap(), "partial");
    req.isolate_guarded_failure = false;
    let second = f.start(req);
    let retry = f.wait(&second, "uncertain").await;
    assert_eq!(retry.isolated_failure, None);
    assert_ne!(
        path,
        PathBuf::from(f.child(&retry, 0).unwrap().worktree_path.unwrap())
    );
    assert_eq!(
        fs::read_to_string(f.root.join("repo/page")).unwrap(),
        "base\n"
    );
    assert_eq!(f.children().len(), 2);
}

#[tokio::test]
async fn guarded_isolation_recovery_never_reuses_a_stale_result() {
    let (f, req) = guarded_fixture("guarded_terminal_upstream");
    let id = f.start(req);
    let run = f.wait(&id, "blocked").await;
    assert_eq!(run.isolated_failure.as_deref(), Some("upstream"));
    // Simulate an interrupted journal carrying the prior result. The persisted
    // child and its diagnostic are real, but no initial dispatch is live.
    let mut job = f.db.local(&id).unwrap();
    job.in_flight = true;
    job.run.status = "running".into();
    job.run.items[0].status = "running".into();
    f.db.save_local(&job).unwrap();
    f.controller.recover().unwrap();
    f.controller.tick().unwrap();
    let recovered = f.controller.get(&id).unwrap();
    assert_eq!(recovered.status, "uncertain");
    assert_eq!(recovered.isolated_failure, None);
    assert!(f.controller.action(&id, "resume").is_err());
    assert_eq!(f.children().len(), 1);
}

#[test]
fn guarded_isolation_requires_an_enabled_matching_transport_and_explicit_selection() {
    let backend = FailedGuarded("guarded_terminal_upstream");
    let mut cfg = crate::config::ProviderConfig {
        enabled: true,
        transport: "fixture_strict".into(),
        ..Default::default()
    };
    assert!(crate::supports_guarded_failure_isolation(
        &backend,
        Some(&cfg)
    ));
    cfg.enabled = false;
    assert!(!crate::supports_guarded_failure_isolation(
        &backend,
        Some(&cfg)
    ));
    cfg.enabled = true;
    cfg.transport = "codex_guarded".into();
    assert!(!crate::supports_guarded_failure_isolation(
        &backend,
        Some(&cfg)
    ));
    assert!(!crate::supports_guarded_failure_isolation(&backend, None));
    let (f, mut req) = guarded_fixture("guarded_terminal_upstream");
    req.provider_id = None;
    assert!(f.controller.preview(req).is_err());
    assert!(f.children().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn external_task_id_reaches_opted_in_policy_and_required_ids_fail_closed() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = Fixture::new();
    let policy = tmp.root.join("guard");
    fs::write(
        &policy,
        r#"#!/usr/bin/env python3
import json, sys
event = json.load(sys.stdin)
assert event["trigger"] == {"external_task_id": "org/repo#42"}
assert event["phase"] == "reserve"
print(json.dumps(dict(action="stop", attempt_id=event["attempt_id"])))
"#,
    )
    .unwrap();
    fs::set_permissions(&policy, fs::Permissions::from_mode(0o700)).unwrap();
    let (f, mut req) = guarded_with_policy("guarded_terminal_upstream", Some(&policy));
    let wf = f.root.join("workflows/render.toml");
    fs::write(
        &wf,
        fs::read_to_string(&wf)
            .unwrap()
            .replace("id = \"write\"", "id = \"review\""),
    )
    .unwrap();
    let key = "org/repo#42";
    req.external_task_id = Some(key.into());
    let preview = f.submission(req.clone());
    let mut changed = preview.clone();
    changed.request.external_task_id = Some("different".into());
    assert!(f.controller.start(changed).is_err());
    let id = f.start(req.clone());
    let stopped = f.wait(&id, "blocked").await;
    assert_eq!(stopped.isolated_failure.as_deref(), Some("review_limit"));
    assert!(stopped.items[0].head.is_none());
    let child = f.child(&stopped, 0).unwrap();
    assert_eq!(child.status, "aborted");
    assert_eq!(
        child.trigger_payload_json.as_deref(),
        Some(r#"{"external_task_id":"org/repo#42"}"#)
    );
    assert_eq!(stopped.external_task_id.as_deref(), Some(key));
    assert!(child.steps.iter().all(|s| s.assistant_message_id.is_none()));
    // A lost identity is an operational failure, never evidence for skipping work.
    req.external_task_id = None;
    let id = f.start(req);
    let run = f.wait(&id, "blocked").await;
    assert!(run.isolated_failure.is_none());
    assert!(f
        .child(&run, 0)
        .unwrap()
        .steps
        .iter()
        .all(|s| s.assistant_message_id.is_none()));
}

#[test]
fn external_task_id_is_optional_and_unambiguous() {
    let f = Fixture::new();
    let mut req = f.request("repo", &["one", "two"]);
    assert!(serde_json::to_value(&req)
        .unwrap()
        .get("external_task_id")
        .is_none());
    for invalid in ["", "two words", "bad\n", &"a".repeat(129)] {
        req.external_task_id = Some(invalid.into());
        assert!(req.validate().is_err());
    }
    req.external_task_id = Some("a".repeat(128));
    req.validate().unwrap();
}

#[tokio::test]
async fn external_task_id_needs_no_review_policy_and_can_be_reused() {
    let (f, mut req) = guarded_fixture("guarded_terminal_upstream");
    let wf = f.root.join("workflows/render.toml");
    fs::write(
        &wf,
        fs::read_to_string(&wf)
            .unwrap()
            .replace("id = \"write\"", "id = \"review\""),
    )
    .unwrap();
    req.external_task_id = Some("ENG-42".into());
    for _ in 0..2 {
        let id = f.start(req.clone());
        let run = f.wait(&id, "blocked").await;
        assert_eq!(run.isolated_failure.as_deref(), Some("upstream"));
        assert_eq!(
            f.child(&run, 0).unwrap().trigger_payload_json.as_deref(),
            Some(r#"{"external_task_id":"ENG-42"}"#)
        );
    }
    let history = f.controller.list().unwrap();
    assert_eq!(history.len(), 2);
    assert_ne!(history[0].id, history[1].id);
    assert!(history
        .iter()
        .all(|run| run.external_task_id.as_deref() == Some("ENG-42")));
}

#[tokio::test]
async fn one_task_can_span_multiple_ordinary_workflows() {
    let f = Fixture::new();
    let mut req = f.request("repo", &["one", "two"]);
    req.external_task_id = Some("org/repo#42".into());
    let id = f.start(req);
    let run = f.wait(&id, "completed").await;
    assert_eq!(run.external_task_id.as_deref(), Some("org/repo#42"));
    for i in 0..2 {
        assert_eq!(
            f.child(&run, i).unwrap().trigger_payload_json.as_deref(),
            Some(r#"{"external_task_id":"org/repo#42"}"#)
        );
    }
}

#[tokio::test]
async fn mixed_stack_recovery_depends_on_the_failed_step() {
    for ordinary_first in [false, true] {
        let (f, req) = guarded_fixture("guarded_terminal_upstream");
        let path = f.root.join("workflows/render.toml");
        let original = fs::read_to_string(&path).unwrap();
        let (head, writer) = original.split_once("[[steps]]").unwrap();
        let writer = format!("[[steps]]{writer}fresh_context = true\n");
        let review = r#"[[steps]]
kind = "skill"
id = "review"
title = "Review"
provider = "ordinary"
model = "other"
fresh_context = true
sandbox = "read_only"
prompt = "Review page"
"#;
        let flow = if ordinary_first {
            format!("{head}{review}{writer}")
        } else {
            format!("{head}{writer}{review}")
        };
        fs::write(path, flow).unwrap();
        let id = f.start(req);
        let run = f
            .wait(
                &id,
                if ordinary_first {
                    "uncertain"
                } else {
                    "blocked"
                },
            )
            .await;
        assert_eq!(
            run.isolated_failure.as_deref(),
            (!ordinary_first).then_some("upstream")
        );
        let child = f.child(&run, 0).unwrap();
        assert_eq!(
            child.steps.last().unwrap().step_id,
            if ordinary_first { "review" } else { "write" }
        );
    }
}
