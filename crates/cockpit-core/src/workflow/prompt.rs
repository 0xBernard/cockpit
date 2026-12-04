use super::{checks::truncate_utf8_prefix, schema::WorkflowDefinition, skills::resolve_skill_markdown, StepFeedback};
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
    def: &WorkflowDefinition,
    step_id: &str,
    step_title: &str,
    skill_name: Option<&str>,
    fallback_prompt: &str,
    sandbox: SandboxPolicy,
    fresh_context: bool,
    captures_plan: bool,
    include_diff: bool,
    attempt: u32,
    provider_id: &str,
    transport_kind: &str,
    model_id: &str,
    reasoning_effort: Option<String>,
    feedback: &StepFeedback,
) -> TurnInput {
    let skill_body = resolve_skill_markdown(
        workspace_root,
        home_dir,
        skill_dirs,
        skill_name,
        fallback_prompt,
    )
    .unwrap_or_else(|_| fallback_prompt.trim().to_string());
    let repo_doc = read_repo_instructions_fallback(workspace_root);

    let mut seed_sections = Vec::new();
    seed_sections.push(format!(
        "<cockpit_skill step=\"{step_id}\" sandbox=\"{sandbox:?}\">\n{}\n</cockpit_skill>",
        skill_body.trim()
    ));
    if let Some(doc) = repo_doc {
        seed_sections.push(format!(
            "<repository_context>\n{}\n</repository_context>",
            doc.trim()
        ));
    }
    let full_seed = seed_sections.join("\n\n");

    let diff_block = if include_diff {
        collect_workspace_diff_summary(workspace_root).await
    } else {
        None
    };

    // Determine binding strategy:
    // - ReadOnly steps NEVER touch `session_bindings` (`resume_binding = false`).
    //   If `captures_plan && !fresh_context && attempt > 1`, resume the plan step's own
    //   ReadOnly `provider_session_id` via `explicit_provider_session_id`.
    // - WorkspaceWrite steps with `!fresh_context` use `resume_binding = true` so
    //   `implement -> auto-fix -> post-review revise` share one cached write thread.
    let (resume_binding, explicit_remote_id, has_existing_remote) = match sandbox {
        SandboxPolicy::ReadOnly => {
            if !fresh_context && captures_plan && attempt > 1 {
                let prev_sid = db
                    .latest_step_provider_session_id(&run.id, step_id)
                    .ok()
                    .flatten();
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
                (true, None, warm.is_some())
            }
        }
    };

    let seed_prefix = if has_existing_remote {
        None
    } else {
        Some(full_seed)
    };

    let mut delta_parts: Vec<String> = Vec::new();

    // Include approved plan on first write step, fresh-context steps, or whenever not yet in thread.
    if !captures_plan {
        if let Some(ref plan_md) = run.approved_plan_md {
            if !has_existing_remote || fresh_context {
                delta_parts.push(format!(
                    "<approved_plan>\n{}\n</approved_plan>",
                    plan_md.trim()
                ));
            }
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
    }

    if let Some(diff) = diff_block {
        delta_parts.push(format!(
            "<workspace_git_diff>\n{}\n</workspace_git_diff>",
            diff.trim()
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

    let user_text = match feedback {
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
    };

    let mut input = TurnInput::new(
        &run.session_id,
        provider_id,
        transport_kind,
        model_id,
        Mode::Work,
        user_text,
    );
    input.sandbox_policy = Some(sandbox);
    input.reasoning_effort = reasoning_effort;
    input.seed_prefix = seed_prefix;
    input.context_delta = context_delta;
    input.resume_binding = resume_binding;
    input.explicit_provider_session_id = explicit_remote_id;
    input
}

fn read_repo_instructions_fallback(workspace_root: &Path) -> Option<String> {
    for filename in ["AGENTS.md", "CLAUDE.md", "README.md"] {
        let path = workspace_root.join(filename);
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
    let stat = run_git_capture(workspace_root, &["diff", "--stat", "HEAD"]).await;
    let patch = run_git_capture(workspace_root, &["diff", "HEAD"]).await;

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
