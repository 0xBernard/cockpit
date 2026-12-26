use super::*;
use crate::store::admission::WriterHold;

pub(crate) fn requires_writer(def: &WorkflowDefinition) -> bool {
    def.on_failure.is_some()
        || def.steps.iter().any(|step| {
            matches!(
                step,
                WorkflowStepDef::Skill {
                    sandbox: SandboxPolicy::WorkspaceWrite,
                    ..
                } | WorkflowStepDef::Skill {
                    side_effecting: true,
                    ..
                } | WorkflowStepDef::Script { .. }
                    | WorkflowStepDef::Check { skipped: false, .. }
            )
        })
}

// Workflows sharing a workspace can still edit different worktrees. Resolve
// the checkout selected by the runner, including a reused session worktree.
pub(super) enum Target<'a> {
    Existing(&'a Path),
    New {
        path: &'a Path,
        branch: Option<&'a str>,
    },
}

fn checkout_key(root: &Path) -> Result<String, String> {
    let name = root.to_str().ok_or("Invalid checkout path")?;
    Ok(format!("checkout:{}", sha256_hex(name.as_bytes())))
}

fn branch_key(repository: &str, branch: &str) -> String {
    // Match the case-insensitive protection used by plan publication.
    format!(
        "branch:{repository}:{}",
        sha256_hex(branch.to_ascii_lowercase().as_bytes())
    )
}

fn stack_branches(job: &crate::plan_run::Journal) -> impl Iterator<Item = String> + '_ {
    job.snapshot
        .branches
        .iter()
        .map(|b| branch_key(&job.repository, b))
}

fn checkout_root(dir: &Path) -> Result<PathBuf, String> {
    let root = dir.canonicalize().map_err(|_| "Checkout is unavailable")?;
    for p in root.ancestors() {
        if p.join(".git")
            .try_exists()
            .map_err(|_| "Cannot inspect checkout")?
        {
            return Ok(p.to_owned());
        }
    }
    Ok(root)
}

fn checkout_resources(
    target: Target<'_>,
    workspace: &WorkspaceRecord,
) -> Result<Vec<String>, String> {
    match target {
        Target::Existing(path) => {
            let root = checkout_root(path)?;
            let mut keys = vec![checkout_key(&root)?];
            if root
                .join(".git")
                .try_exists()
                .map_err(|_| "Cannot inspect checkout")?
            {
                let head = crate::plan_run::stack_git()
                    .current_dir(&root)
                    .args(["symbolic-ref", "--quiet", "HEAD"])
                    .output()
                    .map_err(|_| "Cannot read checkout branch")?;
                match head.status.code() {
                    Some(0) => {
                        let name = std::str::from_utf8(&head.stdout)
                            .map_err(|_| "Invalid checkout branch")?
                            .trim_end()
                            .strip_prefix("refs/heads/")
                            .ok_or("Invalid checkout branch")?;
                        keys.push(branch_key(&crate::plan_run::repository_id(&root)?, name));
                    }
                    Some(1) => {} // Detached HEAD owns a checkout, never the source branch.
                    _ => return Err("Cannot identify checkout branch".into()),
                }
            }
            Ok(keys)
        }
        Target::New { path, branch } => {
            // Reserve before git worktree add. The generated leaf does not exist
            // yet, and the configured worktree root may traverse a symlink.
            let parent = path
                .ancestors()
                .find(|p| p.exists())
                .ok_or("Worktree root unavailable")?;
            let root = parent
                .canonicalize()
                .map_err(|_| "Worktree root unavailable")?
                .join(
                    path.strip_prefix(parent)
                        .map_err(|_| "Invalid worktree path")?,
                );
            let mut keys = vec![checkout_key(&root)?];
            if let Some(name) = branch {
                let repo = checkout_root(Path::new(&workspace.root_path))?;
                keys.push(branch_key(&crate::plan_run::repository_id(&repo)?, name));
            }
            Ok(keys)
        }
    }
}

impl PipelineRunner {
    fn shared_resource(&self, workspace: &WorkspaceRecord) -> Option<String> {
        let root = Path::new(&workspace.root_path).canonicalize().ok();
        let config = self.config.read().unwrap();
        config
            .workspaces
            .get(&workspace.id)
            .or_else(|| config.workspaces.get(&workspace.root_path))
            .or_else(|| {
                config
                    .workspaces
                    .values()
                    .find(|c| root.is_some() && c.root_path == root)
            })
            .and_then(|cfg| cfg.resource_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|id| format!("shared:{}", sha256_hex(id.as_bytes())))
    }

    // A stack writes in freshly allocated detached children. Its shared
    // publication targets are reserved before the first child starts.
    pub(crate) fn reserve_stack(
        &self,
        job: &crate::plan_run::Journal,
    ) -> Result<Option<WriterHold>, String> {
        let workspace = self
            .db
            .get_workspace(&job.run.workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or("Workspace unavailable")?;
        let resources: Vec<_> = stack_branches(job)
            .chain(self.shared_resource(&workspace))
            .collect();
        self.db
            .reserve_writer(&resources, None, Some(&job.run.id))
            .map_err(|e| e.to_string())
    }

    pub(super) fn admit_writer(
        &self,
        workspace: &WorkspaceRecord,
        def: &WorkflowDefinition,
        run_id: &str,
        stack: Option<&str>,
        target: Target<'_>,
    ) -> Result<Option<WriterHold>, WorkflowError> {
        if !requires_writer(def) {
            return Ok(None);
        }
        let mut resources =
            checkout_resources(target, workspace).map_err(WorkflowError::InvalidState)?;
        resources.extend(self.shared_resource(workspace));
        self.db
            .reserve_writer(&resources, Some(run_id), stack)
            .map_err(|e| WorkflowError::Storage(e.to_string()))?
            .map(Some)
            .ok_or_else(|| {
                WorkflowError::SessionBusy(
                    "Another writer owns this checkout, branch or shared resource. Inspect active runs and gates.".into()
                )
            })
    }

    pub(super) fn preflight_trigger_permissions(
        &self,
        def: &WorkflowDefinition,
        workspace: &WorkspaceRecord,
        explicit_profile: Option<&str>,
    ) -> Result<(), WorkflowError> {
        for step in &def.steps {
            let WorkflowStepDef::Skill {
                id,
                provider: Some(name),
                sandbox,
                network,
                ..
            } = step
            else {
                continue;
            };
            let (backend, _, guarded_cli) =
                self.resolve_workflow_provider(name, workspace, &def.id)?;
            if *network && (guarded_cli || backend.guarded_transport().is_some()) {
                return Err(WorkflowError::ProviderUnavailable(format!(
                    "Guarded provider '{name}' cannot grant network access at step '{id}'."
                )));
            }
            let caps = backend.capabilities().sandbox;
            let (profile, _, explicit) = resolve_step_permissions(
                &self.config.read().unwrap(),
                &self.db,
                None,
                workspace,
                explicit_profile,
                *sandbox,
                None,
            )
            .map_err(WorkflowError::InvalidState)?;
            if (explicit || caps != SandboxCapabilities::default())
                && check_enforcement(&profile, &caps).is_err()
            {
                return Err(WorkflowError::ProviderUnavailable(format!(
                    "Provider '{name}' cannot enforce the required permission profile at step '{id}'."
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn start_stack_child(
        &self,
        mut def: WorkflowDefinition,
        req: StartWorkflowRequest,
        stack: &str,
        allowed: &[String],
        receipt: Option<diagnostics::FailureReceipt>,
    ) -> Result<StartRunResult, WorkflowError> {
        let orch = RunOrchContext {
            stack_paths: Some(allowed.to_vec()),
            ..Default::default()
        };
        self.start_with_definition(&mut def, req, orch, Some((stack, receipt)))
    }
}

impl PipelineRunner {
    /// Called under the daemon lock, before scheduling or accepting requests.
    pub fn recover_writer_reservations(&self) -> Result<(), String> {
        for pending in self.db.writer_candidates().map_err(|e| e.to_string())? {
            if serde_json::from_str::<WorkflowDefinition>(&pending.definition)
                .is_ok_and(|def| !requires_writer(&def))
            {
                continue;
            }
            let ws = self
                .db
                .get_workspace(&pending.workspace)
                .map_err(|e| e.to_string())?
                .ok_or("Missing workspace for pending writer")?;
            let root = Path::new(pending.worktree.as_deref().unwrap_or(&ws.root_path));
            // Keep prior durable links for disconnected volumes. For legacy
            // runs also protect the recorded location if Git is unavailable.
            let mut resources = checkout_resources(Target::Existing(root), &ws).or_else(|_| {
                checkout_key(&root.canonicalize().unwrap_or_else(|_| root.to_owned()))
                    .map(|k| vec![k])
            })?;
            resources.extend(self.shared_resource(&ws));
            if let Some((id, _)) = pending
                .key
                .as_deref()
                .and_then(|s| s.strip_prefix("local-stack:write:"))
                .and_then(|s| s.split_once(':'))
            {
                if let Ok(job) = self.db.local(id) {
                    resources.extend(stack_branches(&job));
                }
            }
            self.db
                .restore_writer(&pending.run, &resources)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
