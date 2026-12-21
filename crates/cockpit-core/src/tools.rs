//! Typed file tools for the stateless backend's workspace tool loop.

use crate::backend::{SandboxPolicy, ToolSpec, TurnRequest};

mod index;
pub(crate) use index::Selection;
pub use index::{CodeIndex, Stats as CodeIndexStats};

/// All native tool adapters enforce the same offer list and workspace permissions.
pub async fn execute_call(name: &str, args: &Value, req: &TurnRequest) -> ToolOutput {
    execute_with_policy(name, args, req, None).await
}

#[cfg(unix)]
pub(crate) async fn execute_guarded_call(
    name: &str,
    args: &Value,
    req: &TurnRequest,
) -> ToolOutput {
    let ci = req
        .env
        .get("COCKPIT_GUARDED_CI_FILES")
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    execute_with_policy(name, args, req, Some(ci)).await
}

async fn execute_with_policy(
    name: &str,
    args: &Value,
    req: &TurnRequest,
    ci: Option<Vec<String>>,
) -> ToolOutput {
    if !req.tools.iter().any(|spec| spec.name == name) {
        return ToolOutput::error(format!("tool was not offered: {name}"));
    }
    if name == crate::team::TOOL {
        let Some(team) = &req.team else {
            return ToolOutput::error("No assigned roles");
        };
        let Ok(job) = serde_json::from_value(args.clone()) else {
            return ToolOutput::error("Expected role and task");
        };
        return team.run(job).await;
    }
    let Some(root) = req.workspace_root.as_deref() else {
        return ToolOutput::error("workspace root required");
    };
    if req.sandbox_policy == Some(SandboxPolicy::ReadOnly) && matches!(name, "Write" | "Edit") {
        return ToolOutput::error("workspace is read-only for this turn");
    }
    let protected = if name == "CodeIndex" {
        // Guarded turns only expose individually filtered file tools.
        let profile = index::profile(req);
        if ci.is_some() || profile.workspace_read != crate::permissions::PolicyAction::Allow {
            return ToolOutput::error("workspace indexing not allowed");
        }
        Some(profile.protected_paths)
    } else {
        crate::adapters::effective_permission_profile(
            req.permission_profile.as_ref(),
            req.permission_overrides.as_ref(),
        )
        .map(|p| p.protected_paths)
    };
    let policy = FilePolicy {
        protected,
        write_scope: req.env.get("COCKPIT_WRITE_SCOPE").cloned(),
        ci,
        index: req.code_index.clone(),
    };
    tokio::time::timeout(
        std::time::Duration::from_secs(60),
        execute_filtered(name, args, root, policy),
    )
    .await
    .unwrap_or_else(|_| ToolOutput::error("tool timed out after 60 seconds"))
}
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

use tokio::sync::oneshot;

type Cancellation = oneshot::Sender<()>;

fn check_cancel(cancel: &Cancellation) -> Result<(), String> {
    if cancel.is_closed() {
        Err("tool execution cancelled".into())
    } else {
        Ok(())
    }
}

const READ_BYTES: usize = 48 * 1024;
const WRITE_BYTES: usize = 5 * 1024 * 1024;
const ESCAPE: &str = "path escapes the workspace root";

#[derive(Debug)]
pub struct ToolOutput {
    pub output: String,
    pub is_error: bool,
}

impl ToolOutput {
    pub(crate) fn error(message: impl Into<String>) -> Self {
        Self {
            output: plain_text(message.into()),
            is_error: true,
        }
    }
}

// File contents and names can themselves contain terminal control sequences.
fn plain_text(mut text: String) -> String {
    text.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    text
}

pub fn builtin_specs() -> Vec<ToolSpec> {
    fn spec(name: &str, description: &str, properties: Value, required: &[&str]) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: Some(description.into()),
            parameters: json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
        }
    }
    let text = json!({"type":"string"});
    let path = json!({"type":"string","default":"."});
    let flag = json!({"type":"boolean","default":false});
    vec![
        spec("CodeIndex", "Explore code before reading whole files. Search accepts a symbol or filename fragment. Graph operations use a name, Owner::name, file:line or relative file. For a directed call path set query (start) and to (end). The path field scopes all results to a subtree. Links are static estimates. Rust, Go, Python, JS/TS, JSX/TSX and Svelte scripts.", json!({
            "operation":{"type":"string","enum":["search","overview","definition","outline","callers","callees","references","impact","tests","importers","path"]},
            "query":text,"to":text,"path":path,
            "depth":{"type":"integer","minimum":1,"maximum":8},
            "token_budget":{"type":"integer","minimum":128,"maximum":2048,"default":1024},
            "limit":{"type":"integer","minimum":1,"maximum":50,"default":15}
        }), &[]),
        spec("Read", "Read numbered lines of a workspace text file.", json!({
            "file_path": text,
            "offset":{"type":"integer","minimum":1,"default":1},
            "limit":{"type":"integer","minimum":1,"maximum":2000,"default":2000}
        }), &["file_path"]),
        spec("Write", "Create or overwrite a workspace file (up to 5 MiB), creating parent directories as needed.", json!({
            "file_path":text,"content":text
        }), &["file_path", "content"]),
        spec("Edit", "Replace a unique literal string in a file, or all occurrences with replace_all.", json!({
            "file_path":text,"old_string":{"type":"string","minLength":1},"new_string":text,"replace_all":flag
        }), &["file_path", "old_string", "new_string"]),
        spec("Grep", "Search file contents by regex. Return lines, matching filenames, or matching line counts per file.", json!({
            "pattern":text,"path":path,"glob":text,"-i":flag,
            "-C":{"type":"integer","minimum":0,"maximum":10,"default":0},
            "output_mode":{"type":"string","enum":["content","files_with_matches","count"],"default":"content"},
            "head_limit":{"type":"integer","minimum":1,"maximum":1000,"default":100}
        }), &["pattern"]),
        spec("Glob", "List workspace paths matching a glob, most recently modified first.", json!({
            "pattern":text,"path":path
        }), &["pattern"]),
    ]
}

pub async fn execute(name: &str, args_json: &Value, workspace_root: &Path) -> ToolOutput {
    execute_filtered(name, args_json, workspace_root, FilePolicy::default()).await
}

#[derive(Default)]
struct FilePolicy {
    protected: Option<Vec<String>>,
    write_scope: Option<String>,
    ci: Option<Vec<String>>,
    index: Option<CodeIndex>,
}

// A recursive search must respect permissions for every file, not just the
// directory passed to Grep or Glob. Recheck direct targets after resolving links.
async fn execute_filtered(
    name: &str,
    args_json: &Value,
    workspace_root: &Path,
    policy: FilePolicy,
) -> ToolOutput {
    let name = name.to_owned();
    let args = args_json.clone();
    let root = workspace_root.to_owned();
    // Dropping the awaiting future (timeout or turn cancellation) closes this receiver.
    let (cancel, receiver) = oneshot::channel();
    let result =
        tokio::task::spawn_blocking(move || dispatch(&name, &args, &root, &cancel, policy)).await;
    drop(receiver);
    match result {
        Ok(Ok(output)) => ToolOutput {
            output: plain_text(output),
            is_error: false,
        },
        Ok(Err(message)) => ToolOutput::error(message),
        Err(e) => ToolOutput::error(format!("file tool failed: {e}")),
    }
}

// Inspect resolved relative names for direct tools and recursive searches.
// Additional restrictions from the permission profile always take precedence.
pub(crate) fn guarded_path_denied(relative: &str, ci: &[String]) -> bool {
    let lower = relative.to_ascii_lowercase();
    if lower.split('/').any(|name| {
        name == ".env"
            || (name.starts_with(".env.")
                && !matches!(name, ".env.example" | ".env.sample" | ".env.template"))
    }) {
        return true;
    }
    let Some((prefix, name)) = lower.split_once(".github/workflows/") else {
        return false;
    };
    if !prefix.is_empty() && !prefix.ends_with('/') {
        return false;
    }
    !prefix.is_empty()
        || name.contains('/')
        || !(name.ends_with(".yml") || name.ends_with(".yaml"))
        || !ci.iter().any(|file| file == relative)
}

fn dispatch(
    name: &str,
    args: &Value,
    workspace_root: &Path,
    cancel: &Cancellation,
    policy: FilePolicy,
) -> Result<String, String> {
    check_cancel(cancel)?;
    let root = workspace_root
        .canonicalize()
        .map_err(|e| format!("workspace root: {e}"))?;
    if !root.is_dir() {
        return Err("workspace root is not a directory".into());
    }
    if !args.is_object() {
        return Err("tool arguments must be an object".into());
    }
    let FilePolicy {
        protected,
        write_scope,
        ci,
        index,
    } = policy;
    let policy = protected
        .as_deref()
        .map(crate::permissions::ProtectedPaths::new);
    let disallowed = |path: &Path| {
        if let Some(authorized) = ci.as_deref() {
            let Some(relative) = path.strip_prefix(&root).ok().and_then(Path::to_str) else {
                return true;
            };
            if guarded_path_denied(relative, authorized) {
                return true;
            }
        }
        policy
            .as_ref()
            .is_some_and(|p| p.contains(path, Some(&root), None))
    };
    match name {
        "Grep" | "Glob" | "CodeIndex" => {
            let requested = if args.get("path").is_some() {
                string(args, "path")?
            } else {
                "."
            };
            let path = confined(&root, Path::new(requested))?;
            if disallowed(&path) {
                return Err("Protected workspace path".into());
            }
            match name {
                "CodeIndex" => {
                    static LOCAL: std::sync::LazyLock<CodeIndex> =
                        std::sync::LazyLock::new(CodeIndex::default);
                    index.as_ref().unwrap_or(&LOCAL).query(
                        args,
                        &root,
                        &path,
                        protected.unwrap_or_default(),
                        cancel,
                    )
                }
                "Grep" => grep(args, &root, &path, cancel, &disallowed),
                _ => glob(args, &root, &path, cancel, &disallowed),
            }
        }
        "Read" | "Write" | "Edit" => {
            let requested = string(args, "file_path")?;
            let path = confined(&root, Path::new(requested))?;
            if disallowed(&path) {
                return Err("Protected workspace path".into());
            }
            if name == "Read" {
                return read(args, &path, cancel);
            }
            if let Some(scope) = write_scope.as_deref() {
                let within = serde_json::from_str::<Vec<String>>(scope).is_ok_and(|paths| {
                    crate::plan_run::validate_scope(&paths).is_ok()
                        && (crate::plan_run::whole_project(&paths)
                            || path.strip_prefix(&root).is_ok_and(|rel| {
                                paths
                                    .iter()
                                    .any(|name| rel.starts_with(name.trim_end_matches('/')))
                            }))
                });
                if !within {
                    return Err("Write outside approved task paths".into());
                }
            }
            // Keep concurrent edits to the same canonical file from losing each other's changes.
            static WRITERS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
            let mut hash = DefaultHasher::new();
            path.hash(&mut hash);
            let _guard = WRITERS[hash.finish() as usize % WRITERS.len()]
                .lock()
                .map_err(|_| "workspace write interrupted")?;
            check_cancel(cancel)?;
            if name == "Write" {
                write(args, &path, requested, cancel)
            } else {
                edit(args, &path, requested, cancel)
            }
        }
        _ => Err(format!("unknown tool: {name}")),
    }
}

fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key]
        .as_str()
        .ok_or_else(|| format!("{key} must be a string"))
}

fn number(
    args: &Value,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, String> {
    let Some(value) = args.get(key) else {
        return Ok(default);
    };
    let number = value
        .as_u64()
        .filter(|&n| n >= min as u64)
        .ok_or_else(|| format!("{key} must be an integer >= {min}"))?;
    Ok(number.min(max as u64) as usize)
}

fn boolean(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    let Some(value) = args.get(key) else {
        return Ok(default);
    };
    value
        .as_bool()
        .ok_or_else(|| format!("{key} must be a boolean"))
}

// Use the filesystem's canonical form (including Windows drive/UNC prefixes).
// For missing write targets, resolve each existing ancestor and any dangling links
// before adding new names. A later ".." may bring a missing path back to an existing link.
fn confined(root: &Path, path: &Path) -> Result<PathBuf, String> {
    fn resolve(path: &Path, root: &Path, depth: usize) -> Result<PathBuf, String> {
        match path.canonicalize() {
            Ok(real) => return Ok(real),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
        if depth >= 40 {
            return Err("too many symbolic links".into());
        }

        // The workspace can be accessible even when its parents cannot be
        // opened. Match the canonical root (including Windows path aliases)
        // and still check each component below it, including dangling links.
        let relative = path.strip_prefix(root).or_else(|_| {
            let prefix = path
                .ancestors()
                .skip(1)
                .find(|p| p.canonicalize().is_ok_and(|real| real == root))
                .ok_or(ESCAPE)?;
            path.strip_prefix(prefix).map_err(|_| ESCAPE)
        })?;
        let mut current = root.to_path_buf();
        for part in relative.components() {
            match part {
                Component::CurDir => continue,
                Component::ParentDir => {
                    if current == root {
                        return Err(ESCAPE.into());
                    }
                    current.pop();
                }
                Component::Prefix(_) => current.push(part.as_os_str()),
                _ => {
                    current.push(part.as_os_str());
                    match current.canonicalize() {
                        Ok(real) => current = real,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {
                            match fs::symlink_metadata(&current) {
                                Ok(meta) if meta.is_symlink() => {
                                    let target =
                                        fs::read_link(&current).map_err(|e| e.to_string())?;
                                    current.pop();
                                    current = resolve(&current.join(target), root, depth + 1)?;
                                    if !current.starts_with(root) {
                                        return Err(ESCAPE.into());
                                    }
                                }
                                Ok(_) => {}
                                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                                Err(e) => return Err(format!("{}: {e}", current.display())),
                            }
                        }
                        Err(e) => return Err(format!("{}: {e}", current.display())),
                    }
                }
            }
        }
        Ok(current)
    }
    let resolved = resolve(&root.join(path), root, 0)?;
    if resolved.starts_with(root) {
        Ok(resolved)
    } else {
        Err(ESCAPE.into())
    }
}

fn existing_file(path: &Path) -> Result<fs::Metadata, String> {
    let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_file() {
        Ok(meta)
    } else {
        Err(format!("not a regular file: {}", path.display()))
    }
}

fn read(args: &Value, path: &Path, cancel: &Cancellation) -> Result<String, String> {
    let offset = number(args, "offset", 1, 1, usize::MAX)?;
    let limit = number(args, "limit", 2000, 1, 2000)?;
    existing_file(path)?;
    let mut file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut prefix = Vec::new();
    Read::by_ref(&mut file)
        .take(8192)
        .read_to_end(&mut prefix)
        .map_err(|e| e.to_string())?;
    if prefix.contains(&0) {
        return Err("binary file, not reading".into());
    }
    let mut reader = BufReader::new(prefix.as_slice().chain(file));
    for _ in 1..offset {
        check_cancel(cancel)?;
        if reader.skip_until(b'\n').map_err(|e| e.to_string())? == 0 {
            return Ok(String::new());
        }
    }
    let mut output = String::new();
    let mut next = offset;
    let mut bytes = Vec::new();
    let mut clipped = false;
    for _ in 0..limit {
        check_cancel(cancel)?;
        bytes.clear();
        reader
            .by_ref()
            .take((READ_BYTES + 1) as u64)
            .read_until(b'\n', &mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.is_empty() {
            break;
        }
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        }
        let line = String::from_utf8_lossy(&bytes);
        let label = format!("{next}\t");
        if !output.is_empty() && output.len() + 1 + label.len() + line.len() > READ_BYTES {
            clipped = true;
            break;
        }
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(&label);
        let mut end = (READ_BYTES - output.len()).min(line.len());
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        output.push_str(&line[..end]);
        next += 1;
        if end < line.len() {
            clipped = true;
            break;
        }
    }
    if clipped || !reader.fill_buf().map_err(|e| e.to_string())?.is_empty() {
        output.push_str(&format!("\n… (truncated; resume with offset={next})"));
    }
    Ok(output)
}

// Publish complete contents together. Readers (including concurrent tools) see a complete file.
fn replace_file(
    path: &Path,
    permissions: Option<fs::Permissions>,
    cancel: &Cancellation,
    write_contents: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    if cancel.is_closed() {
        return Err(io::Error::other("tool execution cancelled"));
    }
    let tmp = path.with_file_name(format!(".cockpit-{}.tmp", crate::store::new_id()));
    let mut file = File::create_new(&tmp)?;
    let saved = (|| {
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        write_contents(&mut file)?;
        drop(file);
        if cancel.is_closed() {
            return Err(io::Error::other("tool execution cancelled"));
        }
        fs::rename(&tmp, path)
    })();
    if saved.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    saved
}

fn write(
    args: &Value,
    path: &Path,
    requested: &str,
    cancel: &Cancellation,
) -> Result<String, String> {
    let content = string(args, "content")?;
    if content.len() > WRITE_BYTES {
        return Err("content exceeds the 5 MB limit".into());
    }
    let permissions = match fs::metadata(path) {
        Ok(meta) if meta.is_file() => Some(meta.permissions()),
        Ok(_) => return Err(format!("not a regular file: {requested}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{requested}: {e}")),
    };
    let parent = path.parent().ok_or("file has no parent directory")?;
    check_cancel(cancel)?;
    fs::create_dir_all(parent).map_err(|e| format!("{requested}: {e}"))?;
    replace_file(path, permissions, cancel, |f| {
        f.write_all(content.as_bytes())
    })
    .map_err(|e| format!("{requested}: {e}"))?;
    Ok(format!("wrote {} bytes to {requested}", content.len()))
}

fn edit(
    args: &Value,
    path: &Path,
    requested: &str,
    cancel: &Cancellation,
) -> Result<String, String> {
    let old = string(args, "old_string")?;
    let new = string(args, "new_string")?;
    let all = boolean(args, "replace_all", false)?;
    if old.is_empty() {
        return Err("old_string is empty".into());
    }
    if old == new {
        return Err("old_string equals new_string".into());
    }
    let meta = existing_file(path)?;
    let original = fs::read_to_string(path).map_err(|e| format!("{requested}: {e}"))?;
    let count = original.matches(old).count();
    if count == 0 {
        return Err("old_string not found".into());
    }
    if count > 1 && !all {
        return Err(format!(
            "old_string has {count} matches; use replace_all or a unique string"
        ));
    }
    replace_file(path, Some(meta.permissions()), cancel, |file| {
        // Stream replacements so a large replacement never multiplies memory by the match count.
        let mut writer = io::BufWriter::new(file);
        let mut pieces = original.split(old);
        if let Some(first) = pieces.next() {
            writer.write_all(first.as_bytes())?;
        }
        for piece in pieces {
            if cancel.is_closed() {
                return Err(io::Error::other("tool execution cancelled"));
            }
            writer.write_all(new.as_bytes())?;
            writer.write_all(piece.as_bytes())?;
        }
        writer.flush()
    })
    .map_err(|e| format!("{requested}: {e}"))?;
    Ok(format!("replaced {count} occurrence(s) in {requested}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) struct TempDir(PathBuf);

    impl TempDir {
        pub(super) fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("cockpit-tools-{}", crate::store::new_id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        pub(super) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    async fn check_escape(root: &Path, path: &Path) {
        for name in ["Read", "Write", "Edit", "Grep", "Glob", "CodeIndex"] {
            let args = json!({"file_path":path,"path":path,"content":"new","old_string":"x","new_string":"y","pattern":"x"});
            let result = execute(name, &args, root).await;
            assert!(result.is_error, "{name} accepted {}", path.display());
            assert_eq!(result.output, ESCAPE);
        }
    }

    #[tokio::test]
    async fn all_tools_confine_relative_and_absolute_paths() {
        let dir = TempDir::new();
        let root = dir.path().join("workspace");
        fs::create_dir(&root).unwrap();
        check_escape(&root, Path::new("../sibling")).await;
        check_escape(&root, Path::new("missing/../../sibling")).await;
        check_escape(&root, &dir.path().join("sibling")).await;
        assert!(!dir.path().join("sibling").exists());
        let target = root.join("allowed");
        assert!(
            !execute(
                "Write",
                &json!({"file_path": target, "content":"ok"}),
                &root
            )
            .await
            .is_error
        );
        assert_eq!(fs::read(target).unwrap(), b"ok");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn all_tools_confine_symlinks_including_missing_targets() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new();
        let root = dir.path().join("workspace");
        fs::create_dir(&root).unwrap();
        symlink(dir.path(), root.join("outside")).unwrap();
        symlink("../dangling", root.join("dangling")).unwrap();
        check_escape(&root, Path::new("outside/child")).await;
        check_escape(&root, Path::new("dangling")).await;
        check_escape(&root, Path::new("dangling/child")).await;
        assert!(!dir.path().join("child").exists());
        assert!(!dir.path().join("dangling").exists());
        symlink("inside", root.join("link")).unwrap();
        let result = execute("Write", &json!({"file_path":"link","content":"ok"}), &root).await;
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(fs::read(root.join("inside")).unwrap(), b"ok");
    }

    #[tokio::test]
    async fn read_numbers_lines_and_reports_next_offset() {
        let dir = TempDir::new();
        let root = dir.path();
        let path = root.join("lines");
        fs::write(&path, "one\r\ntwo\nthree").unwrap();
        let result = execute(
            "Read",
            &json!({"file_path":"lines","offset":2,"limit":1}),
            root,
        )
        .await;
        assert_eq!(result.output, "2\ttwo\n… (truncated; resume with offset=3)");
        assert_eq!(
            execute("Read", &json!({"file_path":"lines"}), root)
                .await
                .output,
            "1\tone\n2\ttwo\n3\tthree"
        );
        fs::write(&path, "x\n".repeat(2001)).unwrap();
        let result = execute("Read", &json!({"file_path":"lines", "limit":3000}), root).await;
        assert_eq!(result.output.lines().count(), 2001);
        assert!(result
            .output
            .ends_with("2000\tx\n… (truncated; resume with offset=2001)"));
        fs::write(&path, "é".repeat(READ_BYTES)).unwrap();
        let result = execute("Read", &json!({"file_path":"lines"}), root).await;
        assert!(result.output.len() < READ_BYTES + 80);
        assert!(result
            .output
            .ends_with("… (truncated; resume with offset=2)"));
        let mut bytes = vec![b'x'; 8191];
        bytes.push(0);
        fs::write(path, bytes).unwrap();
        let result = execute("Read", &json!({"file_path":"lines", "offset":2}), root).await;
        assert!(result.is_error);
        assert_eq!(result.output, "binary file, not reading");
    }

    #[tokio::test]
    async fn write_creates_parents_and_observes_byte_cap() {
        let dir = TempDir::new();
        let root = dir.path();
        let file = "new/child/file";
        let result = execute("Write", &json!({"file_path":file,"content":"héllo"}), root).await;
        assert!(!result.is_error);
        assert_eq!(result.output, "wrote 6 bytes to new/child/file");
        assert_eq!(fs::read_to_string(root.join(file)).unwrap(), "héllo");
        let result = execute(
            "Write",
            &json!({"file_path":file,"content":"x".repeat(WRITE_BYTES + 1)}),
            root,
        )
        .await;
        assert!(result.is_error);
        assert_eq!(fs::read_to_string(root.join(file)).unwrap(), "héllo");
    }

    #[tokio::test]
    async fn edit_requires_a_unique_literal_or_replace_all() {
        let dir = TempDir::new();
        let root = dir.path();
        fs::write(root.join("file"), "cat|cat").unwrap();
        let mut args = json!({"file_path":"file","old_string":"cat","new_string":"dog"});
        let result = execute("Edit", &args, root).await;
        assert!(result.is_error && result.output.contains("2 matches"));
        assert_eq!(fs::read(root.join("file")).unwrap(), b"cat|cat");
        args["replace_all"] = json!(true);
        let result = execute("Edit", &args, root).await;
        assert_eq!(result.output, "replaced 2 occurrence(s) in file");
        assert_eq!(fs::read(root.join("file")).unwrap(), b"dog|dog");
        for old in ["", "dog", "cat"] {
            args["old_string"] = json!(old);
            assert!(execute("Edit", &args, root).await.is_error);
        }
    }
}
fn search_files<'a>(
    root: &'a Path,
    path: &Path,
) -> Result<impl Iterator<Item = Result<PathBuf, String>> + 'a, String> {
    filtered_files(root, path, |_| true)
}

fn filtered_files<'a>(
    root: &'a Path,
    path: &Path,
    keep: impl Fn(&ignore::DirEntry) -> bool + Send + Sync + 'static,
) -> Result<impl Iterator<Item = Result<PathBuf, String>> + 'a, String> {
    let metadata = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(format!("not a file or directory: {}", path.display()));
    }
    // Walk from the workspace so a search in a subdirectory still uses its
    // ancestor .gitignore files. Prune sibling directories before descending.
    let start = path.to_owned();
    let walk = ignore::WalkBuilder::new(root)
        .parents(false)
        .git_global(false)
        .require_git(false)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |e| {
            (e.path().starts_with(&start) || start.starts_with(e.path())) && keep(e)
        })
        .build();
    Ok(walk.filter_map(move |entry| match entry {
        Ok(e) if e.file_type().is_some_and(|ty| ty.is_file()) => Some(confined(root, e.path())),
        Ok(_) => None,
        Err(e) => Some(Err(e.to_string())),
    }))
}

fn glob_matcher(pattern: &str) -> Result<globset::GlobMatcher, String> {
    globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|e| e.to_string())
}

fn grep(
    args: &Value,
    root: &Path,
    path: &Path,
    cancel: &Cancellation,
    disallowed: &dyn Fn(&Path) -> bool,
) -> Result<String, String> {
    use std::collections::VecDeque;

    let regex = regex::RegexBuilder::new(string(args, "pattern")?)
        .case_insensitive(boolean(args, "-i", false)?)
        .build()
        .map_err(|e| e.to_string())?;
    let filename_filter = args
        .get("glob")
        .map(|_| glob_matcher(string(args, "glob")?))
        .transpose()?;
    let context = number(args, "-C", 0, 0, 10)?;
    let limit = number(args, "head_limit", 100, 1, 1000)?;
    let mode = match args.get("output_mode") {
        None => "content",
        Some(value) => value.as_str().unwrap_or(""),
    };
    if !matches!(mode, "content" | "count" | "files_with_matches") {
        return Err("output_mode must be content, count, or files_with_matches".into());
    }

    let mut lines = Vec::new();
    for entry in search_files(root, path)? {
        check_cancel(cancel)?;
        let file = entry?;
        if disallowed(&file) {
            continue;
        }
        if filename_filter
            .as_ref()
            .is_some_and(|glob| !file.file_name().is_some_and(|name| glob.is_match(name)))
        {
            continue;
        }
        let relative = file
            .strip_prefix(root)
            .map_err(|_| "path escapes the workspace root")?
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        let file_error = |e: std::io::Error| format!("{relative}: {e}");
        let mut reader = BufReader::new(File::open(&file).map_err(file_error)?);
        if reader.fill_buf().map_err(file_error)?.contains(&0) {
            continue;
        }
        let mut before = VecDeque::new();
        let mut after = 0;
        let mut matches = 0usize;
        for (index, bytes) in reader.split(b'\n').enumerate() {
            check_cancel(cancel)?;
            let bytes = bytes.map_err(file_error)?;
            let line = String::from_utf8_lossy(bytes.strip_suffix(b"\r").unwrap_or(&bytes));
            let matched = regex.is_match(&line);
            if matched {
                matches += 1;
                if mode == "files_with_matches" {
                    break;
                }
            }
            if mode != "content" {
                continue;
            }
            let number = index + 1;
            if matched {
                lines.extend(before.drain(..).take(limit - lines.len()));
                if lines.len() < limit {
                    let text: String = line.chars().take(500).collect();
                    lines.push(format!("{relative}:{number}:{text}"));
                }
                after = context;
            } else if context > 0 {
                let text: String = line.chars().take(500).collect();
                let row = format!("{relative}-{number}-{text}");
                if after > 0 {
                    lines.push(row);
                    after -= 1;
                } else {
                    if before.len() == context {
                        before.pop_front();
                    }
                    before.push_back(row);
                }
            }
            if lines.len() == limit {
                break;
            }
        }
        if matches > 0 {
            match mode {
                "count" => lines.push(format!("{relative}:{matches}")),
                "files_with_matches" => lines.push(relative.to_string()),
                _ => {}
            }
        }
        if lines.len() == limit {
            lines.push(format!("… (truncated at head_limit={limit})"));
            break;
        }
    }
    if lines.is_empty() {
        return Ok("No matches.".into());
    }
    Ok(lines.join("\n"))
}

fn glob(
    args: &Value,
    root: &Path,
    path: &Path,
    cancel: &Cancellation,
    disallowed: &dyn Fn(&Path) -> bool,
) -> Result<String, String> {
    use std::{cmp::Reverse, collections::BTreeSet};

    const LIMIT: usize = 200;
    let pattern = string(args, "pattern")?;
    let matcher = glob_matcher(pattern)?;
    let mut newest = BTreeSet::new();
    let mut capped = false;
    for entry in search_files(root, path)? {
        check_cancel(cancel)?;
        let file = entry?;
        if disallowed(&file) {
            continue;
        }
        let candidate = if pattern.contains('/') && file != path {
            file.strip_prefix(path).ok()
        } else {
            file.file_name().map(Path::new)
        };
        if !candidate.is_some_and(|candidate| matcher.is_match(candidate)) {
            continue;
        }
        let mtime = fs::metadata(&file)
            .and_then(|meta| meta.modified())
            .map_err(|e| format!("{}: {e}", file.display()))?;
        let relative = file
            .strip_prefix(root)
            .map_err(|_| "path escapes the workspace root")?;
        newest.insert((Reverse(mtime), relative.to_owned()));
        if newest.len() > LIMIT {
            newest.pop_last();
            capped = true;
        }
    }
    let mut lines: Vec<_> = newest
        .into_iter()
        .map(|(_, path)| {
            path.to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        })
        .collect();
    if capped {
        lines.push(format!("… (truncated to {LIMIT} paths)"));
    }
    if lines.is_empty() {
        return Ok("No matching files.".into());
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod search_tests {
    use super::{tests::TempDir, *};

    #[tokio::test]
    async fn grep_modes_context_ignore_and_head_limit() {
        let workspace = TempDir::new();
        let root = workspace.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join(".gitignore"), "src/excluded.rs\n").unwrap();
        for name in ["src/.hidden.rs", "src/excluded.rs", "src/other.txt"] {
            fs::write(root.join(name), "MATCH ME").unwrap();
        }
        fs::write(
            root.join("src/test.rs"),
            "before\nmatch me\ncenter\nMATCH ME\nafter\n",
        )
        .unwrap();
        let mut args =
            json!({"path":"src", "glob":"*.rs", "pattern":"^Match Me$", "-i":true, "-C":1});
        let result = execute("Grep", &args, root).await;
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "src/test.rs-1-before\nsrc/test.rs:2:match me\nsrc/test.rs-3-center\nsrc/test.rs:4:MATCH ME\nsrc/test.rs-5-after");
        args["head_limit"] = json!(2);
        let limited = execute("Grep", &args, root).await;
        assert_eq!(limited.output.lines().count(), 3);
        assert!(limited.output.ends_with("… (truncated at head_limit=2)"));
        args["output_mode"] = json!("files_with_matches");
        assert_eq!(execute("Grep", &args, root).await.output, "src/test.rs");
        args["output_mode"] = json!("count");
        assert_eq!(execute("Grep", &args, root).await.output, "src/test.rs:2");
    }

    #[tokio::test]
    async fn glob_returns_newest_200_with_workspace_relative_paths() {
        use std::time::{Duration, UNIX_EPOCH};

        let workspace = TempDir::new();
        let root = workspace.path();
        fs::create_dir(root.join("sub")).unwrap();
        for i in 0..201 {
            File::create(root.join(format!("sub/{i:03}.txt")))
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000 + i))
                .unwrap();
        }
        fs::write(root.join(".gitignore"), "sub/excluded.txt\n").unwrap();
        fs::write(root.join("sub/excluded.txt"), "").unwrap();
        fs::write(root.join("sub/.hidden.txt"), "").unwrap();
        let result = execute("Glob", &json!({"pattern":"**/*.txt", "path":"sub"}), root).await;
        assert!(!result.is_error, "{}", result.output);
        let mut lines = result.output.lines();
        for i in (1..=200).rev() {
            assert_eq!(lines.next().unwrap(), format!("sub/{i:03}.txt"));
        }
        assert_eq!(lines.next(), Some("… (truncated to 200 paths)"));
        assert_eq!(lines.next(), None);
    }
}
