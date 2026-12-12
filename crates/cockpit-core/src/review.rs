//! Review worker changes without disturbing either checkout's index.
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};
type Result<T> = std::result::Result<T, String>;
static LOCK: Mutex<()> = Mutex::new(());
fn run(root: &Path, index: Option<&Path>, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(root).args([
        "-c",
        "user.name=Cockpit",
        "-c",
        "user.email=cockpit@localhost",
        "-c",
        if cfg!(windows) {
            "core.hooksPath=NUL"
        } else {
            "core.hooksPath=/dev/null"
        },
        "-c",
        "commit.gpgsign=false",
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    if let Some(p) = index {
        cmd.env("GIT_INDEX_FILE", p);
    }
    let out = cmd.args(args).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "Git {} failed. {} {}",
            args[0],
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        )
        .chars()
        .take(1500)
        .collect());
    }
    String::from_utf8(out.stdout).map_err(|_| "Cannot review non-UTF8 output".into())
}
fn git(p: &Path, a: &[&str]) -> Result<String> {
    Ok(run(p, None, a)?.trim_end().to_owned())
}
struct Index(PathBuf);
impl Drop for Index {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn snapshot(p: &Path) -> Result<String> {
    let tmp = Index(std::env::temp_dir().join(format!("cockpit-{}.index", crate::store::new_id())));
    let g = |a: &[&str]| run(p, Some(&tmp.0), a);
    g(&["read-tree", "HEAD"])?;
    g(&["add", "-A", "--", ":/"])?;
    Ok(g(&["write-tree"])?.trim().to_owned())
}
fn diff(p: &Path, a: &str, b: &str) -> Result<String> {
    let s = run(
        p,
        None,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            a,
            b,
            "--",
        ],
    )?;
    if s.len() > 256000 || s.contains("Binary files ") || s.contains("Subproject commit ") {
        return Err("Large, binary or submodule changes require manual Git review".into());
    }
    Ok(s)
}
pub fn evidence(p: &Path, base: &str) -> Result<String> {
    diff(p, base, &snapshot(p)?)
}
fn clean(p: &Path) -> Result<String> {
    if !git(p, &["status", "--porcelain", "--untracked-files=all"])?.is_empty() {
        return Err("Commit or stash target changes before integration".into());
    }
    git(p, &["rev-parse", "HEAD"])
}
fn commit(p: &Path, tree: &str, parent: &str, msg: &str) -> Result<String> {
    git(p, &["commit-tree", tree, "-p", parent, "-m", msg])
}
fn advance(p: &Path, head: &str, next: &str) -> Result<()> {
    if clean(p)? != head {
        return Err("Target changed during review".into());
    }
    git(p, &["merge", "--ff-only", "--no-overwrite-ignore", next])?;
    Ok(())
}
pub fn review(
    p: &Path,
    w: &Path,
    branch: &str,
    base: &str,
    approval: Option<&str>,
    undo: Option<&str>,
) -> Result<Value> {
    let _guard = LOCK.lock().map_err(|_| "Review unavailable")?;
    if !branch.starts_with("cockpit/swarm/")
        || git(w, &["branch", "--show-current"])? != branch
        || git(
            p,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )? != git(
            w,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?
    {
        return Err("Worker checkout no longer matches".into());
    }
    let head = clean(p)?;
    let target = git(p, &["symbolic-ref", "--short", "HEAD"])
        .map_err(|_| "Review on a named target branch")?;
    if target.starts_with("cockpit/swarm/") {
        return Err("Cannot integrate into a worker branch".into());
    }
    let label = format!("Cockpit integration {branch}");
    if let Some(expected) = undo {
        if head != expected || git(p, &["log", "-1", "--format=%s"])? != label {
            return Err("Only the current integration can be reverted".into());
        }
        let tree = git(p, &["rev-parse", "HEAD^1^{tree}"])?;
        let next = commit(p, &tree, &head, "Revert Cockpit integration")?;
        advance(p, &head, &next)?;
        return Ok(json!({"reverted":next}));
    }
    git(p, &["merge-base", "--is-ancestor", base, &head])?;
    let tree = snapshot(w)?;
    let checkpoint = commit(p, &tree, base, "Cockpit review checkpoint")?;
    let merged = git(p, &["merge-tree", "--write-tree", &head, &checkpoint])?;
    let patch = diff(p, &head, &merged)?;
    let key = format!("{head}/{tree}/{merged}/{target}");
    if let Some(token) = approval {
        if token != key || patch.is_empty() {
            return Err("Changes are stale or empty. Review again.".into());
        }
        let next = commit(p, &merged, &head, &label)?;
        git(
            p,
            &[
                "update-ref",
                &format!("refs/cockpit/checkpoints/{next}"),
                &checkpoint,
            ],
        )?;
        advance(p, &head, &next)?;
        return Ok(json!({"integrated":next,"target":target}));
    }
    Ok(
        json!({"patch":patch,"target":target,"approval":key,"head":head,"undo":git(p,&["log","-1","--format=%s"])?==label}),
    )
}
#[test]
fn stale_and_conflicting_edits_are_retained() {
    let temp = std::env::temp_dir().join(crate::store::new_id());
    std::fs::create_dir(&temp).unwrap();
    let p = temp.as_path();
    let worker = p.with_extension("worker");
    let branch = "cockpit/swarm/test/worker-1";
    git(p, &["init"]).unwrap();
    std::fs::write(p.join("file"), "old\n").unwrap();
    git(p, &["add", "."]).unwrap();
    git(p, &["commit", "-m", "base"]).unwrap();
    let base = clean(p).unwrap();
    git(
        p,
        &["worktree", "add", "-b", branch, worker.to_str().unwrap()],
    )
    .unwrap();
    let r =
        |token: Option<&str>, undo: Option<&str>| review(p, &worker, branch, &base, token, undo);
    std::fs::write(worker.join("file"), "new\n").unwrap();
    let a = r(None, None).unwrap();
    let original = git(p, &["branch", "--show-current"]).unwrap();
    git(p, &["checkout", "-b", "other-target"]).unwrap();
    assert!(r(a["approval"].as_str(), None).is_err());
    git(p, &["checkout", &original]).unwrap();
    std::fs::write(worker.join("added"), "also\n").unwrap();
    assert!(r(a["approval"].as_str(), None).is_err());
    let b = r(None, None).unwrap();
    assert!(b["patch"].as_str().unwrap().contains("+also"));
    let c = r(b["approval"].as_str(), None).unwrap();
    assert!(p.join("added").exists());
    std::fs::write(worker.join("file"), "conflict\n").unwrap();
    assert!(r(None, None).is_err());
    r(None, c["integrated"].as_str()).unwrap();
    assert!(!p.join("added").exists());
    assert_eq!(
        git(p, &["rev-parse", "HEAD^{tree}"]).unwrap(),
        git(p, &["rev-parse", &format!("{base}^{{tree}}")]).unwrap()
    );
    assert!(worker.join("added").exists());
    git(
        p,
        &["worktree", "remove", "--force", worker.to_str().unwrap()],
    )
    .unwrap();
    std::fs::remove_dir_all(p).unwrap();
}
