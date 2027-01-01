//! Per-project LLM-wiki memory (`.cockpit/wiki/*.md`), global + project instruction discovery
//! (`AGENTS.md`), and live workspace inspection (`git status`, branch, file listing).

use crate::store::sha256_hex;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const MAX_CONTEXT_BYTES: usize = 16 * 1024;
const MAX_SINGLE_FILE_BYTES: usize = 6 * 1024;
const MAX_WORKSPACE_FILES: usize = 400;
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".svelte-kit",
    "dist",
    "build",
    ".next",
    ".venv",
    "venv",
    "__pycache__",
    ".turbo",
    ".cache",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WikiPage {
    pub slug: String,
    pub title: String,
    pub rel_path: String,
    pub content: String,
    pub bytes: usize,
    pub exists_on_disk: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionDoc {
    pub scope: String,
    pub label: String,
    pub path: String,
    pub content: String,
    pub bytes: usize,
    pub editable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFileChange {
    pub status: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    pub branch: String,
    pub git_changes: Vec<GitFileChange>,
    pub files: Vec<String>,
    pub wiki_pages: Vec<WikiPage>,
    pub instructions: Vec<InstructionDoc>,
    pub memory_sha256: String,
}

pub fn wiki_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".cockpit").join("wiki")
}

pub fn global_config_dir(home_dir: &Path) -> PathBuf {
    home_dir.join(".config").join("cockpit")
}

/// Validates and normalizes a wiki page slug (`architecture.md` -> `architecture`).
/// Rejects path traversal or non-slug characters.
pub fn sanitize_wiki_slug(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return Err("Wiki page name cannot contain path separators or '..'".into());
    }
    let without_ext = trimmed
        .strip_suffix(".md")
        .or_else(|| trimmed.strip_suffix(".MD"))
        .unwrap_or(trimmed);
    let slug: String = without_ext
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else if c.is_whitespace() {
                '-'
            } else {
                '\0'
            }
        })
        .filter(|&c| c != '\0')
        .collect();
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        return Err("Wiki page name must contain letters or digits".into());
    }
    if slug.len() > 64 {
        return Err("Wiki page name is too long (max 64 chars)".into());
    }
    Ok(slug)
}

fn page_title_for_slug(slug: &str) -> String {
    match slug {
        "index" => "Index".into(),
        "log" => "Log".into(),
        other => other
            .split(['-', '_'])
            .filter(|p| !p.is_empty())
            .map(|p| {
                let mut chars = p.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// Lists `.cockpit/wiki/*.md` pages, always surfacing `index` and `log` first.
pub fn list_wiki_pages(workspace_root: &Path) -> Vec<WikiPage> {
    let dir = wiki_dir(workspace_root);
    let mut custom_slugs: Vec<String> = Vec::new();

    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if let Ok(clean) = sanitize_wiki_slug(stem) {
                    if clean != "index" && clean != "log" {
                        custom_slugs.push(clean);
                    }
                }
            }
        }
    }
    custom_slugs.sort();
    custom_slugs.dedup();

    let mut slugs = vec!["index".to_string(), "log".to_string()];
    slugs.extend(custom_slugs);

    slugs
        .into_iter()
        .map(|slug| {
            let file_path = dir.join(format!("{slug}.md"));
            let (exists_on_disk, content) = match fs::read_to_string(&file_path) {
                Ok(text) => (true, text),
                Err(_) => (false, String::new()),
            };
            let bytes = content.len();
            WikiPage {
                title: page_title_for_slug(&slug),
                rel_path: format!(".cockpit/wiki/{slug}.md"),
                slug,
                content,
                bytes,
                exists_on_disk,
            }
        })
        .collect()
}

pub fn save_wiki_page(
    workspace_root: &Path,
    raw_slug: &str,
    content: &str,
) -> Result<PathBuf, String> {
    let slug = sanitize_wiki_slug(raw_slug)?;
    let dir = wiki_dir(workspace_root);
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create wiki directory: {e}"))?;
    let path = dir.join(format!("{slug}.md"));
    fs::write(&path, content).map_err(|e| format!("Failed to write wiki page: {e}"))?;
    Ok(path)
}

pub fn delete_wiki_page(workspace_root: &Path, raw_slug: &str) -> Result<(), String> {
    let slug = sanitize_wiki_slug(raw_slug)?;
    let path = wiki_dir(workspace_root).join(format!("{slug}.md"));
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Failed to delete wiki page: {e}"))?;
    }
    Ok(())
}

/// Discovers the global and project AGENTS.md instruction files.
pub fn discover_instructions(
    home_dir: &Path,
    workspace_root: Option<&Path>,
) -> Vec<InstructionDoc> {
    let mut docs = Vec::new();
    let mut seen_paths = HashSet::new();

    let config_dir = global_config_dir(home_dir);
    let global_candidates: Vec<(String, PathBuf, bool)> = vec![
        (
            "Global AGENTS.md".into(),
            config_dir.join("AGENTS.md"),
            true,
        ),
        (
            "~/.agents/AGENTS.md".into(),
            home_dir.join(".agents").join("AGENTS.md"),
            false,
        ),
        (
            "~/.codex/AGENTS.md".into(),
            home_dir.join(".codex").join("AGENTS.md"),
            false,
        ),
    ];

    for (label, path, editable) in global_candidates {
        if let Ok(content) = fs::read_to_string(&path) {
            if !content.trim().is_empty() {
                let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if seen_paths.insert(canon) {
                    let bytes = content.len();
                    docs.push(InstructionDoc {
                        scope: "global".into(),
                        label,
                        path: path.display().to_string(),
                        content,
                        bytes,
                        editable,
                    });
                }
            }
        }
    }

    if let Some(root) = workspace_root {
        let project_candidates = [("Project AGENTS.md", root.join("AGENTS.md"))];
        for (label, path) in project_candidates {
            if let Ok(content) = fs::read_to_string(&path) {
                if !content.trim().is_empty() {
                    let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    if seen_paths.insert(canon) {
                        let bytes = content.len();
                        docs.push(InstructionDoc {
                            scope: "project".into(),
                            label: label.into(),
                            path: path.display().to_string(),
                            content,
                            bytes,
                            editable: false,
                        });
                    }
                }
            }
        }
    }

    docs
}

pub fn save_global_instruction(
    home_dir: &Path,
    filename: &str,
    content: &str,
) -> Result<PathBuf, String> {
    let clean = match filename.trim() {
        "AGENTS.md" => "AGENTS.md",
        _ => return Err("Global instruction filename must be AGENTS.md".into()),
    };
    let dir = global_config_dir(home_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create config dir: {e}"))?;
    let path = dir.join(clean);
    fs::write(&path, content).map_err(|e| format!("Failed to write {clean}: {e}"))?;
    Ok(path)
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…[truncated]", &text[..end])
}

/// Assembles a bounded context prefix containing global/project instruction files and the
/// project's LLM wiki index so every backend shares the same memory across model switches.
pub fn assemble_workspace_context(
    home_dir: &Path,
    workspace_root: Option<&Path>,
) -> Option<String> {
    let instructions = discover_instructions(home_dir, workspace_root);
    let wiki_pages = workspace_root
        .map(list_wiki_pages)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.exists_on_disk && !p.content.trim().is_empty())
        .collect::<Vec<_>>();

    if instructions.is_empty() && wiki_pages.is_empty() {
        return None;
    }

    let mut out = String::from("<cockpit_memory>\n");

    for doc in &instructions {
        let snippet = truncate_utf8_bytes(doc.content.trim(), MAX_SINGLE_FILE_BYTES);
        let section = format!("## {} ({})\n{}\n\n", doc.label, doc.scope, snippet);
        if out.len() + section.len() > MAX_CONTEXT_BYTES {
            break;
        }
        out.push_str(&section);
    }

    if !wiki_pages.is_empty() {
        out.push_str(
            "## Project LLM Wiki (.cockpit/wiki/)\n\
             Shared per-project markdown wiki persisted on disk. Read linked pages or update `.cockpit/wiki/*.md` when recording durable project decisions.\n\n",
        );

        let page_list = wiki_pages
            .iter()
            .map(|p| format!("- `{}` ({} B)", p.rel_path, p.bytes))
            .collect::<Vec<_>>()
            .join("\n");
        let toc = format!("Available wiki pages:\n{page_list}\n\n");
        if out.len() + toc.len() <= MAX_CONTEXT_BYTES {
            out.push_str(&toc);
        }

        // Always prioritize `index.md`, then recent `log.md`, then any remaining pages within budget.
        for page in &wiki_pages {
            let budget = MAX_CONTEXT_BYTES.saturating_sub(out.len() + 64);
            if budget < 200 {
                break;
            }
            let snippet =
                truncate_utf8_bytes(page.content.trim(), budget.min(MAX_SINGLE_FILE_BYTES));
            out.push_str(&format!("### {}\n{}\n\n", page.rel_path, snippet));
        }
    }

    out.push_str("</cockpit_memory>");
    Some(out)
}

fn run_git_sync(workspace_root: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(workspace_root)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn collect_workspace_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        if files.len() >= MAX_WORKSPACE_FILES {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();

        for path in children {
            if files.len() >= MAX_WORKSPACE_FILES {
                break;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if path.is_dir() {
                if SKIP_DIRS.contains(&name) {
                    continue;
                }
                stack.push(path);
            } else if path.is_file() {
                if let Ok(rel) = path.strip_prefix(root) {
                    let normalized = rel.to_string_lossy().replace('\\', "/");
                    files.push(normalized);
                }
            }
        }
    }

    files.sort();
    files
}

fn parse_git_status_porcelain(raw: &str) -> Vec<GitFileChange> {
    let mut changes = Vec::new();
    for line in raw.lines() {
        if line.len() < 4 {
            continue;
        }
        let xy = &line[..2];
        let raw_path = line[3..].trim();
        let path = raw_path
            .rsplit_once(" -> ")
            .map(|(_, dst)| dst)
            .unwrap_or(raw_path)
            .trim_matches('"')
            .to_string();
        let status = if xy == "??" {
            "??"
        } else if xy.contains('D') {
            "D"
        } else if xy.contains('A') {
            "A"
        } else {
            "M"
        };
        changes.push(GitFileChange {
            status: status.into(),
            path,
        });
    }
    changes
}

/// Inspects a workspace directory for live git branch/status, files for `@` mentions,
/// `.cockpit/wiki/*.md` pages, and global/project instruction docs.
pub fn inspect_workspace(home_dir: &Path, workspace_root: &Path) -> WorkspaceSnapshot {
    let branch = run_git_sync(workspace_root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "main".into());

    let git_changes = run_git_sync(workspace_root, &["status", "--porcelain=v1"])
        .map(|s| parse_git_status_porcelain(&s))
        .unwrap_or_default();

    let files = collect_workspace_files(workspace_root);
    let wiki_pages = list_wiki_pages(workspace_root);
    let instructions = discover_instructions(home_dir, Some(workspace_root));

    let mut hash_material = String::new();
    for p in &wiki_pages {
        if p.exists_on_disk {
            hash_material.push_str(&p.slug);
            hash_material.push(':');
            hash_material.push_str(&p.content);
            hash_material.push('\n');
        }
    }
    for doc in &instructions {
        hash_material.push_str(&doc.path);
        hash_material.push(':');
        hash_material.push_str(&doc.content);
        hash_material.push('\n');
    }
    let memory_sha256 = sha256_hex(hash_material.as_bytes());

    WorkspaceSnapshot {
        branch,
        git_changes,
        files,
        wiki_pages,
        instructions,
        memory_sha256,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::new_id;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cockpit-mem-{label}-{}", new_id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sanitizes_wiki_slugs_and_blocks_traversal() {
        assert_eq!(
            sanitize_wiki_slug("Architecture.md").unwrap(),
            "architecture"
        );
        assert_eq!(sanitize_wiki_slug("Auth Flow").unwrap(), "auth-flow");
        assert!(sanitize_wiki_slug("../secret").is_err());
        assert!(sanitize_wiki_slug("a/b").is_err());
        assert!(sanitize_wiki_slug("   ").is_err());
    }

    #[test]
    fn saves_wiki_and_assembles_global_and_project_context() {
        let home = temp_dir("home");
        let repo = temp_dir("repo");

        save_global_instruction(&home, "AGENTS.md", "Always write concise Rust.").unwrap();
        fs::write(repo.join("AGENTS.md"), "Project uses Tauri v2 + Svelte 5.").unwrap();
        for dir in [repo.clone(), global_config_dir(&home), home.join(".claude")] {
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("CLAUDE.md"), "obsolete instructions").unwrap();
        }
        assert!(save_global_instruction(&home, "CLAUDE.md", "overwrite").is_err());
        assert_eq!(
            fs::read_to_string(global_config_dir(&home).join("CLAUDE.md")).unwrap(),
            "obsolete instructions"
        );
        save_wiki_page(&repo, "index", "# Cockpit Wiki\nSee [[architecture]].").unwrap();
        save_wiki_page(&repo, "architecture", "SQLite holds sessions and bindings.").unwrap();

        let snap = inspect_workspace(&home, &repo);
        assert!(snap
            .wiki_pages
            .iter()
            .any(|p| p.slug == "index" && p.exists_on_disk));
        assert!(snap
            .wiki_pages
            .iter()
            .any(|p| p.slug == "architecture" && p.exists_on_disk));
        assert!(snap
            .instructions
            .iter()
            .any(|d| d.scope == "global" && d.editable));
        assert!(snap.instructions.iter().any(|d| d.scope == "project"));

        let ctx = assemble_workspace_context(&home, Some(&repo)).unwrap();
        assert!(ctx.contains("Always write concise Rust."));
        assert!(ctx.contains("Project uses Tauri v2 + Svelte 5."));
        assert!(!ctx.contains("obsolete instructions"));
        assert!(ctx.contains(".cockpit/wiki/index.md"));
        assert!(ctx.contains(".cockpit/wiki/architecture.md"));

        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn workspace_file_walk_skips_heavy_directories() {
        let repo = temp_dir("walk");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        fs::write(repo.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(repo.join("node_modules/pkg/index.js"), "").unwrap();

        let files = collect_workspace_files(&repo);
        assert_eq!(files, vec!["src/main.rs".to_string()]);

        let _ = fs::remove_dir_all(&repo);
    }
}
