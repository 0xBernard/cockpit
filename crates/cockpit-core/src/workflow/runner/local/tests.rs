//! Exercise real provider capability and model resolution, without invoking one.
use super::*;
use crate::{
    config::{Config, ModelTiersConfig, ProviderConfig},
    store::new_id,
    BackendRegistry, CockpitDb, TurnExecutor,
};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, RwLock},
};

const READ: &str = r#"
[[steps]]
kind = "skill"
id = "read"
title = "Read"
prompt = "Inspect the file"
sandbox = "read_only"
"#;

struct Fixture {
    root: PathBuf,
    runner: PipelineRunner,
    request: Request,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("workflow-choice-{}", new_id()));
        let flows = root.join("workflows");
        fs::create_dir_all(&flows).unwrap();
        let db = Arc::new(CockpitDb::open_in_memory().unwrap());
        let ws = db
            .upsert_workspace("Test", root.to_str().unwrap(), None, None)
            .unwrap();
        let mut cfg = Config::default();
        for (id, transport) in [
            ("first", "openai_compat"),
            ("second", "openai_compat"),
            ("weak", "opencode_cli"),
        ] {
            cfg.providers.insert(
                id.into(),
                ProviderConfig {
                    enabled: true,
                    transport: transport.into(),
                    tiers: ModelTiersConfig {
                        heavy: Some(format!("{id}-heavy")),
                        medium: Some(format!("{id}-medium")),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
        }
        let reg = BackendRegistry::from_config(&cfg);
        let runner = PipelineRunner::new(
            db.clone(),
            Arc::new(TurnExecutor::new(db)),
            Arc::new(RwLock::new(cfg)),
            Arc::new(RwLock::new(reg)),
            root.clone(),
            Some(flows),
        );
        let request = Request {
            workspace_id: ws.id,
            workflow_id: "task".into(),
            workflow_scope: "global".into(),
            ..Default::default()
        };
        Self {
            root,
            runner,
            request,
        }
    }
    fn save(&self, body: &str) {
        fs::write(
            self.root.join("workflows/task.toml"),
            format!("id = 'task'\ntitle = 'Example'\n{body}\n"),
        )
        .unwrap();
    }
    fn resolve(&self) -> Result<LocalWorkflow, String> {
        self.runner
            .resolve_local_workflow(&self.root, &self.request)
    }
}

#[test]
fn mixed_providers_retain_pins_tiers_and_approval_gates() {
    let mut f = Fixture::new();
    f.request.mode = Mode::ReadOnly;
    f.request.provider_id = Some("first".into());
    f.request.model_id = Some("unused-base".into());
    f.save(&format!(
        r#"{READ}
model = "my-model"
tier = "heavy"
[[steps]]
kind = "gate"
id = "confirm"
title = "Confirm"
[[steps]]
kind = "skill"
id = "review"
title = "Review"
provider = "second"
tier = "heavy"
fresh_context = true
sandbox = "read_only"
prompt = "Check"
"#
    ));
    let resolved = f.resolve().unwrap();
    assert!(matches!(&resolved.definition.steps[..],[
        WorkflowStepDef::Skill{model:Some(a),..},WorkflowStepDef::Gate{..},
        WorkflowStepDef::Skill{model:Some(b),..}
    ] if a=="my-model" && b=="second-heavy"));
    let update = |v| {
        f.runner
            .config
            .write()
            .unwrap()
            .providers
            .get_mut("second")
            .unwrap()
            .enabled = v
    };
    update(false);
    assert!(f.resolve().unwrap_err().contains("disabled"));
    update(true);
    *f.runner.registry.write().unwrap() = BackendRegistry::new();
    assert!(f.resolve().unwrap_err().contains("registered"));
}

#[test]
fn no_silent_provider_selection_or_widening_read_only() {
    let mut f = Fixture::new();
    f.save(READ);
    f.request.mode = Mode::ReadOnly;
    assert!(f.resolve().unwrap_err().contains("Choose a base provider"));
    f.save(&format!("{READ}provider = 'weak'"));
    assert!(f.resolve().unwrap_err().contains("cannot enforce"));
    f.save(&format!("{READ}provider = 'first'\nnetwork = true"));
    assert!(f.resolve().unwrap_err().contains("read-only"));
    f.save(&format!("{READ}provider = 'first'\n[[steps]]\nkind='check'\nid='test'\ntitle='Test'\ncommand='true'\nmax_auto_fix_attempts=0"));
    assert!(f.resolve().unwrap_err().contains("scripts or checks"));
    f.save(&format!("{READ}provider = 'first'"));
    let chosen = f.resolve().unwrap();
    assert_eq!(
        (chosen.provider_id.as_str(), chosen.model_id.as_str()),
        ("first", "first-medium")
    );
}

#[test]
fn pinned_skill_and_check_ignore_later_changes_but_invalidate_preview() {
    let mut f = Fixture::new();
    let skill = f.root.join(".agents/skills/greeting");
    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "Original text").unwrap();
    fs::write(f.root.join("Cargo.toml"), "").unwrap();
    f.save(&format!(
        "{}\nprovider = 'first'\nskill = 'greeting'\nverify = 'auto'",
        READ.replace("read_only", "workspace_write")
    ));
    let local = f.resolve().unwrap();
    fs::write(skill.join("SKILL.md"), "Changed text").unwrap();
    assert_ne!(local.identity, f.resolve().unwrap().identity);
    assert!(matches!(&local.definition.steps[..],[
        WorkflowStepDef::Skill{skill:None,prompt,..},
        WorkflowStepDef::Check{command,..}
    ] if prompt=="Original text" && command=="cargo test"));
    let dir = f.root.join(".cockpit/workflows");
    fs::create_dir_all(&dir).unwrap();
    fs::copy(f.root.join("workflows/task.toml"), dir.join("task.toml")).unwrap();
    assert!(f.resolve().unwrap_err().contains("scope"));
    f.request.workflow_scope = "workspace".into();
    assert!(f.resolve().is_ok());
}

#[test]
fn rejects_automatic_entrypoints_and_declared_external_effects() {
    let f = Fixture::new();
    for (suffix, reason) in [
        ("inputs = ['trigger.json']", "trigger"),
        (
            "[trigger]\nworkspace_id='w'\ncommand='true'\nprovider='first'\nmodel='base'",
            "trigger",
        ),
        ("[on_failure]\ncommand='false'", "failure hooks"),
        ("side_effecting = true", "side-effecting"),
        ("skill = '../untrusted'", "skill name"),
    ] {
        f.save(&format!("{READ}provider = 'first'\n{suffix}"));
        let problem = f.resolve().unwrap_err();
        assert!(problem.contains(reason), "{suffix}: {problem}");
    }
}

#[test]
fn workspace_defaults_do_not_cross_providers_or_projects() {
    let mut f = Fixture::new();
    f.save(READ);
    let other = f.root.join("second-project");
    fs::create_dir(&other).unwrap();
    let ws = f
        .runner
        .db
        .upsert_workspace(
            "Other",
            other.to_str().unwrap(),
            Some("first"),
            Some("workspace-choice"),
        )
        .unwrap();
    f.request.workspace_id = ws.id;
    assert!(f.resolve().unwrap_err().contains("project directory"));
    let default = f.runner.resolve_local_workflow(&other, &f.request).unwrap();
    assert_eq!(default.model_id, "workspace-choice");
    f.request.provider_id = Some("second".into());
    let changed = f.runner.resolve_local_workflow(&other, &f.request).unwrap();
    assert_eq!(changed.model_id, "second-medium");
    f.request.workflow_id.push(' ');
    assert!(f
        .runner
        .resolve_local_workflow(&other, &f.request)
        .unwrap_err()
        .contains("exact workflow ID"));
}

#[cfg(unix)]
#[test]
fn guarded_preview_checks_each_configured_backend_and_forbids_implicit_models() {
    let mut f = Fixture::new();
    f.request.isolate_guarded_failure = true;
    f.request.provider_id = Some("first".into());
    f.save(READ);
    assert!(f.resolve().unwrap_err().contains("Select a model"));
    f.request.model_id = Some("choice".into());
    assert!(f.resolve().unwrap_err().contains("cannot isolate"));
    // A transport name alone is insufficient if the registry still has the old adapter.
    let change = |name: &str| {
        f.runner
            .config
            .write()
            .unwrap()
            .providers
            .get_mut(name)
            .unwrap()
            .transport = "codex_guarded".into();
    };
    let reload = || {
        *f.runner.registry.write().unwrap() =
            BackendRegistry::from_config(&f.runner.config.read().unwrap());
    };
    change("first");
    assert!(f.resolve().unwrap_err().contains("cannot isolate"));
    reload();
    assert_eq!(f.resolve().unwrap().provider_id, "first");
    f.save(&format!("{READ}provider = 'second'\nmodel = 'review'"));
    assert!(f.resolve().unwrap_err().contains("cannot isolate"));
    f.save(&format!(
        "{READ}{}fresh_context = true\nprovider = 'second'\nmodel = 'review'",
        READ.replace("id = \"read\"", "id = \"review\"")
    ));
    let mixed = f.resolve().unwrap();
    assert_eq!(mixed.isolation_steps.unwrap(), ["read"]);
    assert!(mixed
        .permission_notes
        .iter()
        .any(|n| n.contains("review") && n.contains("manual recovery")));
    change("second");
    reload();
    assert!(f.resolve().is_ok());
}

#[test]
fn preview_refuses_retired_request_and_tier_before_dispatch() {
    let mut f = Fixture::new();
    f.save(READ);
    f.request.provider_id = Some("first".into());
    f.request.model_id = Some("claude-opus-5-5".into());
    assert!(f.resolve().unwrap_err().contains("model_policy:"));
    f.request.model_id = None;
    f.runner
        .config
        .write()
        .unwrap()
        .providers
        .get_mut("first")
        .unwrap()
        .tiers
        .medium = Some("opencode-go/claude-haiku-5-5".into());
    assert!(f.resolve().unwrap_err().contains("model_policy:"));
}

#[test]
fn guarded_preview_rejects_default_model_from_request_step_or_tier() {
    let mut f = Fixture::new();
    f.request.isolate_guarded_failure = true;
    f.request.provider_id = Some("first".into());
    f.request.model_id = Some("default".into());
    f.save(READ);
    assert!(f.resolve().unwrap_err().contains("Select a model"));
    f.request.model_id = Some("chosen".into());
    f.save(&format!("{READ}model = ' DEFAULT '"));
    assert!(f.resolve().unwrap_err().contains("Select a model"));
    f.runner
        .config
        .write()
        .unwrap()
        .providers
        .get_mut("first")
        .unwrap()
        .tiers
        .heavy = Some("default".into());
    f.save(&format!("{READ}tier = 'heavy'"));
    assert!(f.resolve().unwrap_err().contains("Select a model"));
}

#[test]
fn native_cli_access_requires_host_trust_and_respects_explicit_profiles() {
    let f = Fixture::new();
    let id = f.request.workspace_id.clone();
    f.runner
        .config
        .write()
        .unwrap()
        .providers
        .get_mut("first")
        .unwrap()
        .transport = "codex_cli".into();
    *f.runner.registry.write().unwrap() =
        BackendRegistry::from_config(&f.runner.config.read().unwrap());
    for sandbox in ["read_only", "workspace_write"] {
        f.save(&format!(
            "{}provider = 'first'",
            READ.replace("read_only", sandbox)
        ));
        let settings = |trust: bool, explicit: bool| {
            let mut cfg = f.runner.config.write().unwrap();
            let ws = cfg.workspaces.entry(id.clone()).or_default();
            ws.native_workflow_providers = if trust {
                vec!["first".into()]
            } else {
                Vec::new()
            };
            ws.permission_profile = explicit.then(|| "workspace_edit_supervised".into());
        };
        settings(false, false);
        let strict = f.resolve().unwrap();
        assert!(strict.permission_blocker.is_some());
        settings(true, false);
        let trusted = f.resolve().unwrap();
        assert!(trusted.permission_blocker.is_none(), "{trusted:?}");
        assert_ne!(strict.identity, trusted.identity);
        assert_eq!(trusted.permission_notes.len(), 1);
        settings(true, true);
        assert!(f.resolve().unwrap().permission_blocker.is_some());
    }
}

#[test]
fn plan_approval_uses_readonly_capability_across_providers() {
    let f = Fixture::new();
    let source = r#"
id = "plan"
title = "Plan a change"
[[steps]]
id = "draft_plan"
kind = "skill"
title = "Draft"
provider = "first"
model = "fixed"
sandbox = "read_only"
fresh_context = true
prompt = "Draft a plan"
output = { file = "draft.json", schema = "edit_drafts" }
[[steps]]
id = "approve_plan"
kind = "gate"
title = "Review plan"
form = "edit_text"
items_from = "draft_plan/draft.json"
revise_to = "draft_plan"
[[steps]]
id = "implement"
kind = "skill"
title = "Implement"
prompt = "Implement the edited plan"
sandbox = "workspace_write"
inputs = ["approve_plan/decision.json"]
"#;
    let workflow = WorkflowDefinition::parse_toml(source).unwrap();
    assert!(f.runner.plan_approval(&workflow).is_some());
    let incapable = WorkflowDefinition::parse_toml(&source.replace("first", "weak")).unwrap();
    assert!(f.runner.plan_approval(&incapable).is_none());
    let writable =
        WorkflowDefinition::parse_toml(&source.replace("read_only", "workspace_write")).unwrap();
    assert!(f.runner.plan_approval(&writable).is_none());
}

#[test]
fn review_commands_are_pinned_but_only_names_appear_in_preview_notes() {
    let mut f = Fixture::new();
    f.request.provider_id = Some("first".into());
    f.request.model_id = Some("chosen".into());
    f.save(READ);
    let initial = f.resolve().unwrap();
    let change = |arg: &str| {
        f.runner
            .config
            .write()
            .unwrap()
            .workspaces
            .entry(f.request.workspace_id.clone())
            .or_default()
            .review_checks
            .insert("unit".into(), vec!["/bin/check".into(), arg.into()]);
    };
    change("private-argument");
    let pinned = f.resolve().unwrap();
    assert_ne!(initial.identity, pinned.identity);
    let notes = pinned.permission_notes.join(" ");
    assert!(notes.contains("unit"));
    assert!(!notes.contains("private-argument") && !notes.contains("/bin/check"));
    change("different");
    assert_ne!(pinned.identity, f.resolve().unwrap().identity);
}

#[test]
fn default_workflows_keep_pre_provider_control_identities() {
    // Captured from the previous runner with the same provider fixture.
    let f = Fixture::new();
    f.save(&format!("{READ}provider = 'first'"));
    assert_eq!(
        f.resolve().unwrap().identity,
        "46a403858ccfb7445b4188650b2ab9ad56caebb6111be0aaeedda87cd56b54db"
    );
    f.save(&format!(
        "{}provider = 'first'",
        READ.replace("read_only", "workspace_write")
    ));
    assert_eq!(
        f.resolve().unwrap().identity,
        "55741a76e373f337c33485fb3dcf3737d5bd503131eb07d4c8c0850f20f51f6c"
    );
    f.save("[[steps]]\nkind = 'script'\nid = 'render'\ntitle = 'Render'\ncommand = 'echo hello'");
    assert_eq!(
        f.resolve().unwrap().identity,
        "a182020f96e1f9b24eaae26b0a6f26e148f0bedfff8479fc0f549e7cae51ffba"
    );
}

#[test]
fn changed_permissions_and_ci_grants_invalidate_default_identity() {
    let f = Fixture::new();
    f.save(&format!(
        "{}provider = 'first'",
        READ.replace("read_only", "workspace_write")
    ));
    let original = f.resolve().unwrap().identity;
    let update = |path: &str| {
        let mut cfg = f.runner.config.write().unwrap();
        let mut profile = crate::permissions::PermissionProfile::workspace_edit_supervised();
        profile.protected_paths.push(path.into());
        cfg.permission_profiles
            .insert(profile.name.clone(), profile);
    };
    update("private/**");
    let restricted = f.resolve().unwrap().identity;
    assert_ne!(original, restricted);
    update("secret/**");
    assert_ne!(restricted, f.resolve().unwrap().identity);
    f.runner.config.write().unwrap().permission_profiles.clear();
    assert_eq!(original, f.resolve().unwrap().identity);
    f.runner
        .config
        .write()
        .unwrap()
        .workspaces
        .entry(f.request.workspace_id.clone())
        .or_default()
        .guarded_ci_files
        .push(".github/workflows/build.yml".into());
    assert_ne!(original, f.resolve().unwrap().identity);
}
