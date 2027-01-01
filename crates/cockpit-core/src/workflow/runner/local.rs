//! Resolve an ordinary workflow for a local batch without creating a session,
//! running a command, probing a remote provider or rewriting approval gates.
use super::{
    detect_workspace_check_command, resolve_skill_markdown, sha256_hex, PipelineRunner,
    WorkflowDefinition, WorkflowRunRecord, WorkflowStepDef, WorkspaceRecord,
};
use crate::{
    plan_run::{Mode, Request},
    SandboxPolicy,
};
use std::{collections::BTreeMap, path::Path};

#[derive(Debug, Clone)]
pub(crate) struct LocalWorkflow {
    pub definition: WorkflowDefinition,
    pub provider_id: String,
    pub model_id: String,
    pub identity: String,
    pub permission_blocker: Option<String>,
    pub isolation_steps: Option<Vec<String>>,
    pub permission_notes: Vec<String>,
}

fn selected(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

impl PipelineRunner {
    pub(crate) fn local_worktree_dir(&self, workspace_id: &str) -> Option<std::path::PathBuf> {
        let root = self
            .config
            .read()
            .ok()?
            .worktrees
            .resolve_root_dir(&self.data_dir, &self.home_dir);
        crate::worktree::WorktreeManager::run_worktree_dir(&root, workspace_id).ok()
    }

    // The daemon owns the journal. Hold through the SQLite transition only.
    pub(crate) fn admit_local_compute(
        &self,
        limit: usize,
    ) -> Result<Option<std::sync::MutexGuard<'_, ()>>, String> {
        let guard = self
            .stack_admission
            .lock()
            .map_err(|_| "Stack scheduler unavailable")?;
        Ok((self.db.local_compute_in_use()? < limit).then_some(guard))
    }

    pub(super) fn gate_slot(
        &self,
        run: &WorkflowRunRecord,
    ) -> Result<Option<std::sync::MutexGuard<'_, ()>>, super::WorkflowError> {
        use super::WorkflowError;
        if !run
            .idempotency_key
            .as_deref()
            .is_some_and(|k| k.starts_with("local-stack:"))
        {
            return Ok(None);
        }
        let limit = self
            .config
            .read()
            .unwrap()
            .daemon
            .local_run_capacity
            .min(32);
        let slot = self.admit_local_compute(limit).map_err(WorkflowError::Storage)?
            .ok_or_else(|| WorkflowError::SessionBusy(
                "All local slots are in use. This decision is still pending. Retry when a slot opens.".into()
            ))?;
        self.db
            .check_stack_gate_owner(run)
            .map_err(WorkflowError::InvalidState)?;
        Ok(Some(slot))
    }

    pub(crate) fn local_driver_active(&self, run: &WorkflowRunRecord) -> bool {
        self.active_runs
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&run.session_id)
            .is_some_and(|entry| entry.run_id == run.id)
    }

    /// The base pair fills in unspecified settings. The ordinary runner
    /// resolves explicit per-step choices and tiers, with lock_provider off.
    pub(super) fn local_defaults(
        &self,
        provider: &Option<String>,
        model: &Option<String>,
        workspace: &WorkspaceRecord,
        def: &WorkflowDefinition,
    ) -> Result<(String, String), String> {
        def.validate_model_selections()?;
        crate::model_policy::validate_selection(
            provider.as_deref().unwrap_or_default(),
            model.as_deref().unwrap_or_default(),
        )?;
        if !def.uses_skills() {
            return Ok((String::new(), String::new()));
        }
        let cfg = self
            .config
            .read()
            .map_err(|_| "Provider settings unavailable")?;
        let skills = def.steps.iter().filter_map(|step| match step {
            WorkflowStepDef::Skill {
                provider,
                model,
                tier,
                ..
            } => Some((selected(provider), selected(model), *tier)),
            _ => None,
        });
        let workspace_provider = selected(&workspace.default_provider);
        let first_pin = skills.clone().find_map(|(provider, _, _)| provider);
        let provider = selected(provider)
            .or(workspace_provider)
            .or(first_pin)
            .or_else(|| {
                // Never guess between paid providers based on alphabetical order.
                let registry = self.registry.read().ok()?;
                let mut choices = cfg
                    .providers
                    .iter()
                    .filter(|(key, p)| p.enabled && registry.get(key).is_some());
                let (id, _) = choices.next()?;
                choices.next().is_none().then_some(id.as_str())
            })
            .ok_or("Choose a base provider for this workflow")?;
        let settings = cfg
            .providers
            .get(provider)
            .filter(|p| p.enabled)
            .ok_or_else(|| format!("Enable the selected provider '{provider}' first"))?;
        let model = selected(model)
            .or_else(|| {
                selected(&workspace.default_model).filter(|_| workspace_provider == Some(provider))
            })
            .or_else(|| {
                skills
                    .filter(|(p, _, _)| p.is_none_or(|p| p == provider))
                    .find_map(|(_, model, tier)| {
                        model.or_else(|| tier.and_then(|t| settings.tiers.resolve(t.as_str())))
                    })
            })
            .or_else(|| settings.tiers.resolve("medium"))
            .or_else(|| {
                settings
                    .model_catalog
                    .iter()
                    .map(|v| v.trim())
                    .find(|v| !v.is_empty())
            })
            .ok_or_else(|| format!("Choose a model or configure tiers for '{provider}'"))?;
        crate::model_policy::validate_selection(provider, model)?;
        crate::model_policy::validate_selection(&settings.transport, model)?;
        Ok((provider.to_owned(), model.to_owned()))
    }

    pub(crate) fn resolve_local_workflow(
        &self,
        workspace_root: &Path,
        req: &Request,
    ) -> Result<LocalWorkflow, String> {
        let workspace = self
            .db
            .get_workspace(&req.workspace_id)
            .map_err(|_| "Cannot load project settings")?
            .ok_or("Unknown project")?;
        let registered = Path::new(&workspace.root_path)
            .canonicalize()
            .map_err(|_| "Project folder unavailable")?;
        if workspace_root.canonicalize().ok() != Some(registered) {
            return Err("The project directory changed. Select the project again.".into());
        }
        let (original, scope) = self
            .scoped_definition(&req.workflow_id, Some(workspace_root))
            .map_err(|_| "Could not load this workflow. Validate it in the workflow editor.")?
            .ok_or("The selected workflow is no longer available")?;
        if original.id != req.workflow_id {
            return Err("Use the exact workflow ID without surrounding whitespace.".into());
        }
        if scope != req.workflow_scope {
            return Err("The workflow scope changed. Select it again.".into());
        }
        if original.trigger.is_some() || original.trigger_input_step().is_some() {
            return Err(
                "This workflow requires a trigger. Choose a manually runnable workflow.".into(),
            );
        }
        if original.on_failure.is_some() {
            return Err("Local runs cannot invoke failure hooks.".into());
        }
        if req.isolate_guarded_failure
            && (!original.uses_skills()
                || original
                    .steps
                    .iter()
                    .any(|s| matches!(s, WorkflowStepDef::Script { .. })))
        {
            return Err("Guarded failure isolation requires skills without scripts.".into());
        }
        let read_only = req.mode == Mode::ReadOnly;
        if read_only && !original.uses_skills() {
            return Err("Choose a read-only AI workflow without scripts or checks.".into());
        }
        if req.isolate_guarded_failure {
            // Do not silently choose a provider, workspace model or catalog entry.
            let base = selected(&req.provider_id)
                .ok_or("Select an explicit base provider for guarded failure isolation.")?;
            let cfg = self
                .config
                .read()
                .map_err(|_| "Provider settings unavailable")?;
            for step in &original.steps {
                let WorkflowStepDef::Skill {
                    id,
                    provider,
                    model,
                    tier,
                    ..
                } = step
                else {
                    continue;
                };
                let name = selected(provider).unwrap_or(base);
                let tier_model =
                    tier.and_then(|t| cfg.providers.get(name)?.tiers.resolve(t.as_str()));
                let requested = selected(&req.model_id).filter(|_| name == base);
                if selected(model)
                    .or(tier_model)
                    .or(requested)
                    .is_none_or(|value| value.eq_ignore_ascii_case("default"))
                {
                    return Err(format!("Select a model for guarded step '{id}'."));
                }
            }
        }
        let (provider_id, model_id) =
            self.local_defaults(&req.provider_id, &req.model_id, &workspace, &original)?;
        let mut definition = original.clone();
        definition.normalize_finding_filters();
        if definition.uses_skills() {
            self.resolve_step_models(&mut definition, &provider_id, &model_id, false)
                .map_err(|e| e.to_string())?;
        }
        // A stack creates a fresh session per plan. Resolve the same policy
        // as the driver before even the first script or provider can run.
        let mut permissions = BTreeMap::new();
        let mut default_permissions = true;
        let mut permission_blocker = None;
        let mut permission_notes = Vec::new();
        let mut isolation_steps = req.isolate_guarded_failure.then(Vec::new);
        let mut guarded_writer = false;
        let mut providers = BTreeMap::new();
        let mut pin_provider =
            |id: &str, require_read_only: bool, network: bool| -> Result<(), String> {
                let (backend, config, guarded_cli) = self
                    .resolve_workflow_provider(id, &workspace, &original.id)
                    .map_err(|e| e.to_string())?;
                let config = config.ok_or_else(|| format!("Provider '{id}' is not configured"))?;
                if req.isolate_guarded_failure
                    && (backend.guarded_transport().is_some()
                        || config.transport == "codex_guarded")
                    && !crate::supports_guarded_failure_isolation(backend.as_ref(), Some(&config))
                {
                    return Err(format!("Provider '{id}' cannot isolate guarded failures."));
                }
                if network && (guarded_cli || backend.guarded_transport().is_some()) {
                    return Err(format!(
                        "Guarded provider '{id}' cannot grant network access."
                    ));
                }
                let capabilities = backend.capabilities();
                if require_read_only && !capabilities.supports_readonly_sandbox {
                    return Err(format!("Provider '{id}' cannot enforce read-only access."));
                }
                providers.insert(id.to_owned(), (config, capabilities));
                Ok(())
            };
        if definition.uses_skills() {
            pin_provider(&provider_id, false, false)?;
        }
        let skill_dirs = self
            .config
            .read()
            .map_err(|_| "Skill settings unavailable")?
            .skill_dirs
            .clone();
        for step in &mut definition.steps {
            match step {
                WorkflowStepDef::Script {
                    side_effecting: true,
                    ..
                }
                | WorkflowStepDef::Skill {
                    side_effecting: true,
                    ..
                } => {
                    return Err(format!(
                        "Step '{}' is marked side-effecting. Choose a local workflow.",
                        step.id()
                    ))
                }
                WorkflowStepDef::Check { .. } | WorkflowStepDef::Script { .. } if read_only => {
                    return Err("Read-only workflows cannot run scripts or checks.".into())
                }
                WorkflowStepDef::Skill {
                    id,
                    provider,
                    sandbox,
                    network,
                    skill,
                    prompt,
                    ..
                } => {
                    if read_only && (*sandbox != SandboxPolicy::ReadOnly || *network) {
                        return Err(format!("Step '{id}' requires more than read-only access."));
                    }
                    let name = provider.as_deref().ok_or("Missing step provider")?;
                    pin_provider(name, *sandbox == SandboxPolicy::ReadOnly, *network)?;
                    let (backend, pcfg, guarded_cli) = self
                        .resolve_workflow_provider(name, &workspace, &original.id)
                        .map_err(|e| e.to_string())?;
                    if let Some(steps) = &mut isolation_steps {
                        if crate::supports_guarded_failure_isolation(
                            backend.as_ref(),
                            pcfg.as_ref(),
                        ) {
                            steps.push(id.clone());
                        } else {
                            permission_notes
                                .push(format!("Step '{id}' requires manual recovery if it fails."));
                        }
                    }
                    guarded_writer |= *sandbox == SandboxPolicy::WorkspaceWrite
                        && (guarded_cli || backend.guarded_transport().is_some());
                    let (profile, _, _) = super::resolve_step_permissions(
                        &*self
                            .config
                            .read()
                            .map_err(|_| "Provider settings unavailable")?,
                        &self.db,
                        None,
                        &workspace,
                        None,
                        *sandbox,
                        backend.supports_native_workflow().then_some(name),
                    )?;
                    if profile.name == "provider_native" && !profile.strict_enforcement {
                        let limits = backend.capabilities().sandbox.limitations.join(" ");
                        permission_notes.push(format!(
                            "Step '{id}' uses native permissions for '{name}'. {limits}"
                        ));
                    }
                    let mut baseline =
                        crate::permissions::PermissionProfile::workspace_edit_supervised();
                    super::constrain_step_profile(&mut baseline, *sandbox);
                    default_permissions &= profile == baseline;
                    permissions.insert(id.clone(), (name.to_owned(), profile));
                    // A preceding plan may have changed its own SKILL.md. Inline
                    // the same resolved Markdown the prompt builder would use.
                    if selected(skill).is_some_and(|name| {
                        matches!(name, "." | "..") || name.contains(['/', '\\', ':'])
                    }) {
                        return Err(format!("Step '{id}' must use a skill name, not a path."));
                    }
                    *prompt = resolve_skill_markdown(
                        workspace_root,
                        &self.home_dir,
                        &skill_dirs,
                        skill.as_deref(),
                        prompt,
                    )
                    .map_err(|why| format!("Step '{id}': {why}"))?;
                    *skill = None;
                }
                WorkflowStepDef::Check { id, command, .. } if command.trim() == "auto" => {
                    *command = detect_workspace_check_command(workspace_root).ok_or_else(|| {
                        format!("Cannot detect a command for '{id}'. Configure it in the workflow.")
                    })?;
                }
                _ => {}
            }
        }
        if isolation_steps.as_ref().is_some_and(Vec::is_empty) {
            return Err("Selected skill providers cannot isolate guarded failures.".into());
        }
        definition.validate(Some(&provider_id))?;
        if definition.has_plan_gate() && self.plan_approval(&definition).is_none() {
            return Err("The required read-only planning gate is unavailable.".into());
        }

        for (step, (name, profile)) in &permissions {
            let caps = &providers[name].1.sandbox;
            if super::check_enforcement(profile, caps).is_err() {
                permission_blocker = Some(format!(
                    "Step '{step}' cannot start. Provider '{name}' cannot enforce the required permission profile '{}'. Select a compatible provider.",
                    profile.name
                ));
                break;
            }
        }

        let host = self
            .config
            .read()
            .map_err(|_| "Workspace settings unavailable")?
            .workspaces
            .get(&workspace.id)
            .cloned()
            .unwrap_or_default();
        let ci = host.guarded_ci_files;
        if !host.review_checks.is_empty() {
            permission_notes.push(format!(
                "Configured checks for guarded reviewers: {}",
                host.review_checks
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if guarded_writer && !ci.is_empty() {
            permission_notes.push(format!(
                "Workspace CI permissions for guarded tools: {}",
                ci.join(", ")
            ));
        }
        // Only the digest crosses the preview boundary. Never send workspace
        // environment values or private provider settings to the client.
        let env = self.resolve_workspace_env_for(&workspace, workspace_root);
        // Older journals pinned the eight fields below. Only use that encoding
        // for the built-in policy. A different effective profile (including
        // native trust) or a new grant must require fresh approval.
        let settings = if default_permissions
            && ci.is_empty()
            && host.review_checks.is_empty()
            && isolation_steps.is_none()
        {
            serde_json::to_vec(&(
                scope,
                &original,
                &definition,
                &provider_id,
                &model_id,
                &req.reasoning_effort,
                providers,
                env,
            ))
        } else {
            serde_json::to_vec(&(
                scope,
                &original,
                &definition,
                &provider_id,
                &model_id,
                &req.reasoning_effort,
                providers,
                ci,
                env,
                permissions,
            ))
        };
        let identity = sha256_hex(&settings.map_err(|_| "Could not pin workflow settings")?);
        let identity = if host.review_checks.is_empty() && isolation_steps.is_none() {
            identity
        } else {
            sha256_hex(
                &serde_json::to_vec(&(identity, &isolation_steps, host.review_checks))
                    .map_err(|_| "Could not pin verification settings")?,
            )
        };
        Ok(LocalWorkflow {
            definition,
            provider_id,
            model_id,
            identity,
            permission_blocker,
            permission_notes,
            isolation_steps,
        })
    }
}

#[cfg(test)]
mod tests;
