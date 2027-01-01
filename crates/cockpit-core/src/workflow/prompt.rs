use super::{
    artifacts::{output_contract_prompt, resolve_input_ref, DEFAULT_INPUT_MAX_BYTES},
    checks::truncate_utf8_prefix,
    schema::{OutputSchema, OutputSpec, WorkflowDefinition},
    skills::resolve_skill_markdown,
    StepFeedback,
};
use crate::{store::WorkflowRunRecord, CockpitDb, Mode, SandboxPolicy, TurnInput};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;

const MAX_DIFF_PATCH_BYTES: usize = 8 * 1024;
const MAX_REPO_DOC_BYTES: usize = 6 * 1024;

#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_skill_turn_input(
    db: &CockpitDb,
    home_dir: &Path,
    workspace_root: &Path,
    skill_dirs: &[PathBuf],
    run: &WorkflowRunRecord,
    run_dir: Option<&Path>,
    attempt_dir: Option<&Path>,
    def: &WorkflowDefinition,
    step_id: &str,
    step_title: &str,
    skill_name: Option<&str>,
    fallback_prompt: &str,
    instructions: &str,
    sandbox: SandboxPolicy,
    fresh_context: bool,
    captures_plan: bool,
    include_diff: bool,
    stack: Option<(&Path, &[String])>,
    inputs: &[String],
    output: Option<&OutputSpec>,
    required_artifacts: &[String],
    attempt: u32,
    provider_id: &str,
    transport_kind: &str,
    guarded: bool,
    model_id: &str,
    reasoning_effort: Option<String>,
    feedback: &StepFeedback,
) -> Result<TurnInput, String> {
    crate::model_policy::validate_explicit_selection(provider_id, model_id)?;
    crate::model_policy::validate_selection(transport_kind, "")?;
    let skill_body = resolve_skill_markdown(
        workspace_root,
        home_dir,
        skill_dirs,
        skill_name,
        fallback_prompt,
    )?;
    let skill_section = format!(
        "<cockpit_skill step=\"{step_id}\" sandbox=\"{sandbox:?}\">\n{}\n</cockpit_skill>",
        skill_body.trim()
    );

    let diff_block = if let (true, Some((repo, paths))) = (include_diff, stack) {
        let repo = repo.to_owned();
        let root = workspace_root.to_owned();
        let base = run.worktree_base_ref.clone().ok_or("Missing review base")?;
        let paths = paths.to_vec();
        let patch = tokio::task::spawn_blocking(move || {
            crate::plan_run::review_diff(&repo, &root, &base, &paths)
        })
        .await
        .map_err(|e| format!("Could not collect full review diff: {e}"))??;
        Some(format!(
            "## Complete git diff against the approved base ({} bytes)\n{patch}",
            patch.len()
        ))
    } else if include_diff {
        collect_workspace_diff_summary(workspace_root).await
    } else {
        None
    };

    // Determine binding strategy:
    // - ReadOnly steps NEVER touch `session_bindings` (`resume_binding = false`).
    //   If `(!fresh_context && (captures_plan || matches!(feedback, StepFeedback::SchemaValidationFailed { .. } | StepFeedback::RequiredArtifactsMissing { .. })) && attempt > 1)`,
    //   resume this step's own ReadOnly `provider_session_id` via `explicit_provider_session_id`.
    // - WorkspaceWrite steps with `!fresh_context` use `resume_binding = true` so
    //   `implement -> auto-fix -> post-review revise` share one cached write thread.
    let retry_same_step = matches!(
        feedback,
        StepFeedback::SchemaValidationFailed { .. } | StepFeedback::RequiredArtifactsMissing { .. }
    );
    let (resume_binding, explicit_remote_id, has_existing_remote) = match sandbox {
        SandboxPolicy::ReadOnly => {
            if !fresh_context && (captures_plan || retry_same_step) && attempt > 1 {
                let prev_sid = db
                    .latest_step_provider_session_id(&run.id, step_id)
                    .ok()
                    .flatten();
                if let Some(id) = &prev_sid {
                    db.validate_provider_session(id)?;
                }
                let has_prev = prev_sid.is_some();
                (false, prev_sid, has_prev)
            } else {
                (false, None, false)
            }
        }
        SandboxPolicy::WorkspaceWrite => {
            if fresh_context {
                (false, None, false)
            } else {
                let warm = db
                    .get_active_binding(&run.session_id, provider_id, transport_kind, model_id)
                    .ok()
                    .flatten();
                if let Some(binding) = &warm {
                    db.validate_provider_session(&binding.provider_session_id)?;
                }
                (true, None, warm.is_some())
            }
        }
    };

    // A shared conversation may belong to another step or even another run.
    // Only the repository context is reusable. Always deliver this step's instructions.
    let mut delta_parts = Vec::new();
    let seed_prefix = if has_existing_remote {
        delta_parts.push(skill_section);
        None
    } else {
        let mut seed = skill_section;
        if let Some(doc) = read_repo_instructions_fallback(workspace_root) {
            seed.push_str(&format!(
                "\n\n<repository_context>\n{}\n</repository_context>",
                doc.trim()
            ));
        }
        Some(seed)
    };
    if !instructions.trim().is_empty() {
        delta_parts.push(format!(
            "<step_instructions>\n{}\n</step_instructions>",
            instructions.trim()
        ));
    }
    // Once the owner edits a plan, never send the old source plan alongside it.
    let has_plan_gate = def.has_plan_gate();
    let after_plan_gate = has_plan_gate && step_id != def.steps[0].id();
    if !captures_plan && !after_plan_gate {
        if let Some(ref plan_md) = run.approved_plan_md {
            delta_parts.push(format!(
                "<approved_plan>\n{}\n</approved_plan>",
                plan_md.trim()
            ));
        }
    }

    // Inject declared artifact inputs (`trigger.json` or `<step_id>/<file>`).
    if !inputs.is_empty() {
        let dir = run_dir.ok_or_else(|| {
            format!("Step '{step_id}' declares inputs, but run has no artifact directory.")
        })?;
        // A reference names one immutable input for this attempt. Preserve the
        // first label and order, and share the resolver's path normalization.
        let mut seen = std::collections::HashSet::new();
        for inp in inputs {
            let key = inp.trim().replace('\\', "/");
            let decision = after_plan_gate && key == super::approval::DECISION;
            if !seen.insert(key) {
                continue;
            }
            let mut raw = if decision {
                super::approval::approved_decision(run)?
            } else {
                let path = resolve_input_ref(dir, inp)?;
                std::fs::read_to_string(&path).map_err(|e| {
                    format!("Step '{step_id}' required input '{inp}' could not be read: {e}")
                })?
            };
            if after_plan_gate && inp.trim() == "run.json" {
                // Keep the original run metadata for replay, but exclude the
                // superseded source plan from the model's copy.
                let mut meta: serde_json::Map<String, serde_json::Value> =
                    serde_json::from_str(&raw).map_err(|e| format!("Invalid run.json: {e}"))?;
                meta.remove("approved_plan_md");
                raw = serde_json::Value::Object(meta).to_string();
            }
            let capped = truncate_utf8_prefix(raw.trim(), DEFAULT_INPUT_MAX_BYTES);
            delta_parts.push(format!(
                "<cockpit_step_input path=\"{inp}\">\n{capped}\n</cockpit_step_input>"
            ));
        }
    }

    // Surface artifact output directory to workspace_write skills or skills with required_artifacts.
    if !required_artifacts.is_empty() {
        if let Some(out_dir) = attempt_dir {
            delta_parts.push(format!(
                "<cockpit_required_artifacts out_dir=\"{}\">\nWrite non-empty files for: {}\n</cockpit_required_artifacts>",
                out_dir.display(),
                required_artifacts.join(", ")
            ));
        }
    }

    let structured_output = (transport_kind == "codex_cli" || guarded)
        && output.is_some_and(|spec| spec.schema != OutputSchema::Markdown);
    if let Some(spec) = output {
        delta_parts.push(output_contract_prompt(spec));
        if structured_output {
            delta_parts.push(
                "Do not send progress messages. Finish all tool calls, then return one JSON object as your entire final answer.".into(),
            );
        }
        if has_plan_gate && !after_plan_gate {
            delta_parts.push(super::approval::plan_draft_instruction());
        }
    }

    match feedback {
        StepFeedback::None => {}
        StepFeedback::HumanRevision {
            note,
            prior_check_output,
        } => {
            if let Some(out) = prior_check_output {
                delta_parts.push(format!(
                    "<prior_check_failure>\n{}\n</prior_check_failure>",
                    out.trim()
                ));
            }
            delta_parts.push(format!(
                "<human_gate_feedback>\n{}\n</human_gate_feedback>",
                note.trim()
            ));
        }
        StepFeedback::AutoFixCheck {
            check_title,
            command,
            exit_code,
            output,
        } => {
            let code_label = exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "timeout/signal".into());
            delta_parts.push(format!(
                "<verification_check_failed title=\"{check_title}\" command=\"{command}\" exit_code=\"{code_label}\">\n{}\n</verification_check_failed>",
                output.trim()
            ));
        }
        StepFeedback::SchemaValidationFailed {
            file,
            schema,
            error,
        } => {
            delta_parts.push(format!(
                "<output_schema_validation_failed file=\"{file}\" schema=\"{schema}\">\n\
                 Your previous response failed validation: {error}\n\
                 Reply again with valid output conforming strictly to the `<cockpit_output_contract>` schema.\n\
                 </output_schema_validation_failed>"
            ));
        }
        StepFeedback::RequiredArtifactsMissing { error } => {
            delta_parts.push(format!(
                "<required_artifacts_missing>\n\
                 {error}\n\
                 Ensure every required non-empty file is written before finishing.\n\
                 </required_artifacts_missing>"
            ));
        }
        StepFeedback::CountRuleFailed {
            step_title: count_title,
            matched_count,
            max_count,
            items_json,
        } => {
            delta_parts.push(format!(
                "<count_rule_failed title=\"{count_title}\" matched=\"{matched_count}\" max_allowed=\"{max_count}\">\n{}\n</count_rule_failed>",
                items_json.trim()
            ));
        }
    }

    if let Some(diff) = diff_block {
        delta_parts.push(format!(
            "<workspace_git_diff>\n{}\n</workspace_git_diff>",
            diff
        ));
    }

    let context_delta = if delta_parts.is_empty() {
        None
    } else {
        Some(delta_parts.join("\n\n"))
    };

    let skill_tag = skill_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!(" · skill: {s}"))
        .unwrap_or_default();

    let mut user_text = match feedback {
        StepFeedback::None => {
            format!(
                "[Workflow: {} · {}{}]\nGoal: {}",
                def.title, step_title, skill_tag, run.user_goal
            )
        }
        StepFeedback::HumanRevision { note, .. } => {
            format!(
                "[Workflow: {} · {}{} (Revision #{attempt})]\nGoal: {}\nFeedback: {}",
                def.title, step_title, skill_tag, run.user_goal, note
            )
        }
        StepFeedback::AutoFixCheck {
            check_title,
            command,
            exit_code,
            ..
        } => {
            let code_label = exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "timeout".into());
            format!(
                "[Workflow: {} · {}{} (Auto-Fix #{attempt})]\nCheck '{check_title}' (`{command}`) failed with exit code {code_label}. Diagnose and fix the failure while preserving the approved plan.",
                def.title, step_title, skill_tag
            )
        }
        StepFeedback::SchemaValidationFailed { file, schema, .. } => {
            format!(
                "[Workflow: {} · {}{} (Output Retry #{attempt})]\nPrevious output for `{file}` failed `{schema}` validation. Return valid output matching the schema.",
                def.title, step_title, skill_tag
            )
        }
        StepFeedback::RequiredArtifactsMissing { .. } => {
            format!(
                "[Workflow: {} · {}{} (Artifact Retry #{attempt})]\nOne or more required output artifacts were missing or empty. Produce them now.",
                def.title, step_title, skill_tag
            )
        }
        StepFeedback::CountRuleFailed {
            step_title: count_title,
            matched_count,
            max_count,
            ..
        } => {
            format!(
                "[Workflow: {} · {}{} (Auto-Fix #{attempt})]\nRule '{count_title}' matched {matched_count} item(s) (max allowed: {max_count}). Fix the reported items in `<count_rule_failed>`.",
                def.title, step_title, skill_tag
            )
        }
    };

    // Cold automatic retries need the original goal alongside the feedback.
    // Any edited plan is still sourced exclusively from the decision above.
    if !has_existing_remote
        && !matches!(
            feedback,
            StepFeedback::None | StepFeedback::HumanRevision { .. }
        )
    {
        user_text.push_str("\nGoal: ");
        user_text.push_str(&run.user_goal);
    }

    let mut input = TurnInput::new(
        &run.session_id,
        provider_id,
        transport_kind,
        model_id,
        Mode::Work,
        user_text,
    );
    input.structured_output = structured_output;
    input.sandbox_policy = Some(sandbox);
    input.reasoning_effort = reasoning_effort;
    input.seed_prefix = seed_prefix;
    input.context_delta = context_delta;
    input.resume_binding = resume_binding;
    input.explicit_provider_session_id = explicit_remote_id;
    Ok(input)
}

fn read_repo_instructions_fallback(workspace_root: &Path) -> Option<String> {
    for filename in ["AGENTS.md", "README.md"] {
        let path = workspace_root.join(filename);
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(&path) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let capped = truncate_utf8_prefix(trimmed, MAX_REPO_DOC_BYTES);
                return Some(format!("# {filename}\n{capped}"));
            }
        }
    }
    None
}

async fn collect_workspace_diff_summary(workspace_root: &Path) -> Option<String> {
    let status = run_git_capture(workspace_root, &["status", "--short"]).await;
    let stat = run_git_capture(
        workspace_root,
        &["diff", "--no-ext-diff", "--no-textconv", "--stat", "HEAD"],
    )
    .await;
    let patch = run_git_capture(
        workspace_root,
        &["diff", "--no-ext-diff", "--no-textconv", "HEAD"],
    )
    .await;

    let mut sections = Vec::new();
    if let Some(s) = status.filter(|s| !s.trim().is_empty()) {
        sections.push(format!("## git status --short\n{}", s.trim()));
    }
    if let Some(st) = stat.filter(|s| !s.trim().is_empty()) {
        sections.push(format!("## git diff --stat HEAD\n{}", st.trim()));
    }
    if let Some(p) = patch.filter(|s| !s.trim().is_empty()) {
        let capped = truncate_utf8_prefix(p.trim(), MAX_DIFF_PATCH_BYTES);
        sections.push(format!("## git diff HEAD (capped to 8KB)\n{capped}"));
    }

    #[cfg(unix)]
    if let Some(untracked) = untracked_summary(workspace_root).await {
        sections.push(untracked);
    }

    if sections.is_empty() {
        Some("Working tree has no uncommitted git diff against HEAD.".into())
    } else {
        Some(sections.join("\n\n"))
    }
}

async fn run_git_capture(workspace_root: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(workspace_root)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = tokio::time::timeout(Duration::from_secs(5), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

// An untracked file has no entry in the HEAD diff. Ask Git for literal paths
// and never infer filenames from the human-readable, quoted status output.
#[cfg(unix)]
async fn untracked_summary(root: &Path) -> Option<String> {
    use tokio::io::AsyncReadExt;

    let mut git = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut names = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        const LIMIT: u64 = 64 * 1024;
        git.stdout
            .take()?
            .take(LIMIT)
            .read_to_end(&mut names)
            .await
            .ok()?;
        if names.len() == LIMIT as usize {
            // No more output needed. Discard the potentially partial last name.
            let _ = git.kill().await;
            names.truncate(names.iter().rposition(|&b| b == 0)? + 1);
        } else if !git.wait().await.ok()?.success() {
            return None;
        }
        Some(())
    })
    .await
    .ok()??;

    let root = root.to_owned();
    tokio::task::spawn_blocking(move || {
        let dir = std::fs::File::open(root).ok()?;
        let mut body = String::new();
        for name in names.split(|b| *b == 0).take(256) {
            let Ok(rel) = std::str::from_utf8(name) else {
                continue;
            };
            if let Some(text) = untracked_text(&dir, rel) {
                let section = format!("### {rel} (untracked)\n{text}\n\n");
                if body.len() + section.len() > MAX_DIFF_PATCH_BYTES {
                    break;
                }
                body.push_str(&section);
            }
        }
        (!body.is_empty()).then(|| format!("## Untracked file contents (capped)\n{body}"))
    })
    .await
    .ok()?
}

#[cfg(unix)]
fn untracked_text(root: &std::fs::File, rel: &str) -> Option<String> {
    use std::{
        ffi::CString,
        fs::File,
        io::Read,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::MetadataExt,
        },
        sync::OnceLock,
    };
    const LIMIT: usize = 2000;
    if rel.is_empty()
        || rel.ends_with('/')
        || rel.contains(['<', '>'])
        || rel.split('/').any(|p| p.starts_with('.'))
        || crate::plan_run::validate_scope(&[rel.to_owned()]).is_err()
        || rel.to_ascii_lowercase().split('/').any(|p| {
            [
                "secret",
                "credential",
                "password",
                "token",
                "private_key",
                "private-key",
            ]
            .iter()
            .any(|word| p.contains(word))
        })
    {
        return None;
    }

    // Resolve each component relative to a pinned directory handle. O_NOFOLLOW
    // also protects against a directory being replaced after Git enumerated it.
    let mut file = root.try_clone().ok()?;
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        let name = CString::new(part).ok()?;
        let mut flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        if parts.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: both the parent fd and terminated component outlive this call.
        let fd = unsafe { libc::openat(file.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return None;
        }
        // SAFETY: openat returned a new descriptor owned by this function.
        file = unsafe { File::from_raw_fd(fd) };
    }
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() == 0 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take((LIMIT + 4) as u64).read_to_end(&mut bytes).ok()?;
    let text = match std::str::from_utf8(&bytes) {
        Ok(s) => s,
        Err(e) if e.error_len().is_none() && e.valid_up_to() >= LIMIT => {
            std::str::from_utf8(&bytes[..e.valid_up_to()]).ok()?
        }
        _ => return None,
    };
    static SECRET: OnceLock<regex::Regex> = OnceLock::new();
    let sensitive = SECRET.get_or_init(|| regex::Regex::new(
        r#"(?i)-----BEGIN [A-Z ]*PRIVATE KEY-----|(?:api[_-]?key|password|passwd|secret|token|authorization)["']?\s*[:=]|(?:sk-|gh[pousr]_|github_pat_|AKIA)[a-zA-Z0-9_-]{12,}"#
    ).unwrap());
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        || sensitive.is_match(text)
    {
        return None;
    }
    Some(truncate_utf8_prefix(text, LIMIT))
}

#[cfg(all(test, unix))]
mod untracked_review {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[tokio::test]
    async fn includes_new_source_without_ignored_files_secrets_links_or_binary() {
        let root = std::env::temp_dir().join(crate::store::new_id());
        fs::create_dir(&root).unwrap();
        assert!(std::process::Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(&root)
            .status()
            .unwrap()
            .success());
        fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
        fs::create_dir(root.join("ignored")).unwrap();
        fs::write(root.join("ignored/data"), "hidden-value").unwrap();
        fs::write(root.join("new λ.rs"), "fn new_source() {}").unwrap();
        for path in [
            ".env.local",
            "secrets.txt",
            "auth.json",
            "bad\nname.rs",
            "key.pem",
        ] {
            fs::write(root.join(path), "hidden-value").unwrap();
        }
        fs::write(root.join("settings"), "api_key = hidden-value").unwrap();
        fs::write(root.join("binary"), b"hidden-value\0").unwrap();
        symlink("ignored/data", root.join("link")).unwrap();
        symlink("ignored", root.join("dirlink")).unwrap();
        let dir = fs::File::open(&root).unwrap();
        assert!(untracked_text(&dir, "dirlink/data").is_none());
        assert!(untracked_text(&dir, "../file").is_none());
        let text = collect_workspace_diff_summary(&root).await.unwrap();
        assert!(text.contains("### new λ.rs (untracked)\nfn new_source() {}"));
        assert!(!text.contains("hidden-value"));
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn bounds_file_reads_and_total_output_on_utf8_boundaries() {
        let root = std::env::temp_dir().join(crate::store::new_id());
        fs::create_dir(&root).unwrap();
        assert!(std::process::Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(&root)
            .status()
            .unwrap()
            .success());
        for n in 0..10 {
            fs::write(root.join(format!("src{n}")), "界".repeat(800)).unwrap();
        }
        let text = untracked_summary(&root).await.unwrap();
        assert!(text.contains(&"界".repeat(666)));
        assert!(!text.contains(&"界".repeat(667)));
        assert!(text.contains("[truncated]"));
        assert!(text.len() <= MAX_DIFF_PATCH_BYTES);
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
#[test]
fn repo_instructions_read_agents_then_readme_only() {
    let dir = std::env::temp_dir().join(crate::store::new_id());
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("CLAUDE.md"), "retired").unwrap();
    assert!(read_repo_instructions_fallback(&dir).is_none());
    std::fs::write(dir.join("README.md"), "fallback").unwrap();
    assert_eq!(
        read_repo_instructions_fallback(&dir).unwrap(),
        "# README.md\nfallback"
    );
    std::fs::write(dir.join("AGENTS.md"), "primary").unwrap();
    assert_eq!(
        read_repo_instructions_fallback(&dir).unwrap(),
        "# AGENTS.md\nprimary"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
