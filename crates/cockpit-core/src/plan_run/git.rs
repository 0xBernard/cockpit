//! Local plan snapshots. Use Git plumbing, never a checkout, the user's index,
//! or a Git command in the agent's working directory. Only publish updates refs.
use std::{
    collections::BTreeMap,
    env, fs,
    io::{Read, Write},
    path::Path,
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

// Clear inherited repository/index overrides, disable lazy fetches, config from
// outside the repository, replacements, hooks and signing. Never run a filter.
fn git(repo: &Path, args: &[&str], input: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut command = Command::new("git");
    command.current_dir(repo).env_clear();
    for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut child = command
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
        ])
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
pub(super) fn whole_project(allowed: &[String]) -> bool {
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

struct File {
    id: String,
    mode: &'static str,
    data: Vec<u8>,
}
type Tree = BTreeMap<String, File>;

fn snapshot(repo: &Path, commit: &str) -> Result<Tree> {
    let listing = text(git(
        repo,
        &["ls-tree", "-rlz", "--full-tree", oid(commit)?],
        &[],
        4 * MIB,
    )?)?;
    let mut files = Tree::new();
    let mut total = 0;
    let mut ids = String::new();
    let mut entries = Vec::new();
    for entry in listing.split_terminator('\0') {
        let (attrs, path) = entry.split_once('\t').ok_or("Invalid Git tree entry")?;
        safe_path(path)?;
        let fields: Vec<_> = attrs.split_ascii_whitespace().collect();
        let [mode, "blob", id, len] = fields[..] else {
            return Err("Local plans require regular tracked files".into());
        };
        let mode = match mode {
            "100644" => "100644",
            "100755" => "100755",
            _ => return Err("Links are not supported in a local plan".into()),
        };
        let len: usize = len.parse().map_err(|_| "Missing local Git blob")?;
        if len > FILE_LIMIT || total + len > TREE_LIMIT || entries.len() >= ENTRY_LIMIT {
            return Err("Local plan exceeds 8 MiB per file, 64 MiB total or 10,000 files".into());
        }
        total += len;
        ids.push_str(oid(id)?);
        ids.push('\n');
        entries.push((path, mode, id, len));
    }
    let bytes = git(
        repo,
        &["cat-file", "--batch"],
        ids.as_bytes(),
        total + 128 * entries.len(),
    )?;
    let mut rest = bytes.as_slice();
    for (path, mode, id, len) in entries {
        let header = format!("{id} blob {len}\n");
        rest = rest
            .strip_prefix(header.as_bytes())
            .ok_or("Unexpected Git blob")?;
        if rest.get(len) != Some(&b'\n') {
            return Err("Truncated Git blob".into());
        }
        if files
            .insert(
                path.to_owned(),
                File {
                    id: id.to_owned(),
                    mode,
                    data: rest[..len].to_vec(),
                },
            )
            .is_some()
        {
            return Err("Duplicate Git path".into());
        }
        rest = &rest[len + 1..];
    }
    Ok(files)
}

/// The caller provides a private parent outside the user's checkout. Refuse to
/// reuse a previous export or to write through a path collision.
pub fn export(repo: &Path, commit: &str, dest: &Path) -> Result<()> {
    let files = snapshot(repo, commit)?;
    let parent = dest
        .parent()
        .ok_or("Missing snapshot parent")?
        .canonicalize()
        .map_err(io)?;
    if parent.starts_with(repo.canonicalize().map_err(io)?) {
        return Err("Keep the private snapshot outside the checkout".into());
    }
    fs::create_dir(dest).map_err(io)?;
    for (path, file) in files {
        let path = dest.join(path);
        fs::create_dir_all(path.parent().unwrap()).map_err(io)?;
        let mut output = fs::File::create_new(&path).map_err(io)?;
        output.write_all(&file.data).map_err(io)?;
        #[cfg(unix)]
        if file.mode == "100755" {
            use std::os::unix::fs::PermissionsExt;
            output
                .set_permissions(fs::Permissions::from_mode(0o700))
                .map_err(io)?;
        }
    }
    Ok(())
}

fn inspect(
    root: &Path,
    dir: &Path,
    base: &Tree,
    files: &mut BTreeMap<String, Vec<u8>>,
    total: &mut usize,
) -> Result<()> {
    if !dir.symlink_metadata().map_err(io)?.is_dir() {
        return Err("Expected a private directory, not a link".into());
    }
    for item in fs::read_dir(dir).map_err(io)? {
        let path = item.map_err(io)?.path();
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .to_str()
            .ok_or("Invalid filename")?;
        #[cfg(windows)]
        let rel = &rel.replace('\\', "/");
        safe_path(rel)?;
        let meta = path.symlink_metadata().map_err(io)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("Reparse points are not permitted in a local plan".into());
            }
        }
        if meta.is_dir() {
            inspect(root, &path, base, files, total)?;
            continue;
        }
        if !meta.is_file() || files.len() >= ENTRY_LIMIT || meta.len() > FILE_LIMIT as u64 {
            return Err("Unsupported file or link in the agent's changes".into());
        }
        let file = fs::File::open(&path).map_err(io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let opened = file.metadata().map_err(io)?;
            if opened.nlink() != 1 || opened.ino() != meta.ino() || opened.dev() != meta.dev() {
                return Err("Linked or replaced file in the agent's changes".into());
            }
            let executable = base.get(rel).is_some_and(|f| f.mode == "100755");
            if (opened.mode() & 0o111 != 0) != executable {
                return Err("Changing executable permissions requires manual review".into());
            }
        }
        let mut data = Vec::new();
        file.take((FILE_LIMIT + 1) as u64)
            .read_to_end(&mut data)
            .map_err(io)?;
        *total += data.len();
        if *total > TREE_LIMIT || data.len() > FILE_LIMIT {
            return Err("Edited snapshot exceeds the local plan size limit".into());
        }
        files.insert(rel.to_string(), data);
    }
    Ok(())
}

// Rebuild directories bottom up from validated names and raw blob IDs. This
// avoids applying .gitattributes filters or ever reading the user's index.
fn write_tree(repo: &Path, files: Tree) -> Result<String> {
    let mut dirs = BTreeMap::<String, String>::new();
    for (path, file) in files {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
        dirs.entry(dir.to_owned())
            .or_default()
            .push_str(&format!("{} blob {}\t{name}\0", file.mode, file.id));
    }
    while let Some((dir, listing)) = dirs.pop_last() {
        let tree = object(repo, &["mktree", "-z"], listing.as_bytes())?;
        if dir.is_empty() {
            return Ok(tree);
        }
        let (parent, name) = dir.rsplit_once('/').unwrap_or(("", &dir));
        dirs.entry(parent.to_owned())
            .or_default()
            .push_str(&format!("040000 tree {tree}\t{name}\0"));
    }
    Err("Cannot save an empty tree".into())
}

/// Produce a commit object without moving a branch. The caller must journal
/// the candidate and recheck ownership immediately before publishing it.
pub fn prepare(
    repo: &Path,
    parent: &str,
    src: &Path,
    allowed: &[String],
    message: &str,
) -> Result<String> {
    validate_scope(allowed)?;
    let mut base = snapshot(repo, parent)?;
    let mut edits = BTreeMap::new();
    inspect(src, src, &base, &mut edits, &mut 0)?;
    if base.keys().any(|path| !edits.contains_key(path)) {
        return Err("Removing or renaming files requires manual review".into());
    }
    edits.retain(|path, bytes| base.get(path).is_none_or(|f| f.data != *bytes));
    if edits.is_empty() {
        return Err("The agent made no content changes".into());
    }
    for (path, bytes) in &edits {
        if !whole_project(allowed)
            && !allowed
                .iter()
                .any(|prefix| Path::new(path).starts_with(prefix))
        {
            return Err(format!("Edit outside the approved paths: {path}"));
        }
        if bytes.contains(&0) || std::str::from_utf8(bytes).is_err() {
            return Err("Binary changes require manual review".into());
        }
    }
    for (path, data) in edits {
        let mode = base.get(&path).map_or("100644", |f| f.mode);
        let id = object(
            repo,
            &["hash-object", "--no-filters", "-w", "--stdin"],
            &data,
        )?;
        base.insert(path, File { id, mode, data });
    }
    let tree = write_tree(repo, base)?;
    object(
        repo,
        &["commit-tree", &tree, "-p", parent],
        message.as_bytes(),
    )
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

pub fn diff(repo: &Path, base: &str, head: &str) -> Result<String> {
    text(git(
        repo,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--binary",
            oid(base)?,
            oid(head)?,
            "--",
        ],
        &[],
        MIB,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Fixture {
        root: PathBuf,
        repo: PathBuf,
        base: String,
        source: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = env::temp_dir().join(format!(
                "cockpit-plan-git-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            fs::create_dir(&root).unwrap();
            let repo = root.join("repo");
            fs::create_dir(&repo).unwrap();
            git(&repo, &["init", "-b", "main"], &[], 4096).unwrap();
            fs::create_dir(repo.join("src")).unwrap();
            fs::write(repo.join("src/file"), "original\n").unwrap();
            fs::write(repo.join("readme"), "docs\n").unwrap();
            git(&repo, &["add", "."], &[], 128).unwrap();
            git(&repo, &["commit", "-q", "-m", "base"], &[], 128).unwrap();
            let base = head(&repo).unwrap();
            fs::write(repo.join("readme"), "staged\n").unwrap();
            git(&repo, &["add", "readme"], &[], 128).unwrap();
            fs::write(repo.join(".env"), "ignore\n").unwrap();
            let source = root.join("export");
            export(&repo, &base, &source).unwrap();
            Self {
                root,
                repo,
                base,
                source,
            }
        }

        fn candidate(&self) -> Result<String> {
            prepare(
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
    fn linked_slices_preserve_head_index_and_verified_parent() {
        let f = Fixture::new();
        let repo = &f.repo;
        assert!(!f.source.join(".git").exists() && !f.source.join(".env").exists());
        assert_eq!(fs::read(f.source.join("readme")).unwrap(), b"docs\n");
        assert!(export(repo, &f.base, &f.source).is_err());
        assert!(export(repo, &f.base, &repo.join("bad")).is_err());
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
        export(repo, &first, &later).unwrap();
        assert_eq!(fs::read(later.join("src/file")).unwrap(), b"first\n");
        fs::create_dir(later.join("src/nested")).unwrap();
        fs::write(later.join("src/nested/new file"), "second\n").unwrap();
        let second = prepare(repo, &first, &later, &["src".to_owned()], "second").unwrap();
        assert!(publish(repo, "one", Some(&f.base), &second, &[]).is_err());
        publish(repo, "one", Some(&first), &second, &[]).unwrap();
        let patch = diff(repo, &f.base, &second).unwrap();
        assert!(patch.contains("+first") && patch.contains("+second"));
        assert!(publish(repo, "two", None, &second, &[("one".into(), first)]).is_err());
        assert_eq!(tip(repo, "two").unwrap(), None);
        fs::write(later.join("src/file"), "third\n").unwrap();
        let third = prepare(repo, &second, &later, &["src".to_owned()], "third").unwrap();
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
    fn project_scope_accepts_related_changes_but_protects_metadata_and_secrets() {
        let f = Fixture::new();
        let project = [String::from(".")];
        let checkpoint = || prepare(&f.repo, &f.base, &f.source, &project, "local change");
        assert!(validate_scope(&[String::from("."), String::from("src")]).is_err());
        assert!(validate_scope(&[String::new()]).is_err());
        fs::create_dir(f.source.join("tests")).unwrap();
        fs::write(f.source.join("src/file"), "updated").unwrap();
        fs::write(f.source.join("tests/case"), "checks updated behavior").unwrap();
        fs::write(f.source.join("readme"), "new docs").unwrap();
        assert!(f.candidate().is_err());
        let sha = checkpoint().unwrap();
        let delta = diff(&f.repo, &f.base, &sha).unwrap();
        for path in ["src/file", "tests/case", "readme"] {
            assert!(delta.contains(path));
        }
        for path in [".git", "tests/.env", "credentials.json"] {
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
            "src/.git",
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
        fs::remove_file(f.source.join("src/file")).unwrap();
        assert!(f.candidate().is_err());
        git(&f.repo, &["add", ".env"], &[], 128).unwrap();
        git(&f.repo, &["commit", "-q", "-m", "unsafe"], &[], 128).unwrap();
        assert!(export(&f.repo, &head(&f.repo).unwrap(), &f.root.join("unsafe")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn no_link_import_or_export() {
        let f = Fixture::new();
        let path = f.source.join("src/link");
        fs::hard_link(f.repo.join("readme"), &path).unwrap();
        assert!(f.candidate().is_err());
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&f.repo, &path).unwrap();
        assert!(f.candidate().is_err());
        std::os::unix::fs::symlink(".env", f.repo.join("link")).unwrap();
        git(&f.repo, &["add", "link"], &[], 128).unwrap();
        git(&f.repo, &["commit", "-q", "-m", "link"], &[], 128).unwrap();
        assert!(export(&f.repo, &head(&f.repo).unwrap(), &f.root.join("unsafe")).is_err());
    }
}
