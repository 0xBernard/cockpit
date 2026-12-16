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
    collections::BTreeMap,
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
    #[serde(default)]
    pub workspace_id: Option<String>,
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
    /// Optional per-event provider override (defaults to `trigger.provider`).
    #[serde(default)]
    pub provider_id: Option<String>,
    /// Optional per-event model override (defaults to `trigger.model`).
    #[serde(default)]
    pub model_id: Option<String>,
    /// Optional per-event exclusive provider lock (defaults to `trigger.lock_provider`).
    #[serde(default)]
    pub lock_provider: Option<bool>,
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
    /// Live counts at query time. None in a capped entry means the count is unavailable.
    #[serde(default)]
    pub window_counts: BTreeMap<String, Option<usize>>,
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

            let mut window_counts = BTreeMap::new();
            if def.trigger.max_runs_per_window.is_some() {
                let since = iso_hours_ago(def.trigger.window_hours);
                for wf in def
                    .default_workflow_id
                    .iter()
                    .chain(&def.trigger.allowed_workflows)
                {
                    window_counts
                        .entry(wf.clone())
                        .or_insert_with(|| db.count_workflow_runs_since(Some(wf), &since).ok());
                }
            }
            TriggerSummary {
                window_counts,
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

/// Strips redundant trailing path separators and `.` segments without adding
/// platform verbatim prefixes (e.g. `\\?\` on Windows).
fn normalize_workspace_path(raw: &str) -> PathBuf {
    PathBuf::from(raw.trim()).components().collect()
}

/// Reuses an existing workspace matching `ws_path` (preserving its custom name and env)
/// or creates one keyed by the normalized path.
fn find_or_create_workspace_by_path(
    db: &CockpitDb,
    ws_path: &str,
    provider: &str,
    model: &str,
) -> Result<(WorkspaceRecord, PathBuf), String> {
    let normalized = normalize_workspace_path(ws_path);
    let canonical = std::fs::canonicalize(&normalized).ok();
    let existing = db
        .list_workspaces()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|ws| {
            normalize_workspace_path(&ws.root_path) == normalized
                || (canonical.is_some() && std::fs::canonicalize(&ws.root_path).ok() == canonical)
        });
    if let Some(ws) = existing {
        let root = PathBuf::from(&ws.root_path);
        return Ok((ws, root));
    }
    let name = normalized
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace");
    let normalized_str = normalized.display().to_string();
    let ws = db
        .upsert_workspace(name, &normalized_str, Some(provider), Some(model))
        .map_err(|e| e.to_string())?;
    Ok((ws, normalized))
}

/// Resolves the target workspace record for a trigger config.
fn resolve_trigger_workspace(
    db: &CockpitDb,
    def: &ResolvedTriggerDef,
) -> Result<(WorkspaceRecord, PathBuf), String> {
    if let Some(ws_id) = def
        .trigger
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ws = db
            .get_workspace(ws_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                format!(
                    "Trigger '{}' workspace_id '{ws_id}' not found.",
                    def.trigger_id
                )
            })?;
        let root = PathBuf::from(&ws.root_path);
        return Ok((ws, root));
    }
    if let Some(ws_path) = def
        .trigger
        .workspace_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let path = PathBuf::from(ws_path);
        if !path.is_dir() {
            return Err(format!(
                "Trigger '{}' workspace_path '{}' does not exist on disk.",
                def.trigger_id, ws_path
            ));
        }
        return find_or_create_workspace_by_path(
            db,
            ws_path,
            &def.trigger.provider,
            &def.trigger.model,
        );
    }
    Err(format!(
        "Trigger '{}' requires workspace_id or workspace_path.",
        def.trigger_id
    ))
}

/// Resolves the target workspace ID for a trigger event, falling back to the
/// trigger's default workspace when neither `workspace_id` nor `workspace_path` is provided.
fn resolve_event_workspace_id(
    db: &CockpitDb,
    def: &ResolvedTriggerDef,
    event: &TriggerEventItem,
    default_workspace_id: &str,
) -> Result<String, String> {
    if let Some(ws_id) = event
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ws = db
            .get_workspace(ws_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                format!(
                    "Trigger '{}' event '{}' workspace_id '{ws_id}' not found.",
                    def.trigger_id, event.dedupe_key
                )
            })?;
        return Ok(ws.id);
    }
    if let Some(ws_path) = event
        .workspace_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let path = PathBuf::from(ws_path);
        if !path.is_absolute() {
            return Err(format!(
                "Trigger '{}' event '{}' workspace_path '{}' must be an absolute path.",
                def.trigger_id, event.dedupe_key, ws_path
            ));
        }
        if !path.is_dir() {
            return Err(format!(
                "Trigger '{}' event '{}' workspace_path '{}' does not exist on disk.",
                def.trigger_id, event.dedupe_key, ws_path
            ));
        }
        let (ws, _) = find_or_create_workspace_by_path(
            db,
            ws_path,
            &def.trigger.provider,
            &def.trigger.model,
        )?;
        return Ok(ws.id);
    }
    Ok(default_workspace_id.to_string())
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

    // Pause both scheduled and manual polls before any workspace or script side effects.
    if !def.trigger.enabled {
        outcome.skipped_reasons.push("disabled".into());
        return outcome;
    }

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

    // Check concurrency cap before spawning the trigger script so pull-style scripts
    // (which claim/lease external work) do not claim a job that cannot be launched.
    let preflight_running = match db.count_running_workflow_runs(None) {
        Ok(n) => n,
        Err(err) => {
            outcome.error = Some(format!("Cannot check active runs: {err}"));
            return outcome;
        }
    };
    if preflight_running >= def.trigger.max_concurrent_runs {
        let _ = db.upsert_trigger_state(
            &def.trigger_id,
            TRIGGER_META_KEY,
            None,
            &checked_at,
            None,
            None,
            None,
        );
        outcome.skipped_reasons.push(format!(
            "cap_concurrent:{}:running={preflight_running}/{}",
            def.trigger_id, def.trigger.max_concurrent_runs
        ));
        return outcome;
    }
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(ref wf) = def.default_workflow_id {
        candidates.push(wf.as_str());
    }
    for wf in &def.trigger.allowed_workflows {
        if !candidates.contains(&wf.as_str()) {
            candidates.push(wf.as_str());
        }
    }
    let mut available_workflows: Vec<&str> = Vec::new();
    let mut exhausted_workflows: Vec<&str> = Vec::new();
    if let Some(max_window) = def.trigger.max_runs_per_window {
        if !candidates.is_empty() {
            let since = iso_hours_ago(def.trigger.window_hours);
            let mut first_exhausted: Option<(&str, usize)> = None;
            for wf in &candidates {
                let count = match db.count_workflow_runs_since(Some(wf), &since) {
                    Ok(n) => n,
                    Err(err) => {
                        outcome.error = Some(format!("Cannot check run window for {wf}: {err}"));
                        return outcome;
                    }
                };
                if count >= max_window {
                    exhausted_workflows.push(*wf);
                    if first_exhausted.is_none() {
                        first_exhausted = Some((wf, count));
                    }
                } else {
                    available_workflows.push(*wf);
                }
            }
            if available_workflows.is_empty() {
                if let Some((wf, count)) = first_exhausted {
                    let _ = db.upsert_trigger_state(
                        &def.trigger_id,
                        TRIGGER_META_KEY,
                        None,
                        &checked_at,
                        None,
                        None,
                        None,
                    );
                    outcome.skipped_reasons.push(format!(
                        "cap_window:{wf}:{count}/{max_window} in {}h",
                        def.trigger.window_hours
                    ));
                    return outcome;
                }
            }
        }
    } else {
        available_workflows.extend(candidates.iter().copied());
    }

    // Pre-validate trigger provider & candidate workflows BEFORE spawning the script so
    // pull-based triggers never claim external leases when Cockpit cannot launch the run.
    let (ready_workflows, missing_workflows) =
        match runner.validate_trigger_readiness(def, &available_workflows) {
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
    envs.insert(
        "COCKPIT_AVAILABLE_WORKFLOWS".into(),
        ready_workflows.join(","),
    );
    envs.insert(
        "COCKPIT_EXHAUSTED_WORKFLOWS".into(),
        exhausted_workflows.join(","),
    );
    if !missing_workflows.is_empty() {
        envs.insert(
            "COCKPIT_MISSING_WORKFLOWS".into(),
            missing_workflows.join(","),
        );
    }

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

    let mut returned = std::collections::HashSet::new();
    for mut event in events {
        // Match the claim stored by the runner for replay, handback and watermark keys.
        event.dedupe_key = event.dedupe_key.trim().to_owned();
        let payload_json = event
            .payload
            .as_ref()
            .and_then(|v| serde_json::to_string_pretty(v).ok());
        let watermark_json = event
            .watermark
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());

        let target_workflow_id = match resolve_event_workflow_id(def, &event) {
            Ok(w) => w,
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
                let _ = db.upsert_trigger_state(
                    &def.trigger_id,
                    &event.dedupe_key,
                    watermark_json.as_deref(),
                    &checked_at,
                    None,
                    None,
                    Some(&err),
                );
                let failed_wf = event
                    .workflow_id
                    .as_deref()
                    .or(def.default_workflow_id.as_deref())
                    .unwrap_or("unknown");
                runner
                    .run_start_failure_hook(
                        failed_wf,
                        &workspace_id,
                        payload_json.as_deref(),
                        &err,
                        def.trigger.on_start_failure.as_ref(),
                    )
                    .await;
                outcome.skipped_reasons.push(err);
                continue;
            }
        };

        // 1. Check active trigger dedupe before admission caps or launching.
        // Match the normalization applied when a workflow records its claim.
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
        // The global count already includes every run of the target workflow.
        let global_running = match db.count_running_workflow_runs(None) {
            Ok(n) => n,
            Err(err) => {
                outcome.error = Some(format!("Cannot check active runs: {err}"));
                break;
            }
        };
        let cap = if global_running >= def.trigger.max_concurrent_runs {
            Some(format!(
                "cap_concurrent:{target_workflow_id}:running={global_running}/{}",
                def.trigger.max_concurrent_runs
            ))
        } else if let Some(max_window) = def.trigger.max_runs_per_window {
            let since = iso_hours_ago(def.trigger.window_hours);
            match db.count_workflow_runs_since(Some(&target_workflow_id), &since) {
                Ok(n) if n >= max_window => Some(format!(
                    "cap_window:{target_workflow_id}:{n}/{max_window} in {}h",
                    def.trigger.window_hours
                )),
                Ok(_) => None,
                Err(err) => {
                    outcome.error = Some(format!(
                        "Cannot check run window for {target_workflow_id}: {err}"
                    ));
                    break;
                }
            }
        } else {
            None
        };

        let wm_hash = sha256_hex(watermark_json.as_deref().unwrap_or("").as_bytes());
        let idempotency_key = format!(
            "trigger:{}:{}:{}:{}",
            def.trigger_id, target_workflow_id, event.dedupe_key, wm_hash
        );

        // Another stack may have taken the slot while a pull was claiming work.
        // Hand back only a fresh payload, once per poll. Never advance the
        // watermark, release a replay, or start a duplicate after a handback.
        let claim = (
            target_workflow_id.clone(),
            event.dedupe_key.clone(),
            wm_hash,
        );
        if returned.contains(&claim) {
            outcome
                .skipped_reasons
                .push(format!("duplicate_event:{target_workflow_id}"));
            continue;
        }
        if let Some(reason) = cap {
            if let (Some(hook), Some(payload)) = (&def.trigger.on_start_failure, &payload_json) {
                match db.get_workflow_run_by_idempotency_key(&idempotency_key) {
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        returned.insert(claim);
                        if !runner
                            .notify_start_failure(
                                &target_workflow_id,
                                &workspace,
                                Some(payload),
                                &reason,
                                hook,
                            )
                            .await
                        {
                            outcome.error = Some(format!(
                                "Could not return the {target_workflow_id} claim after {reason}. Check the start failure hook."
                            ));
                        }
                    }
                    Err(err) => {
                        outcome.error = Some(format!(
                            "Cannot check previous launch for {target_workflow_id}: {err}"
                        ))
                    }
                }
            }
            outcome.skipped_reasons.push(reason);
            continue;
        }

        let event_workspace_id = match resolve_event_workspace_id(db, def, &event, &workspace_id) {
            Ok(id) => id,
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
                let _ = db.upsert_trigger_state(
                    &def.trigger_id,
                    &event.dedupe_key,
                    watermark_json.as_deref(),
                    &checked_at,
                    None,
                    None,
                    Some(&err),
                );
                runner
                    .run_start_failure_hook(
                        &target_workflow_id,
                        &workspace_id,
                        payload_json.as_deref(),
                        &err,
                        def.trigger.on_start_failure.as_ref(),
                    )
                    .await;
                outcome.skipped_reasons.push(err);
                continue;
            }
        };

        let event_provider_id = event
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&def.trigger.provider)
            .to_string();
        let event_model_id = event
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&def.trigger.model)
            .to_string();
        let event_lock_provider = event.lock_provider.unwrap_or(def.trigger.lock_provider);

        let req = StartWorkflowRequest {
            workspace_id: Some(event_workspace_id.clone()),
            workflow_id: target_workflow_id.clone(),
            provider_id: event_provider_id,
            model_id: event_model_id,
            lock_provider: event_lock_provider,
            user_goal: event.user_goal.clone(),
            approved_plan_md: event.approved_plan_md.clone(),
            idempotency_key: Some(idempotency_key),
            reasoning_effort: def.trigger.reasoning_effort.clone(),
            trigger_dedupe_key: Some(event.dedupe_key.clone()),
            trigger_payload_json: payload_json.clone(),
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
                let _ = db.upsert_trigger_state(
                    &def.trigger_id,
                    &event.dedupe_key,
                    watermark_json.as_deref(),
                    &checked_at,
                    None,
                    None,
                    Some(&msg),
                );
                runner
                    .run_start_failure_hook(
                        &target_workflow_id,
                        &event_workspace_id,
                        payload_json.as_deref(),
                        &msg,
                        def.trigger.on_start_failure.as_ref(),
                    )
                    .await;
                outcome.skipped_reasons.push(format!("start_error:{msg}"));
            }
        }
    }

    if let Some(error) = &outcome.error {
        let _ = db.upsert_trigger_state(
            &def.trigger_id,
            TRIGGER_META_KEY,
            None,
            &checked_at,
            None,
            None,
            Some(error),
        );
    }
    outcome
}
