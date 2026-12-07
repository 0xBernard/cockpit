use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub source: String,
    pub path: String,
}

/// Discovers read-only `SKILL.md` definitions across workspace `.agents/skills`,
/// `~/.agents/skills`, and user-configured `skill_dirs` (first match wins per skill name).
pub fn discover_skills(
    workspace_root: Option<&Path>,
    home_dir: &Path,
    skill_dirs: &[PathBuf],
) -> Vec<SkillSummary> {
    let mut roots: Vec<(PathBuf, &str)> = Vec::new();
    if let Some(ws) = workspace_root {
        roots.push((ws.join(".agents").join("skills"), "workspace"));
    }
    roots.push((home_dir.join(".agents").join("skills"), "user"));
    for dir in skill_dirs {
        roots.push((dir.clone(), "configured"));
        roots.push((dir.join("skills"), "configured"));
    }

    let mut found: BTreeMap<String, SkillSummary> = BTreeMap::new();
    for (root, source) in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir_path = entry.path();
            if !dir_path.is_dir() {
                continue;
            }
            let Some(folder_name) = dir_path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if folder_name.starts_with('.') {
                continue;
            }
            let skill_file = dir_path.join("SKILL.md");
            if !skill_file.is_file() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&skill_file) else {
                continue;
            };
            let (parsed_name, description) = parse_skill_frontmatter(&raw, folder_name);
            let key = parsed_name.clone();
            found.entry(key).or_insert_with(|| SkillSummary {
                name: parsed_name,
                description,
                source: source.to_string(),
                path: skill_file.display().to_string(),
            });
        }
    }

    found.into_values().collect()
}

pub(crate) fn resolve_skill_markdown(
    workspace_root: &Path,
    home_dir: &Path,
    skill_dirs: &[PathBuf],
    skill_name: Option<&str>,
    fallback_prompt: &str,
) -> Result<String, String> {
    if let Some(name) = skill_name.map(str::trim).filter(|s| !s.is_empty()) {
        let mut candidates = vec![
            workspace_root
                .join(".agents")
                .join("skills")
                .join(name)
                .join("SKILL.md"),
            home_dir
                .join(".agents")
                .join("skills")
                .join(name)
                .join("SKILL.md"),
        ];
        for dir in skill_dirs {
            candidates.push(dir.join(name).join("SKILL.md"));
            candidates.push(dir.join("skills").join(name).join("SKILL.md"));
        }
        for cand in candidates {
            if let Ok(raw) = std::fs::read_to_string(&cand) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return Ok(trimmed.to_string());
                }
            }
        }
        if !fallback_prompt.trim().is_empty() {
            return Ok(fallback_prompt.trim().to_string());
        }
        return Err(format!(
            "Skill '{name}' not found in workspace .agents/skills, ~/.agents/skills, or configured skill_dirs."
        ));
    }

    let trimmed = fallback_prompt.trim();
    if trimmed.is_empty() {
        return Err("Skill step must specify either `skill` or `prompt`.".into());
    }
    Ok(trimmed.to_string())
}

fn parse_skill_frontmatter(raw: &str, fallback_name: &str) -> (String, String) {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let mut name = fallback_name.to_string();
    let mut description = String::new();

    if let Some(rest) = trimmed.strip_prefix("---") {
        let rest = rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'));
        if let Some(body) = rest {
            for line in body.lines() {
                let line_trimmed = line.trim();
                if line_trimmed == "---" {
                    break;
                }
                if let Some(val) = line_trimmed.strip_prefix("name:") {
                    let clean = unquote_yaml_scalar(val);
                    if !clean.is_empty() {
                        name = clean;
                    }
                } else if let Some(val) = line_trimmed.strip_prefix("description:") {
                    let clean = unquote_yaml_scalar(val);
                    if !clean.is_empty() {
                        description = clean;
                    }
                }
            }
        }
    }

    (name, description)
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].replace("\\\"", "\"").trim().to_string()
    } else {
        s.to_string()
    }
}
