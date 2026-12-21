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
