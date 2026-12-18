//! Review worker changes without disturbing either checkout's index.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::Mutex,
};
type Result<T> = std::result::Result<T, String>;
static LOCK: Mutex<()> = Mutex::new(());
pub const MAX_MANIFEST_DIFF_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeManifest {
    pub worker_name: String,
    pub worktree_path: PathBuf,
    pub branch: String,
    pub base_commit: String,
    pub changed_files: Vec<String>,
    pub new_files: Vec<String>,
    pub deleted_files: Vec<String>,
    pub diff_stat: String,
    pub total_diff_bytes: usize,
    pub diff_truncated: bool,
    pub full_diff: Option<String>,
    pub unreadable_or_binary_files: Vec<String>,
}

fn run_bytes(root: &Path, index: Option<&Path>, args: &[&str]) -> Result<Vec<u8>> {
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
    Ok(out.stdout)
}

fn run(root: &Path, index: Option<&Path>, args: &[&str]) -> Result<String> {
    let stdout = run_bytes(root, index, args)?;
    String::from_utf8(stdout).map_err(|_| "Cannot review non-UTF8 output".into())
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

/// Inspects a worker's Git worktree read-only using a temporary index without modifying `.git/index`.
pub fn inspect_worktree(
    worker_name: &str,
    worktree_path: &Path,
    branch: &str,
    base_commit: &str,
) -> Result<WorktreeManifest> {
    let tree = snapshot(worktree_path)?;
    let name_status = run_bytes(
        worktree_path,
        None,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--name-status",
            "-z",
            base_commit,
            &tree,
            "--",
        ],
    )?;

    let mut changed_files = Vec::new();
    let mut new_files = Vec::new();
    let mut deleted_files = Vec::new();
    let mut parts = name_status
        .split(|&b| b == 0)
        .filter(|slice| !slice.is_empty());
    while let Some(status_bytes) = parts.next() {
        let Some(path_bytes) = parts.next() else {
            break;
        };
        let status = String::from_utf8_lossy(status_bytes);
        let path = String::from_utf8_lossy(path_bytes).into_owned();
        if status.starts_with('A') {
            new_files.push(path);
        } else if status.starts_with('D') {
            deleted_files.push(path);
        } else {
            changed_files.push(path);
        }
    }

    let mut special_files = BTreeSet::new();
    let numstat = run_bytes(
        worktree_path,
        None,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--numstat",
            "-z",
            base_commit,
            &tree,
            "--",
        ],
    )?;
    for entry in numstat.split(|&b| b == 0).filter(|slice| !slice.is_empty()) {
        let text = String::from_utf8_lossy(entry);
        let mut fields = text.splitn(3, '\t');
        if let (Some("-"), Some("-"), Some(path)) = (fields.next(), fields.next(), fields.next()) {
            special_files.insert(path.to_owned());
        }
    }

    for rel in changed_files.iter().chain(new_files.iter()) {
        match std::fs::read(worktree_path.join(rel)) {
            Ok(bytes) => {
                if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
                    special_files.insert(rel.clone());
                }
            }
            Err(_) => {
                special_files.insert(rel.clone());
            }
        }
    }

    let diff_stat_bytes = run_bytes(
        worktree_path,
        None,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--stat=120,100",
            base_commit,
            &tree,
            "--",
        ],
    )?;
    let diff_stat = String::from_utf8_lossy(&diff_stat_bytes)
        .trim_end()
        .to_owned();

    let diff_bytes = run_bytes(
        worktree_path,
        None,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            base_commit,
            &tree,
            "--",
        ],
    )?;
    let total_diff_bytes = diff_bytes.len();
    let diff_truncated = total_diff_bytes > MAX_MANIFEST_DIFF_BYTES;
    let full_diff = if diff_bytes.is_empty() {
        None
    } else {
        let slice = &diff_bytes[..total_diff_bytes.min(MAX_MANIFEST_DIFF_BYTES)];
        Some(String::from_utf8_lossy(slice).into_owned())
    };

    Ok(WorktreeManifest {
        worker_name: worker_name.to_owned(),
        worktree_path: worktree_path.to_path_buf(),
        branch: branch.to_owned(),
        base_commit: base_commit.to_owned(),
        changed_files,
        new_files,
        deleted_files,
        diff_stat,
        total_diff_bytes,
        diff_truncated,
        full_diff,
        unreadable_or_binary_files: special_files.into_iter().collect(),
    })
}

/// Safely reads a UTF-8 file from inside `worktree_path`, blocking `..` traversal and `.git/` reads.
pub fn inspect_worktree_file(
    worktree_path: &Path,
    rel_path: &str,
    max_bytes: usize,
) -> Result<String> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Invalid relative file path".into());
    }
    let normalized = trimmed.replace('\\', "/");
    let candidate = Path::new(&normalized);
    if candidate.is_absolute() {
        return Err("Absolute paths are not allowed".into());
    }
    let mut clean_rel = PathBuf::new();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => {
                if part.to_string_lossy().eq_ignore_ascii_case(".git") {
                    return Err("Access to .git is not allowed".into());
                }
                clean_rel.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("Path traversal outside the worktree is not allowed".into());
            }
        }
    }
    if clean_rel.as_os_str().is_empty() {
        return Err("File path must reference a file inside the worktree".into());
    }

    let canon_root = std::fs::canonicalize(worktree_path)
        .map_err(|e| format!("Worktree unavailable: {e}"))?;
    let canon_target = std::fs::canonicalize(canon_root.join(&clean_rel))
        .map_err(|e| format!("Cannot access file '{}': {e}", clean_rel.display()))?;
    let Ok(rel_canon) = canon_target.strip_prefix(&canon_root) else {
        return Err("Path traversal outside the worktree is not allowed".into());
    };
    if rel_canon
        .components()
        .any(|c| matches!(c, Component::Normal(p) if p.to_string_lossy().eq_ignore_ascii_case(".git")))
    {
        return Err("Access to .git is not allowed".into());
    }
    if !canon_target.is_file() {
        return Err("Target path is not a regular file".into());
    }

    let bytes = std::fs::read(&canon_target)
        .map_err(|e| format!("Cannot read file '{}': {e}", clean_rel.display()))?;
    if bytes.contains(&0) {
        return Err("Binary files cannot be read as text".into());
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| "Non-UTF8 files cannot be read as text".to_string())?;
    if text.len() <= max_bytes {
        return Ok(text.to_owned());
    }
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(format!("{}\n... [truncated]", &text[..end]))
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

#[test]
fn inspect_worktree_reports_modified_new_deleted_binary_and_blocks_traversal() {
    let temp = std::env::temp_dir().join(crate::store::new_id());
    std::fs::create_dir(&temp).unwrap();
    let p = temp.as_path();
    let worker = p.with_extension("worker");
    let branch = "cockpit/swarm/test/worker-inspect";
    git(p, &["init"]).unwrap();
    std::fs::write(p.join("keep.txt"), "before\n").unwrap();
    std::fs::write(p.join("drop.txt"), "remove me\n").unwrap();
    git(p, &["add", "."]).unwrap();
    git(p, &["commit", "-m", "base"]).unwrap();
    let base = clean(p).unwrap();
    git(
        p,
        &["worktree", "add", "-b", branch, worker.to_str().unwrap()],
    )
    .unwrap();

    std::fs::write(worker.join("keep.txt"), "after\n").unwrap();
    std::fs::write(worker.join("untracked.txt"), "brand new\n").unwrap();
    std::fs::write(worker.join("blob.bin"), [0u8, 159, 146, 150]).unwrap();
    std::fs::remove_file(worker.join("drop.txt")).unwrap();

    let manifest = inspect_worktree("worker-1", &worker, branch, &base).unwrap();
    assert_eq!(manifest.worker_name, "worker-1");
    assert_eq!(manifest.branch, branch);
    assert_eq!(manifest.base_commit, base);
    assert_eq!(manifest.changed_files, vec!["keep.txt"]);
    assert_eq!(
        manifest.new_files,
        vec!["blob.bin".to_string(), "untracked.txt".to_string()]
    );
    assert_eq!(manifest.deleted_files, vec!["drop.txt"]);
    assert_eq!(manifest.unreadable_or_binary_files, vec!["blob.bin"]);
    assert!(!manifest.diff_truncated);
    assert!(manifest.total_diff_bytes > 0);
    let diff = manifest.full_diff.as_deref().unwrap();
    assert!(diff.contains("+after") && diff.contains("+brand new") && diff.contains("-remove me"));
    assert!(manifest.diff_stat.contains("keep.txt"));

    // Untracked/new and modified files are readable; traversal and .git are blocked.
    assert_eq!(
        inspect_worktree_file(&worker, "untracked.txt", 1024).unwrap(),
        "brand new\n"
    );
    assert_eq!(
        inspect_worktree_file(&worker, "untracked.txt", 5).unwrap(),
        "brand\n... [truncated]"
    );
    assert!(inspect_worktree_file(&worker, "../outside.txt", 1024).is_err());
    assert!(inspect_worktree_file(&worker, ".git", 1024).is_err());
    assert!(inspect_worktree_file(&worker, ".git/HEAD", 1024).is_err());
    assert!(inspect_worktree_file(&worker, "blob.bin", 1024).is_err());

    // Original index/status in worker worktree was not disturbed by inspect_worktree.
    let status = git(&worker, &["status", "--porcelain"]).unwrap();
    assert!(status.contains("?? untracked.txt"));
    assert!(status.contains(" D drop.txt"));
    assert!(status.contains(" M keep.txt"));

    let _ = git(
        p,
        &["worktree", "remove", "--force", worker.to_str().unwrap()],
    );
    let _ = std::fs::remove_dir_all(p);
    let _ = std::fs::remove_dir_all(&worker);
}
