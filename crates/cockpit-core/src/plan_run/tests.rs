//! Offline rehearsals: the provider and wall clock are fake, SQLite, files and Git are real.
use super::{git, Agent, Control, Controller, Executor, Report, Run, Submission};
use crate::{store::new_id, CockpitDb};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const NOW: u64 = 2_000_000_000;

#[derive(Default)]
struct Provider {
    calls: Mutex<Vec<&'static str>>,
    deny_start: AtomicBool,
    hold: AtomicBool,
    hold_review: AtomicBool,
    reject_reviews: AtomicUsize,
    fail_after_first_check: AtomicBool,
}

impl Provider {
    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }
}

impl Executor for Provider {
    fn preflight(
        &self,
        _: &Path,
        _: bool,
        _: &[String],
        control: &Control<'_>,
    ) -> Result<(), String> {
        control.check()?;
        if self.deny_start.load(SeqCst) {
            return Err("Sandbox helper did not start".into());
        }
        Ok(())
    }

    fn agent(
        &self,
        dir: &Path,
        agent: &Agent,
        write: bool,
        prompt: &str,
        control: &Control<'_>,
    ) -> Result<Report, String> {
        control.check()?;
        assert!(!dir.join(".git").exists() && !dir.join("untracked").exists());
        assert!(!prompt.is_empty());
        assert_eq!(agent.model, if write { "writer" } else { "reviewer" });
        let rejected = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(if write { "write" } else { "review" });
            !write
                && calls.iter().filter(|&&s| s == "review").count()
                    <= self.reject_reviews.load(SeqCst)
        };
        let until = Instant::now() + Duration::from_secs(12);
        while self.hold.load(SeqCst) || (!write && self.hold_review.load(SeqCst)) {
            control.check()?;
            if Instant::now() > until {
                return Err("Test worker timed out".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if write {
            let file = dir.join("page");
            let previous = fs::read_to_string(&file).unwrap();
            fs::write(file, previous + "edit\n").unwrap();
        }
        Ok(Report {
            approved: !rejected,
            summary: "Updated the page".into(),
            manual_checks: vec!["Open the page".into()],
            issues: if rejected {
                vec!["Missing heading".into()]
            } else {
                vec![]
            },
        })
    }

    fn check(&self, dir: &Path, command: &str, control: &Control<'_>) -> Result<(), String> {
        control.check()?;
        let first = {
            let mut calls = self.calls.lock().unwrap();
            let first = !calls.contains(&"check");
            calls.push("check");
            first
        };
        assert_eq!(command, "check-page");
        assert!(fs::read_to_string(dir.join("page"))
            .unwrap()
            .contains("edit"));
        // A check can write temporary files. Never pass these on to a writer or reviewer.
        fs::write(dir.join("untracked"), "test output").unwrap();
        if !first && self.fail_after_first_check.load(SeqCst) {
            Err("Page check failed".into())
        } else {
            Ok(())
        }
    }
}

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

struct Fixture {
    root: PathBuf,
    now: Arc<AtomicU64>,
    provider: Arc<Provider>,
    controller: Arc<Controller>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.provider.hold.store(false, SeqCst);
        self.provider.hold_review.store(false, SeqCst);
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("cockpit-rehearsal-{}", new_id()));
        fs::create_dir_all(root.join("data")).unwrap();
        let now = Arc::new(AtomicU64::new(NOW));
        let provider = Arc::new(Provider::default());
        let clock = now.clone();
        let db = Arc::new(CockpitDb::open(root.join("data/state.db")).unwrap());
        let controller = Controller::for_test(
            db,
            root.join("data"),
            provider.clone(),
            Arc::new(move || clock.load(SeqCst)),
        );
        Self {
            root,
            now,
            provider,
            controller,
        }
    }

    fn database(&self) -> CockpitDb {
        CockpitDb::open(self.root.join("data/state.db")).unwrap()
    }

    fn request(&self, name: &str, mode: &str, counts: &[usize]) -> Value {
        let path = self.root.join(name);
        fs::create_dir(&path).unwrap();
        let read_only = mode == "read_only";
        if !read_only {
            git_output(&path, &["init", "-q"]);
            fs::write(path.join("page"), "base\n").unwrap();
            git_output(&path, &["add", "page"]);
            git_output(&path, &["commit", "-qm", "base"]);
        }
        fs::write(path.join("untracked"), "private").unwrap();
        let workspace = self
            .database()
            .upsert_workspace(name, path.to_str().unwrap(), None, None)
            .unwrap();
        let items: Vec<_> = counts
            .iter()
            .enumerate()
            .map(|(i, n)| {
                json!({
                    "title":format!("Item {i}"),
                    "steps": (0..*n).map(|s|format!("Change {i}.{s}")).collect::<Vec<_>>()
                })
            })
            .collect();
        json!({
            "workspace_id":workspace.id,"items":items,"mode":mode,"branch_prefix":"local",
            "allowed": if read_only { vec![] } else { vec!["page"] },
            "checks": if read_only { vec![] } else { vec!["check-page"] },
            "writer":{"model":"writer","effort":"high"},
            "reviewer":{"model":"reviewer","effort":"medium"},
            "repairs": usize::from(!read_only),"max_sessions":100,"timeout_minutes":30
        })
    }

    fn submission(&self, value: Value) -> Submission {
        let preview = self
            .controller
            .preview(serde_json::from_value(value).unwrap())
            .unwrap();
        Submission {
            request: preview.request,
            digest: preview.digest,
            key: new_id(),
        }
    }

    fn start(&self, value: Value) -> String {
        self.controller.start(self.submission(value)).unwrap().id
    }

    async fn wait_for_calls(&self, count: usize) {
        let until = Instant::now() + Duration::from_secs(10);
        while self.provider.calls().len() < count {
            self.controller.tick().unwrap();
            assert!(
                Instant::now() < until,
                "Waiting for call {count}: {:?}",
                self.controller.list()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait(&self, id: &str, status: &str) -> Run {
        let until = Instant::now() + Duration::from_secs(40);
        loop {
            self.controller.tick().unwrap();
            let run = self.controller.get(id).unwrap();
            if run.status == status {
                return run;
            }
            assert!(
                matches!(
                    run.status.as_str(),
                    "scheduled" | "queued" | "running" | "paused"
                ) && Instant::now() < until,
                "Expected {status}, saw {} in {} ({})",
                run.status,
                run.phase,
                run.reason
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

#[tokio::test]
async fn linked_batches_preserve_exact_ancestry_and_original_checkout() {
    let f = Fixture::new();
    let req = f.request("repo", "linked", &[7, 6, 9]);
    let repo = f.root.join("repo");
    let base = git::head(&repo).unwrap();
    let first = f.submission(req.clone());
    let duplicate = first.clone();
    let mut other = req;
    other["checks"] = json!(["different-check"]);
    let mut changed = f.submission(other);
    changed.key = first.key.clone();
    let id = f.controller.start(first).unwrap().id;
    assert!(f.controller.start(changed).is_err());
    let run = f.wait(&id, "completed").await;
    assert_eq!(run.sessions, 25);
    let mut previous = &base;
    for (item, count) in run.items.iter().zip([7, 13, 22]) {
        assert_eq!(item.status, "verified");
        assert_eq!(item.base.as_ref().unwrap(), previous);
        let tip = item.head.as_ref().unwrap();
        assert_eq!(
            &git::tip(&repo, item.branch.as_deref().unwrap())
                .unwrap()
                .unwrap(),
            tip
        );
        assert_eq!(
            git_output(&repo, &["rev-list", "--count", &format!("{base}..{tip}")]),
            count.to_string()
        );
        assert_eq!(item.checks_passed, 1);
        assert_eq!(item.manual_checks, ["Open the page"]);
        previous = tip;
    }
    assert_eq!(git::head(&repo).unwrap(), base);
    assert_eq!(fs::read_to_string(repo.join("page")).unwrap(), "base\n");
    assert_eq!(
        git_output(&repo, &["status", "--porcelain"]),
        "?? untracked"
    );
    assert_eq!(f.controller.start(duplicate).unwrap().id, id);
    assert_eq!(f.controller.list().unwrap().len(), 1);
}

#[tokio::test]
async fn failed_middle_checks_repair_once_and_do_not_create_the_child() {
    let f = Fixture::new();
    let req = f.request("repo", "linked", &[1, 1, 1]);
    let repo = f.root.join("repo");
    f.provider.fail_after_first_check.store(true, SeqCst);
    let id = f.start(req);
    let run = f.wait(&id, "blocked").await;
    assert_eq!(
        f.provider.calls(),
        ["write", "check", "review", "write", "check", "write", "check"]
    );
    let [first, second, third] = run.items.as_slice() else {
        panic!("expected three items")
    };
    assert_eq!(first.status, "verified");
    assert_eq!(
        git::tip(&repo, first.branch.as_deref().unwrap()).unwrap(),
        first.head
    );
    assert_eq!(second.status, "blocked");
    assert_eq!(second.repairs, 1);
    assert!(second.head.is_some());
    assert_eq!(third.status, "waiting");
    assert!(git::tip(&repo, third.branch.as_deref().unwrap())
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn fresh_review_follows_repair_and_independent_items_use_the_original_base() {
    let f = Fixture::new();
    f.provider.reject_reviews.store(2, SeqCst);
    let id = f.start(f.request("repo", "independent", &[1, 1]));
    let run = f.wait(&id, "blocked").await;
    assert_eq!(run.items[0].status, "blocked");
    assert_eq!(run.items[1].status, "verified");
    assert_eq!(run.items[1].base, run.items[0].base);
    assert_eq!(f.provider.calls(), ["write", "check", "review"].repeat(3));
}

#[tokio::test]
async fn startup_failure_spends_nothing_and_creates_no_branch() {
    let f = Fixture::new();
    f.provider.deny_start.store(true, SeqCst);
    let id = f.start(f.request("repo", "linked", &[1]));
    let run = f.wait(&id, "blocked").await;
    assert_eq!(run.sessions, 0);
    assert!(f.provider.calls().is_empty());
    assert!(!run.reason.is_empty());
    assert!(git::tip(
        &f.root.join("repo"),
        run.items[0].branch.as_deref().unwrap()
    )
    .unwrap()
    .is_none());
}

#[tokio::test]
async fn read_only_outside_git_uses_one_session_and_preserves_the_workspace() {
    let f = Fixture::new();
    let id = f.start(f.request("notes", "read_only", &[3]));
    let run = f.wait(&id, "completed").await;
    assert_eq!(f.provider.calls(), ["review"]);
    assert_eq!(run.sessions, 1);
    assert!(run.items[0].branch.is_none());
    assert!(!f.root.join("notes/.git").exists());
}

#[tokio::test]
async fn delayed_wake_misses_the_window_without_replay() {
    let f = Fixture::new();
    let mut req = f.request("repo", "linked", &[1]);
    req["start_at"] = json!(NOW + 60);
    req["last_start"] = json!(NOW + 120);
    req["stop_at"] = json!(NOW + 1800);
    let id = f.start(req);
    f.controller.tick().unwrap();
    assert_eq!(f.controller.get(&id).unwrap().status, "scheduled");
    f.now.store(NOW + 121, SeqCst);
    f.wait(&id, "missed").await;
    f.now.store(NOW + 61, SeqCst);
    f.controller.tick().unwrap();
    assert_eq!(f.controller.get(&id).unwrap().status, "missed");
    assert!(f.provider.calls().is_empty());
}

#[tokio::test]
async fn a_changed_check_or_checkout_invalidates_a_preview() {
    let f = Fixture::new();
    let req = f.request("repo", "linked", &[1]);
    let mut override_check = f.submission(req.clone());
    override_check.request.checks.push("different-check".into());
    assert!(f.controller.start(override_check).is_err());
    let stale = f.submission(req);
    git_output(
        &f.root.join("repo"),
        &["commit", "--allow-empty", "-qm", "changed base"],
    );
    assert!(f.controller.start(stale).is_err());
    assert!(f.controller.list().unwrap().is_empty());
    assert!(f.provider.calls().is_empty());
}

#[tokio::test]
async fn pause_and_resume_keeps_the_saved_step_without_repeating_a_session() {
    let f = Fixture::new();
    f.provider.hold.store(true, SeqCst);
    let id = f.start(f.request("repo", "linked", &[2]));
    f.wait_for_calls(1).await;
    f.controller.action(&id, "pause").unwrap();
    f.provider.hold.store(false, SeqCst);
    let paused = f.wait(&id, "paused").await;
    assert_eq!(paused.items[0].completed, 1);
    assert_eq!(f.provider.calls(), ["write"]);
    f.controller.action(&id, "resume").unwrap();
    let run = f.wait(&id, "completed").await;
    assert_eq!(f.provider.calls(), ["write", "write", "check", "review"]);
    assert_eq!(run.sessions, 3);
    assert_eq!(
        git_output(
            &f.root.join("repo"),
            &[
                "rev-parse",
                &format!("{}^", run.items[0].head.as_ref().unwrap())
            ]
        ),
        paused.items[0].head.as_ref().unwrap().as_str()
    );
}

#[tokio::test]
async fn different_projects_can_run_together_but_one_checkout_has_only_one_writer() {
    let f = Fixture::new();
    f.provider.hold.store(true, SeqCst);
    let mut req = f.request("one", "linked", &[1]);
    let a = f.start(req.clone());
    f.wait_for_calls(1).await;
    req["branch_prefix"] = json!("alternate");
    let competing = f.controller.start(f.submission(req));
    let b = f.start(f.request("two", "linked", &[1]));
    f.wait_for_calls(2).await;
    assert_eq!(f.controller.get(&a).unwrap().status, "running");
    assert_eq!(f.controller.get(&b).unwrap().status, "running");
    assert_eq!(f.provider.calls(), ["write", "write"]);
    if let Ok(queued) = competing {
        assert_ne!(f.controller.get(&queued.id).unwrap().status, "running");
        f.controller.action(&queued.id, "stop").unwrap();
    }
    f.controller.action(&a, "stop").unwrap();
    let stopped = f.wait(&a, "stopped").await;
    assert!(stopped.items[0].head.is_none());
    assert!(f.controller.action(&a, "resume").is_err());
    f.provider.hold.store(false, SeqCst);
    f.wait(&b, "completed").await;
}

#[tokio::test]
async fn recovering_an_unanswered_call_never_replays_it() {
    let f = Fixture::new();
    f.provider.hold.store(true, SeqCst);
    let id = f.start(f.request("notes", "read_only", &[1]));
    f.wait_for_calls(1).await;
    // Freeze exactly the durable state a restarted daemon would see after a crash.
    let copy = f.root.join("crash.db");
    rusqlite::Connection::open(f.root.join("data/state.db"))
        .unwrap()
        .execute("VACUUM INTO ?1", [copy.to_str().unwrap()])
        .unwrap();
    f.controller.action(&id, "stop").unwrap();
    f.wait(&id, "stopped").await;
    f.provider.hold.store(false, SeqCst);

    let recovered = Controller::for_test(
        Arc::new(CockpitDb::open(copy).unwrap()),
        f.root.join("data"),
        f.provider.clone(),
        Arc::new(|| NOW),
    );
    recovered.recover().unwrap();
    recovered.tick().unwrap();
    let run = recovered.get(&id).unwrap();
    assert_eq!(run.status, "uncertain");
    assert!(recovered.action(&id, "resume").is_err());
    assert_eq!(f.provider.calls(), ["review"]);
}

#[tokio::test]
async fn rejected_inputs_and_underfunded_runs_never_reach_a_worker() {
    let f = Fixture::new();
    let req = f.request("repo", "linked", &[1, 1]);
    for (field, invalid) in [
        ("max_sessions", json!(7)),
        ("repairs", json!(2)),
        ("allowed", json!(["../other"])),
        ("checks", json!([])),
        ("items", json!([{"title":"Missing", "steps":[]}])),
    ] {
        let mut edited = req.clone();
        edited[field] = invalid;
        assert!(
            f.controller
                .preview(serde_json::from_value(edited).unwrap())
                .is_err(),
            "{field}"
        );
    }
    assert!(f.controller.list().unwrap().is_empty());
    assert!(f.provider.calls().is_empty());
}

#[tokio::test]
async fn a_moved_checkpoint_blocks_resume_before_another_session() {
    let f = Fixture::new();
    f.provider.hold.store(true, SeqCst);
    let id = f.start(f.request("repo", "linked", &[2]));
    f.wait_for_calls(1).await;
    f.controller.action(&id, "pause").unwrap();
    f.provider.hold.store(false, SeqCst);
    let paused = f.wait(&id, "paused").await;
    let repo = f.root.join("repo");
    let branch = paused.items[0].branch.as_deref().unwrap();
    git_output(&repo, &["branch", "-f", branch, "HEAD"]);
    if f.controller.action(&id, "resume").is_ok() {
        f.wait(&id, "blocked").await;
    }
    assert_eq!(f.provider.calls(), ["write"]);
    assert_eq!(
        git::tip(&repo, branch).unwrap(),
        Some(git::head(&repo).unwrap())
    );
}

#[tokio::test]
async fn scheduled_run_fires_once_even_across_repeated_ticks_and_wakeups() {
    let f = Fixture::new();
    let mut req = f.request("repo", "linked", &[1]);
    req["start_at"] = json!(NOW + 60);
    req["last_start"] = json!(NOW + 120);
    req["stop_at"] = json!(NOW + 1800);
    let id = f.start(req);
    f.now.store(NOW + 60, SeqCst);
    f.wait(&id, "completed").await;
    f.now.store(NOW + 61, SeqCst);
    f.controller.tick().unwrap();
    f.controller.recover().unwrap();
    f.controller.tick().unwrap();
    assert_eq!(f.controller.get(&id).unwrap().status, "completed");
    assert_eq!(f.provider.calls(), ["write", "check", "review"]);
}

#[tokio::test]
async fn pause_between_items_keeps_the_parent_and_rechecks_the_next_window() {
    let f = Fixture::new();
    f.provider.hold_review.store(true, SeqCst);
    let mut req = f.request("repo", "linked", &[1, 1]);
    req["start_at"] = json!(NOW);
    req["last_start"] = json!(NOW + 60);
    req["stop_at"] = json!(NOW + 1800);
    let id = f.start(req);
    f.wait_for_calls(3).await;
    f.controller.action(&id, "pause").unwrap();
    f.provider.hold_review.store(false, SeqCst);
    let paused = f.wait(&id, "paused").await;
    assert_eq!(paused.items[0].status, "verified");
    assert_eq!(paused.items[1].status, "waiting");
    f.now.store(NOW + 61, SeqCst);
    f.controller.action(&id, "resume").unwrap();
    let missed = f.wait(&id, "missed").await;
    assert_eq!(missed.items[0].head, paused.items[0].head);
    assert!(missed.items[1].head.is_none());
    assert_eq!(f.provider.calls(), ["write", "check", "review"]);
}

#[tokio::test]
async fn restart_on_either_side_of_the_ref_transaction_never_repeats_the_writer() {
    for already_published in [false, true] {
        let f = Fixture::new();
        let mut req = f.request("work", "linked", &[1]);
        req["allowed"] = json!(["."]);
        let id = f.start(req);
        let repo = f.root.join("work");
        let db = f.database();
        let mut j = db.local(&id).unwrap();
        let parent = j.snapshot.base.clone().unwrap();
        let exported = f.root.join("export");
        git::export(&repo, &parent, &exported).unwrap();
        fs::write(exported.join("page"), "edit\n").unwrap();
        fs::write(exported.join("related-test"), "example\n").unwrap();
        let head = git::prepare(
            &repo,
            &parent,
            &exported,
            &j.snapshot.request.allowed,
            "Saved step",
        )
        .unwrap();
        j.run.status = "running".into();
        j.run.items[0].status = "running".into();
        j.run.items[0].base = Some(parent);
        j.run.sessions = 1;
        j.candidate = Some(head.clone());
        db.save_local(&j).unwrap();
        if already_published {
            git::publish(
                &repo,
                j.run.items[0].branch.as_deref().unwrap(),
                None,
                &head,
                &[],
            )
            .unwrap();
        }
        f.controller.recover().unwrap();
        assert_eq!(f.controller.get(&id).unwrap().status, "paused");
        f.controller.action(&id, "resume").unwrap();
        let run = f.wait(&id, "completed").await;
        assert_eq!(run.items[0].completed, 1);
        assert_eq!(run.items[0].head.as_ref(), Some(&head));
        assert_eq!(f.provider.calls(), ["check", "review"]);
    }
}

#[tokio::test]
async fn disabled_admission_keeps_an_existing_queue_idle() {
    let f = Fixture::new();
    f.now.store(crate::store::now_unix_secs(), SeqCst);
    let request = f.request("notes", "read_only", &[1]);
    let id = f.start(request.clone());
    let mut cfg = crate::config::Config::default();
    cfg.daemon.local_run_capacity = 0;
    let controller = Controller::new(
        Arc::new(f.database()),
        f.root.join("data"),
        Arc::new(std::sync::RwLock::new(cfg)),
    );
    let preview = controller
        .preview(serde_json::from_value(request).unwrap())
        .unwrap();
    assert!(preview.readiness.unwrap().contains("disabled"));
    controller.tick().unwrap();
    assert_eq!(controller.get(&id).unwrap().status, "queued");
    f.controller.action(&id, "stop").unwrap();
    assert!(f.provider.calls().is_empty());
}

#[tokio::test]
async fn an_orphaned_journal_cannot_block_another_project() {
    let f = Fixture::new();
    let a = f.request("project-a", "linked", &[1]);
    let id = f.start(a.clone());
    let db = f.database();
    let mut stale = db.local(&id).unwrap();
    stale.run.status = "running".into();
    stale.in_flight = true;
    db.save_local(&stale).unwrap();
    let waiting = f.start(a);
    let other = f.start(f.request("project-b", "read_only", &[1]));
    f.wait(&other, "completed").await;
    assert_eq!(f.controller.get(&waiting).unwrap().status, "queued");
    assert_eq!(f.provider.calls(), ["review"]);
}
