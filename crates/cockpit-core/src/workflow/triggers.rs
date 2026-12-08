use super::{
    artifacts::write_file_atomic, checks::run_shell_check, runner::PipelineRunner,
    schema::ResolvedTriggerDef, StartWorkflowRequest, WorkflowError,
};
use crate::{
    store::{iso_hours_ago, new_id, now_iso, sha256_hex, CockpitDb, WorkspaceRecord},
    worktree::WorktreeRunOverride,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::watch;

const TRIGGER_META_KEY: &str = "__trigger__";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TriggerEventItem {
    pub dedupe_key: String,
    #[serde(default)]
    pub workflow_id: Option<String>,
    /// Optional per-event workspace ID override for multi-workspace triggers.
    #[serde(default)]
    pub workspace_id: Option<String>,
    /// Optional per-event workspace directory override (auto-registered if valid).
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub watermark: Option<Value>,
    pub user_goal: String,
    #[serde(default)]
    pub approved_plan_md: Option<String>,
    #[serde(default)]
    pub payload: Option<Value>,
    #[serde(default)]
    pub worktree: Option<WorktreeRunOverride>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TriggerSummary {
    pub trigger_id: String,
    pub title: String,
    pub workflow_id: Option<String>,
    pub allowed_workflows: Vec<String>,
    pub command: String,
    pub every_minutes: u64,
    pub enabled: bool,
    pub max_concurrent_runs: usize,
    pub max_runs_per_window: Option<usize>,
    pub window_hours: u64,
    pub last_checked_at: Option<String>,
    pub last_fired_at: Option<String>,
    pub last_error: Option<String>,
    pub active_dedupe_keys: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TriggerTickOutcome {
    pub trigger_id: String,
    pub checked_at: String,
    pub fired_run_ids: Vec<String>,
    pub skipped_reasons: Vec<String>,
    pub error: Option<String>,
}

/// Parses trigger stdout JSON supporting:
/// - `{"fire": false}` or `{"events": []}`
/// - `{"fire": true, "dedupe_key": "...", "user_goal": "...", ...}`
/// - `{"events": [{ "dedupe_key": "...", "user_goal": "...", ... }]}`
pub fn parse_trigger_stdout(raw: &str) -> Result<Vec<TriggerEventItem>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Trigger script produced empty stdout; expected JSON.".into());
    }
    let val: Value = serde_json::from_str(trimmed)
        .map_err(|e| format!("Trigger stdout is not valid JSON: {e}"))?;
    let Some(obj) = val.as_object() else {
        return Err("Trigger stdout must be a JSON object.".into());
    };

    if let Some(events_val) = obj.get("events") {
        let arr = events_val
            .as_array()
            .ok_or_else(|| "Trigger stdout 'events' must be an array.".to_string())?;
        let mut out = Vec::with_capacity(arr.len());
        for (idx, item) in arr.iter().enumerate() {
            let parsed: TriggerEventItem = serde_json::from_value(item.clone())
                .map_err(|e| format!("Invalid trigger events[{idx}]: {e}"))?;
            if parsed.dedupe_key.trim().is_empty() {
                return Err(format!(
                    "Trigger events[{idx}].dedupe_key must not be empty."
                ));
            }
            if parsed.user_goal.trim().is_empty() {
                return Err(format!(
                    "Trigger events[{idx}].user_goal must not be empty."
                ));
            }
            out.push(parsed);
        }
        return Ok(out);
    }

    if let Some(fire) = obj.get("fire").and_then(Value::as_bool) {
        if !fire {
            return Ok(Vec::new());
        }
        let parsed: TriggerEventItem = serde_json::from_value(val.clone())
            .map_err(|e| format!("Invalid trigger fire payload: {e}"))?;
        if parsed.dedupe_key.trim().is_empty() {
            return Err("Trigger payload 'dedupe_key' must not be empty when fire=true.".into());
        }
        if parsed.user_goal.trim().is_empty() {
            return Err("Trigger payload 'user_goal' must not be empty when fire=true.".into());
        }
        return Ok(vec![parsed]);
    }

    Err("Trigger stdout JSON must contain either 'fire' (bool) or 'events' (array).".into())
}

/// Resolves the target workflow ID for a trigger event against the trigger's default and allowlist.
pub fn resolve_event_workflow_id(
    def: &ResolvedTriggerDef,
    event: &TriggerEventItem,
) -> Result<String, String> {
    let requested = event
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match requested {
        Some(wf_id) => {
            let allowed = def.default_workflow_id.as_deref() == Some(wf_id)
                || def.trigger.allowed_workflows.iter().any(|w| w == wf_id);
            if !allowed {
                return Err(format!(
                    "Trigger '{}' attempted to dispatch disallowed workflow '{}'.",
                    def.trigger_id, wf_id
                ));
            }
            Ok(wf_id.to_string())
        }
        None => def.default_workflow_id.clone().ok_or_else(|| {
            format!(
                "Standalone trigger '{}' event '{}' must specify 'workflow_id'.",
                def.trigger_id, event.dedupe_key
            )
        }),
    }
}

pub fn build_trigger_summaries(
    db: &CockpitDb,
    triggers: &[ResolvedTriggerDef],
) -> Vec<TriggerSummary> {
    let all_states = db.list_trigger_states(None).unwrap_or_default();
    triggers
        .iter()
        .map(|def| {
            let states: Vec<_> = all_states
                .iter()
                .filter(|s| s.trigger_id == def.trigger_id)
                .collect();
            let last_checked_at = states.iter().map(|s| s.last_checked_at.clone()).max();
            let last_fired_at = states.iter().filter_map(|s| s.last_fired_at.clone()).max();
            let last_error = states
                .iter()
                .find(|s| s.dedupe_key == TRIGGER_META_KEY)
                .and_then(|s| s.last_error.clone())
                .or_else(|| states.iter().find_map(|s| s.last_error.clone()));

            let mut active_dedupe_keys = Vec::new();
            for st in &states {
                if st.dedupe_key == TRIGGER_META_KEY {
                    continue;
                }
                let mut candidate_wfs: Vec<&str> = Vec::new();
                if let Some(ref wf) = def.default_workflow_id {
                    candidate_wfs.push(wf.as_str());
                }
                for wf in &def.trigger.allowed_workflows {
                    if !candidate_wfs.contains(&wf.as_str()) {
                        candidate_wfs.push(wf.as_str());
                    }
                }
                let is_active = candidate_wfs.into_iter().any(|wf| {
                    db.has_active_trigger_run(wf, &st.dedupe_key)
                        .unwrap_or(false)
                });
                if is_active {
                    active_dedupe_keys.push(st.dedupe_key.clone());
                }
            }

            TriggerSummary {
                trigger_id: def.trigger_id.clone(),
                title: def.title.clone(),
                workflow_id: def.default_workflow_id.clone(),
                allowed_workflows: def.trigger.allowed_workflows.clone(),
                command: def.trigger.command.clone(),
                every_minutes: def.trigger.every_minutes,
                enabled: def.trigger.enabled,
                max_concurrent_runs: def.trigger.max_concurrent_runs,
                max_runs_per_window: def.trigger.max_runs_per_window,
                window_hours: def.trigger.window_hours,
                last_checked_at,
                last_fired_at,
                last_error,
                active_dedupe_keys,
            }
        })
        .collect()
}

/// Resolves a workspace record from an explicit ID or on-disk path.
fn resolve_workspace_ref(
    db: &CockpitDb,
    label: &str,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    provider: &str,
    model: &str,
) -> Result<(WorkspaceRecord, PathBuf), String> {
    if let Some(ws_id) = workspace_id.map(str::trim).filter(|s| !s.is_empty()) {
        let ws = db
            .get_workspace(ws_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("{label} workspace_id '{ws_id}' not found."))?;
        let root = PathBuf::from(&ws.root_path);
        return Ok((ws, root));
    }
    if let Some(ws_path) = workspace_path.map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(ws_path);
        if !path.is_dir() {
            return Err(format!(
                "{label} workspace_path '{ws_path}' does not exist on disk."
            ));
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("workspace");
        let ws = db
            .upsert_workspace(name, ws_path, Some(provider), Some(model))
            .map_err(|e| e.to_string())?;
        return Ok((ws, path));
    }
    Err(format!("{label} requires workspace_id or workspace_path."))
}

/// Resolves the target workspace record for a trigger config.
fn resolve_trigger_workspace(
    db: &CockpitDb,
    def: &ResolvedTriggerDef,
) -> Result<(WorkspaceRecord, PathBuf), String> {
    resolve_workspace_ref(
        db,
        &format!("Trigger '{}'", def.trigger_id),
        def.trigger.workspace_id.as_deref(),
        def.trigger.workspace_path.as_deref(),
        &def.trigger.provider,
        &def.trigger.model,
    )
}

/// Returns candidate workflow IDs a trigger is allowed to dispatch.
fn candidate_workflows(def: &ResolvedTriggerDef) -> Vec<&str> {
    let mut out = Vec::new();
    if let Some(ref wf) = def.default_workflow_id {
        out.push(wf.as_str());
    }
    for wf in &def.trigger.allowed_workflows {
        if !out.contains(&wf.as_str()) {
            out.push(wf.as_str());
        }
    }
    out
}

/// Pre-checks trigger admission caps *before* spawning `def.trigger.command` so
/// pull-based or side-effecting trigger scripts are never invoked when the daemon
/// cannot launch any run.
fn precheck_trigger_caps(db: &CockpitDb, def: &ResolvedTriggerDef) -> Option<String> {
    let global_running = db.count_running_workflow_runs(None).unwrap_or(0);
    if global_running >= def.trigger.max_concurrent_runs {
        let wf_label = def
            .default_workflow_id
            .as_deref()
            .unwrap_or(def.trigger_id.as_str());
        return Some(format!(
            "cap_concurrent:{wf_label}:running={global_running}/{}",
            def.trigger.max_concurrent_runs
        ));
    }
    if let Some(max_window) = def.trigger.max_runs_per_window {
        let candidates = candidate_workflows(def);
        if !candidates.is_empty() {
            let since = iso_hours_ago(def.trigger.window_hours);
            let mut blocked = Vec::with_capacity(candidates.len());
            for wf in &candidates {
                let count = db.count_workflow_runs_since(Some(wf), &since).unwrap_or(0);
                if count >= max_window {
                    blocked.push((*wf, count));
                }
            }
            if blocked.len() == candidates.len() {
                let (wf, count) = blocked[0];
                return Some(format!(
                    "cap_window:{wf}:{count}/{max_window} in {}h",
                    def.trigger.window_hours
                ));
            }
        }
    }
    None
}

/// Executes one deterministic zero-token tick of `def`, enforcing admission caps, dedupe, and watermarks.
pub async fn evaluate_trigger_tick(
    db: &CockpitDb,
    runner: &PipelineRunner,
    data_dir: &Path,
    def: &ResolvedTriggerDef,
) -> TriggerTickOutcome {
    let checked_at = now_iso();
    let mut outcome = TriggerTickOutcome {
        trigger_id: def.trigger_id.clone(),
        checked_at: checked_at.clone(),
        fired_run_ids: Vec::new(),
        skipped_reasons: Vec::new(),
        error: None,
    };

    let (workspace, workspace_root) = match resolve_trigger_workspace(db, def) {
        Ok(pair) => pair,
        Err(err) => {
            let _ = db.upsert_trigger_state(
                &def.trigger_id,
                TRIGGER_META_KEY,
                None,
                &checked_at,
                None,
                None,
                Some(&err),
            );
            outcome.error = Some(err);
            return outcome;
        }
    };
    let workspace_id = workspace.id.clone();

    // Check admission caps before executing the trigger script so pull/claim scripts
    // cannot acquire external leases when Cockpit cannot admit any run.
    if let Some(skip_reason) = precheck_trigger_caps(db, def) {
        let _ = db.upsert_trigger_state(
            &def.trigger_id,
            TRIGGER_META_KEY,
            None,
            &checked_at,
            None,
            None,
            None,
        );
        outcome.skipped_reasons.push(skip_reason);
        return outcome;
    }

    // Materialize existing watermark map into a temp state file for the trigger script.
    let state_map: Map<String, Value> = db
        .list_trigger_states(Some(&def.trigger_id))
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.dedupe_key != TRIGGER_META_KEY)
        .filter_map(|r| {
            let wm = r
                .watermark_json
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or(Value::Null);
            Some((r.dedupe_key, wm))
        })
        .collect();

    let state_file =
        data_dir
            .join("triggers")
            .join(format!("state-{}-{}.json", def.trigger_id, new_id()));
    let state_json =
        serde_json::to_string_pretty(&Value::Object(state_map)).unwrap_or_else(|_| "{}".into());
    if let Err(err) = write_file_atomic(&state_file, state_json.as_bytes()) {
        let _ = db.upsert_trigger_state(
            &def.trigger_id,
            TRIGGER_META_KEY,
            None,
            &checked_at,
            None,
            None,
            Some(&err),
        );
        outcome.error = Some(err);
        return outcome;
    }

    let mut envs = runner.resolve_workspace_env_for(&workspace, &workspace_root);
    envs.insert("COCKPIT_TRIGGER_ID".into(), def.trigger_id.clone());
    if let Some(ref wf_id) = def.default_workflow_id {
        envs.insert("COCKPIT_WORKFLOW_ID".into(), wf_id.clone());
    }
    envs.insert(
        "COCKPIT_WORKSPACE_ROOT".into(),
        workspace_root.display().to_string(),
    );
    envs.insert("COCKPIT_BASE_REPO_ROOT".into(), workspace.root_path.clone());
    envs.insert(
        "COCKPIT_TRIGGER_STATE_FILE".into(),
        state_file.display().to_string(),
    );

    let (_tx, mut cancel_rx) = watch::channel(false);
    let res = run_shell_check(
        &workspace_root,
        &def.trigger.command,
        Duration::from_secs(def.trigger.timeout_secs),
        &envs,
        &mut cancel_rx,
    )
    .await;
    let _ = std::fs::remove_file(&state_file);

    if res.exit_code != Some(0) {
        let err = format!(
            "Trigger '{}' script exited with {:?}: {}",
            def.trigger_id, res.exit_code, res.output
        );
        let _ = db.upsert_trigger_state(
            &def.trigger_id,
            TRIGGER_META_KEY,
            None,
            &checked_at,
            None,
            None,
            Some(&err),
        );
        outcome.error = Some(err);
        return outcome;
    }

    let stdout_str = String::from_utf8_lossy(&res.raw_stdout);
    let events = match parse_trigger_stdout(&stdout_str) {
        Ok(ev) => ev,
        Err(err) => {
            let _ = db.upsert_trigger_state(
                &def.trigger_id,
                TRIGGER_META_KEY,
                None,
                &checked_at,
                None,
                None,
                Some(&err),
            );
            outcome.error = Some(err);
            return outcome;
        }
    };

    // Record successful poll check with cleared error.
    let _ = db.upsert_trigger_state(
        &def.trigger_id,
        TRIGGER_META_KEY,
        None,
        &checked_at,
        None,
        None,
        None,
    );

    for event in events {
        let target_workflow_id = match resolve_event_workflow_id(def, &event) {
            Ok(w) => w,
            Err(err) => {
                outcome.skipped_reasons.push(err);
                continue;
            }
        };

        // 1. Check active trigger dedupe before admission caps or launching.
        match db.has_active_trigger_run(&target_workflow_id, &event.dedupe_key) {
            Ok(true) => {
                outcome.skipped_reasons.push(format!(
                    "dedupe_active:{target_workflow_id}:{}",
                    event.dedupe_key
                ));
                continue;
            }
            Ok(false) => {}
            Err(e) => {
                outcome.skipped_reasons.push(format!("storage_error:{e}"));
                continue;
            }
        }

        // 2. Enforce deterministic admission caps without advancing watermark_json.
        let running_count = db
            .count_running_workflow_runs(Some(&target_workflow_id))
            .unwrap_or(0);
        let global_running = db.count_running_workflow_runs(None).unwrap_or(0);
        if running_count >= def.trigger.max_concurrent_runs
            || global_running >= def.trigger.max_concurrent_runs
        {
            outcome.skipped_reasons.push(format!(
                "cap_concurrent:{target_workflow_id}:running={running_count}/{}",
                def.trigger.max_concurrent_runs
            ));
            continue;
        }

        if let Some(max_window) = def.trigger.max_runs_per_window {
            let since = iso_hours_ago(def.trigger.window_hours);
            let window_count = db
                .count_workflow_runs_since(Some(&target_workflow_id), &since)
                .unwrap_or(0);
            if window_count >= max_window {
                outcome.skipped_reasons.push(format!(
                    "cap_window:{target_workflow_id}:{window_count}/{max_window} in {}h",
                    def.trigger.window_hours
                ));
                continue;
            }
        }

        let watermark_json = event
            .watermark
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());
        let wm_hash = sha256_hex(watermark_json.as_deref().unwrap_or("").as_bytes());
        let idempotency_key = format!(
            "trigger:{}:{}:{}:{}",
            def.trigger_id, target_workflow_id, event.dedupe_key, wm_hash
        );
        let payload_json = event
            .payload
            .as_ref()
            .and_then(|v| serde_json::to_string_pretty(v).ok());

        let event_workspace_id = if event
            .workspace_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || event
                .workspace_path
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        {
            match resolve_workspace_ref(
                db,
                &format!("Trigger '{}' event '{}'", def.trigger_id, event.dedupe_key),
                event.workspace_id.as_deref(),
                event.workspace_path.as_deref(),
                &def.trigger.provider,
                &def.trigger.model,
            ) {
                Ok((ws, _)) => ws.id,
                Err(err) => {
                    outcome
                        .skipped_reasons
                        .push(format!("workspace_error:{err}"));
                    continue;
                }
            }
        } else {
            workspace_id.clone()
        };

        let req = StartWorkflowRequest {
            workspace_id: Some(event_workspace_id),
            workflow_id: target_workflow_id.clone(),
            provider_id: def.trigger.provider.clone(),
            model_id: def.trigger.model.clone(),
            user_goal: event.user_goal.clone(),
            approved_plan_md: event.approved_plan_md.clone(),
            idempotency_key: Some(idempotency_key),
            reasoning_effort: def.trigger.reasoning_effort.clone(),
            trigger_dedupe_key: Some(event.dedupe_key.clone()),
            trigger_payload_json: payload_json,
            worktree: event.worktree.clone(),
            ..Default::default()
        };

        match runner.start_run_idempotent(req) {
            Ok(started) if started.replayed => {
                outcome.skipped_reasons.push(format!(
                    "idempotent_replay:{target_workflow_id}:{}",
                    event.dedupe_key
                ));
            }
            Ok(started) => {
                let fired_at = now_iso();
                let _ = db.upsert_trigger_state(
                    &def.trigger_id,
                    &event.dedupe_key,
                    watermark_json.as_deref(),
                    &checked_at,
                    Some(&fired_at),
                    Some(&started.run.id),
                    None,
                );
                let _ = db.upsert_trigger_state(
                    &def.trigger_id,
                    TRIGGER_META_KEY,
                    None,
                    &checked_at,
                    Some(&fired_at),
                    Some(&started.run.id),
                    None,
                );
                outcome.fired_run_ids.push(started.run.id);
            }
            Err(WorkflowError::IdempotencyConflict(msg)) => {
                outcome
                    .skipped_reasons
                    .push(format!("idempotency_conflict:{msg}"));
            }
            Err(err) => {
                let msg = err.to_string();
                let _ = db.upsert_trigger_state(
                    &def.trigger_id,
                    TRIGGER_META_KEY,
                    None,
                    &checked_at,
                    None,
                    None,
                    Some(&msg),
                );
                outcome.skipped_reasons.push(format!("start_error:{msg}"));
            }
        }
    }

    outcome
}
