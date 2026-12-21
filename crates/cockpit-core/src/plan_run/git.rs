//! Turn a completed detached workflow into one local commit. Only publish
//! moves a branch. Checkpointing uses a private index. Cleanup can advance
//! a detached worker to the published commit without writing any files.
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

type Result<T> = std::result::Result<T, String>;
const MIB: usize = 1024 * 1024;
const FILE_LIMIT: usize = 8 * MIB;
const TREE_LIMIT: usize = 64 * MIB;
const ENTRY_LIMIT: usize = 10_000;

fn io(error: std::io::Error) -> String {
    format!("Local plan workspace: {error}")
}

fn git(repo: &Path, args: &[&str], input: &[u8], limit: usize) -> Result<Vec<u8>> {
    with_index(repo, None, args, input, limit)
}

// Checkout and checkpoint must agree on Git settings. In particular, a system
// core.autocrlf=true must not turn an untouched file into a stack edit.
pub(crate) fn stack_git() -> Command {
    let mut command = Command::new("git");
    command.env_clear();
    for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Cockpit")
        .env("GIT_AUTHOR_EMAIL", "local@cockpit.invalid")
        .env("GIT_COMMITTER_NAME", "Cockpit")
        .env("GIT_COMMITTER_EMAIL", "local@cockpit.invalid")
        .args([
            "--no-replace-objects",
            "-c",
            &format!("core.hooksPath={null}"),
            "-c",
            "core.fsmonitor=false",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "gc.auto=0",
            "-c",
            "submodule.recurse=false",
            "-c",
            "core.splitIndex=false",
        ]);
    command
}

fn with_index(
    repo: &Path,
    index: Option<&Path>,
    args: &[&str],
    input: &[u8],
    limit: usize,
) -> Result<Vec<u8>> {
    let mut command = stack_git();
    command.current_dir(repo);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(io)?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap().take((limit + 1) as u64);
    let mut bytes = Vec::new();
    let (read, sent) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input));
        let read = stdout.read_to_end(&mut bytes);
        if read.is_err() || bytes.len() > limit {
            let _ = child.kill();
        }
        (read, writer.join().unwrap())
    });
    let status = child.wait().map_err(io)?;
    read.map_err(io)?;
    if bytes.len() > limit {
        return Err(format!(
            "Git {} exceeded the local plan output limit",
            args[0]
        ));
    }
    if !status.success() {
        return Err(format!("Local git {} failed", args[0]));
    }
    sent.map_err(io)?;
    Ok(bytes)
}

fn text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| "Local plans require UTF-8 paths and diffs".into())
}

fn oid(s: &str) -> Result<&str> {
    if !matches!(s.len(), 40 | 64) || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Expected a full Git object ID".into());
    }
    Ok(s)
}

fn object(repo: &Path, args: &[&str], input: &[u8]) -> Result<String> {
    Ok(oid(text(git(repo, args, input, 128)?)?.trim())?.to_owned())
}

pub fn repo_key(repo: &Path) -> Result<String> {
    let paths = text(git(
        repo,
        &["rev-parse", "--show-toplevel", "--git-common-dir"],
        &[],
        16384,
    )?)?;
    let mut paths = paths.lines();
    if repo.canonicalize().map_err(io)?
        != Path::new(paths.next().ok_or("Missing Git workspace")?)
            .canonicalize()
            .map_err(io)?
    {
        return Err("Select the Git workspace root".into());
    }
    let common = repo.join(paths.next().ok_or("Missing Git directory")?);
    if paths.next().is_some() {
        return Err("Invalid workspace path".into());
    }
    common
        .canonicalize()
        .map_err(io)?
        .into_os_string()
        .into_string()
        .map_err(|_| "Invalid Git directory".into())
}

pub fn head(repo: &Path) -> Result<String> {
    object(repo, &["rev-parse", "--verify", "HEAD^{commit}"], &[])
}

pub fn validate_branch(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 200
        || name.starts_with('-')
        || name.starts_with("refs/")
        || name.eq_ignore_ascii_case("HEAD")
        || name.contains("..")
        || name.ends_with('.')
        || name
            .split('/')
            .any(|c| c.is_empty() || c.starts_with('.') || c.ends_with(".lock"))
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-/".contains(&c))
    {
        return Err("Use a simple local branch name, for example plan/first".into());
    }
    Ok(())
}

pub fn tip(repo: &Path, branch: &str) -> Result<Option<String>> {
    validate_branch(branch)?;
    let name = format!("refs/heads/{branch}");
    let refs = text(git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(symref)",
            "refs/heads/",
        ],
        &[],
        MIB,
    )?)?;
    let prefix = format!("{name} ");
    for line in refs.lines() {
        if let Some(id) = line.strip_prefix(&prefix) {
            return oid(id.trim_end()).map(|s| Some(s.to_owned()));
        }
        let (other, _) = line.split_once(' ').ok_or("Malformed local reference")?;
        if Path::new(other).starts_with(&name) || Path::new(&name).starts_with(other) {
            return Err("Choose a branch without an existing parent or child reference".into());
        }
    }
    Ok(None)
}

fn safe_path(path: &str) -> Result<()> {
    if path.len() > 1024
        || path.chars().any(char::is_control)
        || path.contains(['\\', ':', '*', '?'])
        || path.split('/').count() > 64
    {
        return Err("Invalid local plan path".into());
    }
    for part in path.split('/') {
        let p = part.to_ascii_lowercase();
        if p.is_empty()
            || p.ends_with(['.', ' '])
            || p.starts_with(' ')
            || p.starts_with("git~")
            || matches!(
                p.as_str(),
                ".git"
                    | ".gitmodules"
                    | ".ssh"
                    | ".gnupg"
                    | ".aws"
                    | ".kube"
                    | ".netrc"
                    | "_netrc"
                    | ".npmrc"
                    | ".pypirc"
                    | ".git-credentials"
                    | ".envrc"
                    | ".docker"
                    | ".vault"
                    | ".secrets"
                    | "secrets.json"
                    | "secrets.yml"
                    | "secrets.yaml"
                    | "credentials"
                    | "credentials.json"
                    | "auth.json"
                    | "id_rsa"
                    | "id_ed25519"
                    | "id_dsa"
                    | "id_ecdsa"
            )
            || p == ".env"
            || (p.starts_with(".env.")
                && !matches!(p.as_str(), ".env.example" | ".env.sample" | ".env.template"))
            || [".pem", ".p12", ".pfx", ".key", ".jks", ".keystore"]
                .iter()
                .any(|s| p.ends_with(s))
        {
            return Err("Unsafe path or credential file in the local plan workspace".into());
        }
    }
    Ok(())
}

/// The entire isolated tree is explicit on the wire. A missing or blank
/// list, a malformed path or a mixed selection never expands permission.
pub(crate) fn whole_project(allowed: &[String]) -> bool {
    matches!(allowed, [path] if path == ".")
}

/// Scope entries are literal file or directory names. Never evaluate globs,
/// pathspecs or instructions from Markdown as permissions.
pub fn validate_scope(allowed: &[String]) -> Result<()> {
    if whole_project(allowed) {
        return Ok(());
    }
    if allowed.is_empty() {
        return Err("Choose the project or at least one specific file or directory".into());
    }
    for path in allowed {
        safe_path(path.strip_suffix('/').unwrap_or(path))?;
    }
    Ok(())
}

/// A linked worktree has a back reference from the same Git directory. Do
/// not accept a second clone, a plain directory, a switched branch or a
/// different history, even if its files happen to match.
pub(super) fn detached(repo: &Path, worktree: &Path, base: &str) -> Result<String> {
    oid(base)?;
    let marker = worktree.join(".git");
    if !worktree.symlink_metadata().map_err(io)?.is_dir()
        || !marker.symlink_metadata().map_err(io)?.is_file()
        || repo.canonicalize().map_err(io)? == worktree.canonicalize().map_err(io)?
        || repo_key(repo)? != repo_key(worktree)?
    {
        return Err("Expected a separate linked checkout of this repository".into());
    }
    let admin = text(git(
        worktree,
        &["rev-parse", "--absolute-git-dir"],
        &[],
        8192,
    )?)?;
    let admin = Path::new(admin.trim_end());
    let back = fs::read_to_string(admin.join("gitdir")).map_err(io)?;
    if admin.join(back.trim_end()).canonicalize().map_err(io)?
        != marker.canonicalize().map_err(io)?
        || text(git(
            worktree,
            &["rev-parse", "--symbolic-full-name", "HEAD"],
            &[],
            1024,
        )?)?
        .trim()
            != "HEAD"
    {
        return Err("The workflow checkout is no longer detached".into());
    }
    let tip = head(worktree)?;
    git(repo, &["merge-base", "--is-ancestor", base, &tip], &[], 128)
        .map_err(|_| "The workflow left its approved starting commit")?;
    // The temporary index must represent a complete working tree. A sparse
    // checkout would turn skipped paths into unintended deletions. Never invoke
    // a repository's custom clean/smudge commands while inspecting a result.
    let keys = text(git(
        worktree,
        &["config", "--name-only", "--list", "-z"],
        &[],
        MIB,
    )?)?;
    if keys
        .split('\0')
        .any(|key| key.starts_with("filter.") || key == "core.sparsecheckout")
    {
        return Err("Custom Git filters and sparse checkouts require manual review".into());
    }
    if !git(worktree, &["ls-files", "--unmerged", "-z"], &[], MIB)?.is_empty() {
        return Err("Resolve the workflow checkout's conflicts before saving".into());
    }
    Ok(tip)
}

struct PrivateIndex(PathBuf);
impl Drop for PrivateIndex {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl PrivateIndex {
    fn new() -> Result<Self> {
        let path = env::temp_dir().join(format!("cockpit-index-{}", uuid::Uuid::now_v7()));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(false).create(&path).map_err(io)?;
        Ok(Self(path))
    }

    fn run(&self, cwd: &Path, args: &[&str], input: &[u8]) -> Result<String> {
        text(with_index(
            cwd,
            Some(&self.0.join("index")),
            args,
            input,
            4 * MIB,
        )?)
    }
    fn matches_files(&self, worktree: &Path, tree: &str, include_ignored: bool) -> Result<bool> {
        self.run(
            worktree,
            &[
                "diff",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=none",
                tree,
                "--",
            ],
            &[],
        )?;
        let mut others = vec!["ls-files", "--others", "-z"];
        if !include_ignored {
            others.push("--exclude-standard");
        }
        Ok(self.run(worktree, &others, &[])?.is_empty())
    }
}

fn check_scope(path: &str, allowed: &[String]) -> Result<()> {
    safe_path(path)?;
    if !whole_project(allowed)
        && !allowed
            .iter()
            .any(|prefix| Path::new(path).starts_with(prefix))
    {
        return Err(format!("Edit outside the approved paths: {path}"));
    }
    Ok(())
}

fn check_edit(worktree: &Path, path: &str, allowed: &[String]) -> Result<u64> {
    check_scope(path, allowed)?;
    let mut current = worktree.to_owned();
    for part in path.split('/') {
        current.push(part);
        let meta = match current.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0), // deletion
            Err(e) => return Err(io(e)),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("Workflow edits cannot use reparse points".into());
            }
        }
        if meta.is_dir() {
            continue;
        }
        if !meta.is_file() || meta.len() > FILE_LIMIT as u64 {
            return Err(
                "Expected regular files up to 8 MiB, without links or special files".into(),
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 {
                return Err("Hard links require manual review".into());
            }
        }
        return Ok(meta.len());
    }
    Ok(0)
}

// Validate the actual tree, including both sides of renames and edits already
// committed by the workflow. Bound only the delta, never the full repository.
fn validate_diff(repo: &Path, base: &str, tree: &str, allowed: &[String]) -> Result<()> {
    let raw = text(git(
        repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "-r",
            "-z",
            base,
            tree,
            "--",
        ],
        &[],
        4 * MIB,
    )?)?;
    if raw.is_empty() {
        return Err("The workflow made no changes".into());
    }
    let mut records = raw.split_terminator('\0');
    let mut blobs = String::new();
    let mut changes = 0;
    while let Some(record) = records.next() {
        changes += 1;
        if changes > ENTRY_LIMIT {
            return Err("Too many files changed".into());
        }
        let path = records.next().ok_or("Missing Git path")?;
        check_scope(path, allowed)?;
        let fields: Vec<_> = record
            .trim_start_matches(':')
            .split_ascii_whitespace()
            .collect();
        let [a, b, old, new, _] = fields[..] else {
            return Err("Invalid Git change".into());
        };
        for (mode, id) in [(a, old), (b, new)] {
            match mode {
                "000000" => continue,
                "100644" | "100755" => {}
                _ => return Err("Changes to links and submodules require manual review".into()),
            }
            blobs.push_str(oid(id)?);
            blobs.push('\n');
        }
    }
    let data = git(
        repo,
        &["cat-file", "--batch"],
        blobs.as_bytes(),
        TREE_LIMIT + 256 * changes,
    )?;
    let mut rest = data.as_slice();
    for id in blobs.lines() {
        let line = rest
            .iter()
            .position(|&b| b == b'\n')
            .ok_or("Missing Git blob")?;
        let header = std::str::from_utf8(&rest[..line]).map_err(|_| "Invalid Git blob")?;
        let len: usize = header
            .strip_prefix(&format!("{id} blob "))
            .and_then(|s| s.parse().ok())
            .ok_or("Missing local Git blob")?;
        rest = &rest[line + 1..];
        if len > FILE_LIMIT || rest.get(len) != Some(&b'\n') {
            return Err("Expected Git files up to 8 MiB".into());
        }
        if rest[..len].contains(&0) || std::str::from_utf8(&rest[..len]).is_err() {
            return Err("Binary changes require manual review".into());
        }
        rest = &rest[len + 1..];
    }
    Ok(())
}

/// Keep commits made inside the workflow as evidence in its detached checkout.
/// The candidate has a single parent, the approved base, and no public ref.
/// The final filesystem wins over partially staged edits. Preserve ignored files
/// and both real indexes exactly as the workflow left them.
pub fn prepare_worktree(
    repo: &Path,
    base: &str,
    worktree: &Path,
    allowed: &[String],
    title: &str,
) -> Result<String> {
    validate_scope(allowed)?;
    let tip = detached(repo, worktree, base)?;
    let index = candidate_index(worktree, &tip, allowed)?;
    let written = index.run(worktree, &["write-tree"], &[])?;
    let tree = oid(written.trim())?;
    validate_diff(repo, base, tree, allowed)?;
    if detached(repo, worktree, base)? != tip || !index.matches_files(worktree, tree, false)? {
        return Err("The workflow checkout changed while saving".into());
    }
    object(repo, &["commit-tree", tree, "-p", base], title.as_bytes())
}

// Review the same final filesystem that checkpointing uses, including new
// files. Never change the real index or pass a partial patch to the reviewer.
pub(crate) fn review_diff(
    repo: &Path,
    worktree: &Path,
    base: &str,
    allowed: &[String],
) -> Result<String> {
    validate_scope(allowed)?;
    let base = oid(base)?;
    let tip = detached(repo, worktree, base)?;
    let index = candidate_index(worktree, &tip, allowed)?;
    let written = index.run(worktree, &["write-tree"], &[])?;
    let tree = oid(written.trim())?;
    let patch = index.run(
        worktree,
        &[
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--text",
            base,
            "--",
        ],
        &[],
    )?;
    if patch.contains('\0') {
        return Err("Cannot review binary changes as a text patch".into());
    }
    if !patch.is_empty() {
        validate_diff(repo, base, tree, allowed)?;
    }
    if detached(repo, worktree, base)? != tip || !index.matches_files(worktree, tree, false)? {
        return Err("The workflow checkout changed while collecting the review diff".into());
    }
    Ok(patch)
}

fn candidate_index(worktree: &Path, tip: &str, allowed: &[String]) -> Result<PrivateIndex> {
    let index = PrivateIndex::new()?;
    index.run(worktree, &["read-tree", tip], &[])?;
    let mut paths = index.run(
        worktree,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "-z",
            tip,
            "--",
        ],
        &[],
    )?;
    paths.push_str(&index.run(
        worktree,
        &["ls-files", "--others", "--exclude-standard", "-z"],
        &[],
    )?);
    let mut total = 0;
    for (i, path) in paths.split_terminator('\0').enumerate() {
        total += check_edit(worktree, path, allowed)?;
        if total > TREE_LIMIT as u64 || i >= ENTRY_LIMIT {
            return Err("Workflow changes exceed the local checkpoint limits".into());
        }
    }
    if !paths.is_empty() {
        index.run(
            worktree,
            &[
                "add",
                "--all",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            paths.as_bytes(),
        )?;
    }
    Ok(index)
}

// A workflow can stage all, some or none of its edits. Every path in the
// real index must match either the starting point or the saved result. A
// third version exists only in the index and must never be discarded.
fn check_staging(worktree: &Path, base: &str, candidate: &str) -> Result<()> {
    let changed = |rev: &str| {
        git(
            worktree,
            &[
                "diff",
                "--cached",
                "--name-only",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=none",
                "-z",
                rev,
                "--",
            ],
            &[],
            4 * MIB,
        )
    };
    let from_base = changed(base)?;
    if !from_base.is_empty() {
        let staged: std::collections::HashSet<_> = from_base
            .split(|&b| b == 0)
            .filter(|p| !p.is_empty())
            .collect();
        if changed(candidate)?
            .split(|&b| b == 0)
            .any(|p| staged.contains(p))
        {
            return Err("Kept a separate staged version of the workflow edits".into());
        }
    }
    Ok(())
}

fn check_idle(worktree: &Path) -> Result<()> {
    let admin = text(git(
        worktree,
        &["rev-parse", "--absolute-git-dir"],
        &[],
        8192,
    )?)?;
    let admin = Path::new(admin.trim_end());
    for marker in [
        "locked",
        "index.lock",
        "HEAD.lock",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_START",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
    ] {
        if admin.join(marker).try_exists().map_err(io)? {
            return Err("Kept a locked checkout or unfinished Git operation".into());
        }
    }
    Ok(())
}

// A crash can land after Git removed the checkout but before the database
// recorded it. Missing files alone are not proof: a stale registration needs
// attention. Compare names conservatively even across path aliases (e.g. /tmp).
fn already_removed(repo: &Path, worktree: &Path) -> Result<bool> {
    match worktree.symlink_metadata() {
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(e)),
    }
    let name = worktree.file_name().ok_or("Missing checkout name")?;
    let listed = text(git(
        repo,
        &["worktree", "list", "--porcelain", "-z"],
        &[],
        MIB,
    )?)?;
    let mut entries = listed
        .split('\0')
        .filter_map(|s| s.strip_prefix("worktree "));
    if entries.any(|p| Path::new(p).file_name() == Some(name)) {
        return Err("Missing checkout still has a Git registration".into());
    }
    Ok(true)
}

/// Retire only the detached checkout for this exact published checkpoint.
/// Never overwrite a file or force removal. Git does its own final dirty check.
pub fn cleanup(
    repo: &Path,
    worktree: &Path,
    base: &str,
    branch: &str,
    candidate: &str,
) -> Result<()> {
    oid(candidate)?;
    let published = || -> Result<bool> { Ok(tip(repo, branch)?.as_deref() == Some(candidate)) };
    if !published()? {
        return Err("The saved branch is missing or has moved".into());
    }
    if already_removed(repo, worktree)? {
        return Ok(());
    }
    let original = detached(repo, worktree, base)?;
    check_idle(worktree)?;
    // Status can silently ignore assume-unchanged and skip-worktree paths.
    let tracked = git(worktree, &["ls-files", "-v", "-z"], &[], 16 * MIB)?;
    if object(
        repo,
        &["rev-parse", "--verify", &format!("{candidate}^")],
        &[],
    )? != base
        || tracked
            .split(|&b| b == 0)
            .any(|e| !e.is_empty() && !e.starts_with(b"H "))
    {
        return Err("Kept the workflow checkout. Confirm its saved branch and index.".into());
    }

    // Compare the files to the published result using a fresh index, not the
    // pre-workflow HEAD. Omitting --exclude-standard catches ignored output too.
    let index = PrivateIndex::new()?;
    index.run(worktree, &["read-tree", candidate], &[])?;
    if !index.matches_files(worktree, candidate, true)? {
        return Err("Kept extra files in the workflow checkout".into());
    }

    let expected = if original == base {
        check_staging(worktree, base, candidate)?;
        if detached(repo, worktree, base)? != base || !published()? {
            return Err("Workflow checkout or saved branch moved".into());
        }
        // Two-tree merge in the worker index only (-i, never -u). Git refuses
        // conflicting staged edits. The conditional HEAD update cannot move a
        // branch. A late filesystem edit still blocks normal worktree removal.
        git(
            worktree,
            &["read-tree", "-i", "-m", base, candidate],
            &[],
            MIB,
        )?;
        git(
            worktree,
            &[
                "diff",
                "--cached",
                "--quiet",
                "--ignore-submodules=none",
                candidate,
                "--",
            ],
            &[],
            MIB,
        )?;
        if detached(repo, worktree, base)? != base {
            return Err("Workflow checkout moved".into());
        }
        git(
            worktree,
            &["update-ref", "--no-deref", "HEAD", candidate, base],
            &[],
            MIB,
        )?;
        candidate
    } else {
        // A workflow that made its own commits must already be clean and at
        // the saved tree. Never move it over any distinct detached work.
        git(
            worktree,
            &[
                "diff",
                "--quiet",
                "--ignore-submodules=none",
                &original,
                candidate,
                "--",
            ],
            &[],
            MIB,
        )?;
        &original
    };
    check_idle(worktree)?;
    if detached(repo, worktree, base)? != expected
        || !published()?
        || !git(
            worktree,
            &[
                "status",
                "--porcelain=v1",
                "--ignored",
                "--untracked-files=all",
                "--ignore-submodules=none",
                "-z",
            ],
            &[],
            MIB,
        )?
        .is_empty()
    {
        return Err("Kept the workflow checkout because it contains work or local outputs".into());
    }
    let absolute = worktree.canonicalize().map_err(io)?;
    let path = absolute.to_str().ok_or("Invalid checkout path")?;
    git(repo, &["worktree", "remove", "--", path], &[], MIB)?;
    Ok(())
}

/// Compare and set a local branch in the same reference transaction as the
/// prerequisite checks. Never force-update or touch a checked-out branch.
pub fn publish(
    repo: &Path,
    branch: &str,
    expected: Option<&str>,
    commit: &str,
    parents: &[(String, String)],
) -> Result<()> {
    validate_branch(branch)?;
    oid(commit)?;
    let target = format!("refs/heads/{branch}");
    let worktrees = git(repo, &["worktree", "list", "--porcelain", "-z"], &[], MIB)?;
    if worktrees
        .split(|&b| b == 0)
        .any(|line| line.eq_ignore_ascii_case(format!("branch {target}").as_bytes()))
    {
        return Err("The plan branch is checked out. Choose an unused branch".into());
    }
    if tip(repo, branch)?.as_deref() != expected {
        return Err("The plan branch moved".into());
    }
    let mut txn = String::new();
    let parent = object(repo, &["rev-parse", "--verify", &format!("{commit}^")], &[])?;
    if let Some(base) = expected.or_else(|| parents.last().map(|(_, id)| id.as_str())) {
        if parent != oid(base)? {
            return Err("The candidate is not based on the expected commit".into());
        }
    } else {
        // The first slice starts at the approved HEAD. Include that comparison
        // in the same transaction as creating the first branch.
        txn.push_str(&format!("verify HEAD {parent}\n"));
    }
    for (name, id) in parents {
        validate_branch(name)?;
        txn.push_str(&format!(
            "option no-deref\nverify refs/heads/{name} {}\n",
            oid(id)?
        ));
    }
    if let Some(old) = expected {
        txn.push_str(&format!(
            "option no-deref\nupdate {target} {commit} {old}\n"
        ));
    } else {
        txn.push_str(&format!("option no-deref\ncreate {target} {commit}\n"));
    }
    git(repo, &["update-ref", "--stdin"], txn.as_bytes(), 1024)
        .map_err(|_| "The plan or prerequisite branch moved or could not be saved".to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkout(repo: &Path, base: &str, dest: &Path) {
        git(
            repo,
            &[
                "worktree",
                "add",
                "--detach",
                "-q",
                dest.to_str().unwrap(),
                base,
            ],
            &[],
            4096,
        )
        .unwrap();
    }

    fn contents(repo: &Path, commit: &str, path: &str) -> String {
        text(
            git(
                repo,
                &["cat-file", "blob", &format!("{commit}:{path}")],
                &[],
                4096,
            )
            .unwrap(),
        )
        .unwrap()
    }

    fn record(repo: &Path) {
        git(repo, &["add", "--all"], &[], 128).unwrap();
        git(repo, &["commit", "-qm", "workflow work"], &[], 128).unwrap();
    }

    struct Fixture {
        root: PathBuf,
        repo: PathBuf,
        base: String,
        source: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = env::temp_dir().join(format!("cockpit-plan-git-{}", uuid::Uuid::now_v7()));
            fs::create_dir(&root).unwrap();
            let repo = root.join("repo");
            fs::create_dir(&repo).unwrap();
            git(&repo, &["init", "-b", "main"], &[], 4096).unwrap();
            fs::create_dir(repo.join("src")).unwrap();
            fs::write(repo.join(".gitignore"), "target/\n").unwrap();
            fs::write(repo.join("src/file"), "original\n").unwrap();
            fs::write(repo.join("readme"), "docs\n").unwrap();
            git(&repo, &["add", "."], &[], 128).unwrap();
            git(&repo, &["commit", "-q", "-m", "base"], &[], 128).unwrap();
            let base = head(&repo).unwrap();
            fs::write(repo.join("readme"), "staged\n").unwrap();
            git(&repo, &["add", "readme"], &[], 128).unwrap();
            fs::write(repo.join(".env"), "ignore\n").unwrap();
            let source = root.join("worktree");
            checkout(&repo, &base, &source);
            Self {
                root,
                repo,
                base,
                source,
            }
        }

        fn candidate(&self) -> Result<String> {
            prepare_worktree(
                &self.repo,
                &self.base,
                &self.source,
                &["src/".to_owned()],
                "first",
            )
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn linked_workflows_preserve_head_index_and_verified_parent() {
        let f = Fixture::new();
        let repo = &f.repo;
        assert!(!f.source.join(".env").exists());
        assert_eq!(fs::read(f.source.join("readme")).unwrap(), b"docs\n");

        assert!(repo_key(&repo.join("src")).is_err());
        let index = fs::read(repo.join(".git/index")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let hook = repo.join(".git/hooks/reference-transaction");
            fs::write(&hook, b"#!/bin/sh\nexit 1\n").unwrap();
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(f.source.join("src/file"), "first\n").unwrap();
        let first = f.candidate().unwrap();
        assert_eq!(tip(repo, "one").unwrap(), None);
        assert!(publish(repo, "main", Some(&f.base), &first, &[]).is_err());
        publish(repo, "one", None, &first, &[]).unwrap();
        assert!(publish(repo, "one", None, &first, &[]).is_err());
        let later = f.root.join("second");
        checkout(repo, &first, &later);
        assert_eq!(fs::read(later.join("src/file")).unwrap(), b"first\n");
        fs::create_dir(later.join("src/nested")).unwrap();
        fs::write(later.join("src/nested/new file"), "second\n").unwrap();
        let second = prepare_worktree(repo, &first, &later, &["src".to_owned()], "second").unwrap();
        assert!(publish(repo, "one", Some(&f.base), &second, &[]).is_err());
        publish(repo, "one", Some(&first), &second, &[]).unwrap();
        assert_eq!(contents(repo, &second, "src/nested/new file"), "second\n");
        assert!(publish(repo, "two", None, &second, &[("one".into(), first)]).is_err());
        assert_eq!(tip(repo, "two").unwrap(), None);
        let later = f.root.join("third");
        checkout(repo, &second, &later);
        fs::write(later.join("src/file"), "third\n").unwrap();
        let third = prepare_worktree(repo, &second, &later, &["src".to_owned()], "third").unwrap();
        publish(repo, "two", None, &third, &[("one".into(), second.clone())]).unwrap();
        assert_eq!(tip(repo, "one").unwrap().unwrap(), second);
        assert_eq!(tip(repo, "two").unwrap().unwrap(), third);
        assert_eq!(head(repo).unwrap(), f.base);
        assert_eq!(fs::read(repo.join(".git/index")).unwrap(), index);
        assert_eq!(fs::read(repo.join("src/file")).unwrap(), b"original\n");
    }

    #[test]
    fn siblings_share_identity_and_checked_out_branches_are_protected() {
        let f = Fixture::new();
        let sibling = f.root.join("sibling");
        git(
            &f.repo,
            &[
                "worktree",
                "add",
                "-qb",
                "active",
                sibling.to_str().unwrap(),
            ],
            &[],
            128,
        )
        .unwrap();
        assert_eq!(repo_key(&f.repo).unwrap(), repo_key(&sibling).unwrap());
        fs::write(f.source.join("src/file"), "candidate").unwrap();
        let id = f.candidate().unwrap();
        assert!(publish(&f.repo, "active", Some(&f.base), &id, &[]).is_err());
        assert!(tip(&f.repo, "active/nested").is_err());
        assert_eq!(head(&sibling).unwrap(), f.base);
    }

    #[test]
    fn competing_claims_cannot_overwrite_the_winner() {
        let f = Fixture::new();
        fs::write(f.source.join("src/file"), "left").unwrap();
        let left = f.candidate().unwrap();
        fs::write(f.source.join("src/file"), "right").unwrap();
        let right = f.candidate().unwrap();
        let branch = "plan/first";
        let won = std::thread::scope(|scope| {
            let a = scope.spawn(|| publish(&f.repo, branch, None, &left, &[]));
            let b = publish(&f.repo, branch, None, &right, &[]);
            let a = a.join().unwrap();
            assert_ne!(a.is_ok(), b.is_ok());
            a.is_ok()
        });
        assert_eq!(
            tip(&f.repo, branch).unwrap(),
            Some(if won { left } else { right })
        );
    }

    #[test]
    fn changing_the_base_invalidates_a_prepared_first_slice() {
        let f = Fixture::new();
        fs::write(f.source.join("src/file"), "edited").unwrap();
        let id = f.candidate().unwrap();
        git(&f.repo, &["commit", "-qm", "changed base"], &[], 128).unwrap();
        assert!(publish(&f.repo, "plan/first", None, &id, &[]).is_err());
        assert_eq!(tip(&f.repo, "plan/first").unwrap(), None);
    }

    #[test]
    fn review_diff_includes_commits_and_checks_their_scope() {
        let f = Fixture::new();
        fs::write(f.source.join("src/file"), "committed\n").unwrap();
        record(&f.source);
        fs::write(f.source.join("src/new"), "unstaged\n").unwrap();
        let patch = review_diff(&f.repo, &f.source, &f.base, &["src".into()]).unwrap();
        assert!(patch.contains("+committed") && patch.contains("+unstaged"));
        assert!(review_diff(&f.repo, &f.source, &f.base, &["src/new".into()]).is_err());
    }

    #[test]
    fn review_diff_contains_the_tail_and_new_files_without_staging() {
        let f = Fixture::new();
        let path = f.source.join("src/file");
        fs::write(&path, "intermediate\n").unwrap();
        git(&f.source, &["add", "src/file"], &[], 128).unwrap();
        let before = git(&f.source, &["ls-files", "--stage"], &[], 4096).unwrap();
        fs::write(
            path,
            format!("{}final assertion 🦀  \n", "a line\n".repeat(3000)),
        )
        .unwrap();
        fs::write(f.source.join("src/new"), "new regression\n").unwrap();
        let patch = review_diff(&f.repo, &f.source, &f.base, &["src".into()]).unwrap();
        assert!(patch.len() > 16 * 1024);
        assert!(patch.contains("+final assertion 🦀  \n"));
        assert!(patch.ends_with("+new regression\n"));
        assert!(!patch.contains("intermediate"));
        assert_eq!(
            before,
            git(&f.source, &["ls-files", "--stage"], &[], 4096).unwrap()
        );
        assert!(review_diff(&f.repo, &f.source, &f.base, &["src/file".into()]).is_err());
        fs::write(f.source.join(".env"), "private").unwrap();
        assert!(review_diff(&f.repo, &f.source, &f.base, &[".".into()]).is_err());
    }

    #[test]
    fn project_scope_accepts_related_changes_but_protects_metadata_and_secrets() {
        let f = Fixture::new();
        let project = [String::from(".")];
        let checkpoint = || prepare_worktree(&f.repo, &f.base, &f.source, &project, "local change");
        assert!(validate_scope(&[String::from("."), String::from("src")]).is_err());
        assert!(validate_scope(&[String::new()]).is_err());
        fs::create_dir(f.source.join("tests")).unwrap();
        fs::write(f.source.join("src/file"), "updated").unwrap();
        fs::write(f.source.join("tests/case"), "checks updated behavior").unwrap();
        fs::write(f.source.join("readme"), "new docs").unwrap();
        assert!(f.candidate().is_err());
        let sha = checkpoint().unwrap();

        for path in ["src/file", "tests/case", "readme"] {
            assert!(!contents(&f.repo, &sha, path).is_empty());
        }
        for path in [".netrc", "tests/.env", "credentials.json"] {
            fs::write(f.source.join(path), "hidden").unwrap();
            assert!(checkpoint().is_err());
            fs::remove_file(f.source.join(path)).unwrap();
        }
        assert_eq!(head(&f.repo).unwrap(), f.base);
    }

    #[test]
    fn rejects_unsafe_paths_empty_and_out_of_scope_edits() {
        let f = Fixture::new();
        assert!(validate_scope(&[]).is_err());
        for name in [
            "",
            "src/../x",
            "/root",
            "SRC/.GIT/index",
            "src/*",
            ".ssh/config",
            "file.pem",
            "auth.json",
            "src/.env.local",
            "a\\b",
        ] {
            assert!(validate_scope(&[name.to_owned()]).is_err(), "{name}");
        }
        for name in [
            "",
            "-q",
            "HEAD",
            "/bad",
            "branch.lock",
            "bad\nname",
            "../wrong",
            "a b",
        ] {
            assert!(validate_branch(name).is_err(), "{name}");
        }
        assert!(f.candidate().is_err());
        for name in [
            "src2",
            "readme",
            "src/.env",
            "src/.gitmodules",
            "src/credential.key",
        ] {
            let file = f.source.join(name);
            let old = fs::read(&file).ok();
            fs::write(&file, b"bad").unwrap();
            assert!(f.candidate().is_err(), "{name}");
            if let Some(old) = old {
                fs::write(file, old).unwrap()
            } else {
                fs::remove_file(file).unwrap()
            }
        }

        fs::write(f.source.join("src/file"), b"bin\0ary").unwrap();
        assert!(f.candidate().is_err());
    }

    #[test]
    fn squash_preserves_detached_commits_ignored_files_and_staged_changes() {
        let f = Fixture::new();
        let wd = &f.source;
        fs::write(wd.join("src/file"), "one").unwrap();
        record(wd);
        fs::write(wd.join("src/new file"), "two").unwrap();
        record(wd);
        let detached = head(wd).unwrap();
        fs::write(wd.join("src/staged"), "staged").unwrap();
        git(wd, &["add", "src/staged"], &[], 128).unwrap();
        fs::write(wd.join("src/new file"), "updated after commit").unwrap();
        fs::write(wd.join("src/unstaged"), "unstaged").unwrap();
        fs::create_dir(wd.join("target")).unwrap();
        fs::write(wd.join("target/.env"), "ignored").unwrap();
        let admin =
            text(git(wd, &["rev-parse", "--absolute-git-dir"], &[], 8192).unwrap()).unwrap();
        let index = Path::new(admin.trim()).join("index");
        let before = fs::read(&index).unwrap();
        let id = f.candidate().unwrap();
        assert_eq!(
            object(&f.repo, &["rev-parse", &format!("{id}^")], &[]).unwrap(),
            f.base
        );
        for (path, value) in [
            ("src/file", "one"),
            ("src/new file", "updated after commit"),
            ("src/staged", "staged"),
            ("src/unstaged", "unstaged"),
        ] {
            assert_eq!(contents(&f.repo, &id, path), value);
        }
        assert!(git(
            &f.repo,
            &["cat-file", "-e", &format!("{id}:target/.env")],
            &[],
            128
        )
        .is_err());
        assert_eq!(head(wd).unwrap(), detached);
        assert_eq!(before, fs::read(index).unwrap());
        assert!(cleanup(&f.repo, wd, &f.base, "one", &id).is_err());
        assert!(wd.join("target/.env").exists());
    }

    #[test]
    fn rejects_other_checkouts_and_moved_or_switched_workflow() {
        let f = Fixture::new();
        let other = Fixture::new();
        let project = [".".to_owned()];
        let save = |base: &str, dir: &Path| prepare_worktree(&f.repo, base, dir, &project, "save");
        fs::write(other.source.join("src/file"), "change").unwrap();
        assert!(save(&f.base, &other.source).is_err());
        assert!(save(&f.base, &f.repo).is_err());
        fs::write(f.source.join("src/file"), "change").unwrap();
        git(&f.repo, &["commit", "-qm", "moved"], &[], 128).unwrap();
        assert!(save(&head(&f.repo).unwrap(), &f.source).is_err());
        git(&f.source, &["switch", "-qc", "unexpected"], &[], 128).unwrap();
        assert!(save(&f.base, &f.source).is_err());
    }

    #[test]
    fn both_sides_of_renames_are_checked_even_when_already_committed() {
        let f = Fixture::new();
        fs::rename(f.source.join("readme"), f.source.join("src/docs")).unwrap();
        assert!(f.candidate().is_err());
        record(&f.source);
        assert!(f.candidate().is_err());
        fs::remove_file(f.source.join("src/file")).unwrap();
        let id = prepare_worktree(&f.repo, &f.base, &f.source, &[".".into()], "docs").unwrap();
        assert_eq!(contents(&f.repo, &id, "src/docs"), "docs\n");
        for path in ["src/file", "readme"] {
            assert!(git(
                &f.repo,
                &["cat-file", "-e", &format!("{id}:{path}")],
                &[],
                128
            )
            .is_err());
        }
    }

    #[test]
    fn cleanup_releases_saved_edits_without_touching_the_primary_index() {
        let f = Fixture::new();
        let wd = &f.source;
        let index = f.repo.join(".git/index");
        let before = fs::read(&index).unwrap();
        fs::write(wd.join("src/staged"), "staged").unwrap();
        git(wd, &["add", "src/staged"], &[], 128).unwrap();
        fs::write(wd.join("src/new file"), "new").unwrap();
        fs::remove_file(wd.join("src/file")).unwrap();
        let id = f.candidate().unwrap();
        publish(&f.repo, "one", None, &id, &[]).unwrap();
        let retire = || cleanup(&f.repo, wd, &f.base, "one", &id);
        // Neither a different branch with the right SHA nor a locked worktree
        // grants permission to advance the detached checkout.
        assert!(cleanup(&f.repo, wd, &f.base, "missing", &id).is_err());
        git(
            &f.repo,
            &["worktree", "lock", wd.to_str().unwrap()],
            &[],
            128,
        )
        .unwrap();
        assert!(retire().is_err());
        assert_eq!(head(wd).unwrap(), f.base);
        git(
            &f.repo,
            &["worktree", "unlock", wd.to_str().unwrap()],
            &[],
            128,
        )
        .unwrap();
        retire().unwrap();
        assert!(!wd.exists());
        assert_eq!(head(&f.repo).unwrap(), f.base);
        assert_eq!(fs::read(index).unwrap(), before);
        assert_eq!(contents(&f.repo, "one", "src/new file"), "new");
        assert_eq!(contents(&f.repo, "one", "src/staged"), "staged");
        assert!(git(&f.repo, &["cat-file", "-e", "one:src/file"], &[], 128).is_err());
    }

    #[test]
    fn a_missing_checkout_with_a_stale_registration_is_not_cleaned() {
        let f = Fixture::new();
        fs::rename(&f.source, f.root.join("moved")).unwrap();
        assert!(already_removed(&f.repo, &f.source).is_err());
    }

    #[test]
    fn cleanup_keeps_distinct_staged_edits_and_late_or_ignored_files() {
        let f = Fixture::new();
        let wd = &f.source;
        fs::write(wd.join("src/file"), "final").unwrap();
        let id = f.candidate().unwrap();
        publish(&f.repo, "one", None, &id, &[]).unwrap();
        let retire = || cleanup(&f.repo, wd, &f.base, "one", &id);
        fs::create_dir(wd.join("target")).unwrap();
        for file in ["src/extra", "target/ignored"] {
            fs::write(wd.join(file), "keep").unwrap();
            assert!(retire().is_err());
            assert_eq!(fs::read_to_string(wd.join(file)).unwrap(), "keep");
            assert_eq!(head(wd).unwrap(), f.base);
            fs::remove_file(wd.join(file)).unwrap();
        }
        fs::write(wd.join("src/file"), "late").unwrap();
        assert!(retire().is_err());
        git(wd, &["add", "src/file"], &[], 128).unwrap();
        fs::write(wd.join("src/file"), "final").unwrap();
        assert!(retire().is_err());
        assert_eq!(contents(wd, "", "src/file"), "late");
        assert_eq!(fs::read_to_string(wd.join("src/file")).unwrap(), "final");
        assert_eq!(head(wd).unwrap(), f.base);
    }

    #[test]
    fn cleanup_requires_exact_clean_checkpoint_without_ignored_outputs() {
        let f = Fixture::new();
        fs::write(f.source.join("src/file"), "updated").unwrap();
        record(&f.source);
        let id = f.candidate().unwrap();
        assert!(cleanup(&f.repo, &f.source, &f.base, "one", &id).is_err());
        publish(&f.repo, "one", None, &id, &[]).unwrap();
        fs::create_dir(f.source.join("target")).unwrap();
        fs::write(f.source.join("target/ignored"), "keep").unwrap();
        assert!(cleanup(&f.repo, &f.source, &f.base, "one", &id).is_err());
        fs::remove_file(f.source.join("target/ignored")).unwrap();
        fs::write(f.source.join("src/file"), "changed again").unwrap();
        assert!(cleanup(&f.repo, &f.source, &f.base, "one", &id).is_err());
        git(
            &f.source,
            &["update-index", "--assume-unchanged", "src/file"],
            &[],
            128,
        )
        .unwrap();
        assert!(cleanup(&f.repo, &f.source, &f.base, "one", &id).is_err());
        git(
            &f.source,
            &["update-index", "--no-assume-unchanged", "src/file"],
            &[],
            128,
        )
        .unwrap();
        fs::write(f.source.join("src/file"), "updated").unwrap();
        cleanup(&f.repo, &f.source, &f.base, "one", &id).unwrap();
        assert!(!f.source.exists());
        assert_eq!(tip(&f.repo, "one").unwrap(), Some(id));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_links_in_worktree_or_ancestor_changes() {
        let f = Fixture::new();
        let path = f.source.join("src/link");
        fs::hard_link(f.repo.join("readme"), &path).unwrap();
        assert!(f.candidate().is_err());
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&f.repo, &path).unwrap();
        assert!(f.candidate().is_err());
        record(&f.source);
        assert!(f.candidate().is_err());
    }
}
