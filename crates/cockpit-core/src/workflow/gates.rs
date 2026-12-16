use super::{
    artifacts::{json_get_path, resolve_input_ref, step_latest_dir, write_file_atomic},
    schema::{GateForm, GateSkipCondition},
    GateDecision,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateLink {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateImage {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatePickOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateEditDraft {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateTriageItem {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<GateImage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatePayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<GateLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<GateImage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<GatePickOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drafts: Vec<GateEditDraft>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<GateTriageItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateDraftAnswer {
    pub id: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateTriageAnswer {
    pub id: String,
    pub choice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Full structured answer submitted to `POST /api/runs/{id}/gates/{gate_id}` across all 4 gate forms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateAnswer {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drafts: Option<Vec<GateDraftAnswer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<GateTriageAnswer>>,
}

impl From<GateDecision> for GateAnswer {
    fn from(value: GateDecision) -> Self {
        match value {
            GateDecision::Approve { note } => Self {
                action: "approve".into(),
                note,
                choice: None,
                drafts: None,
                items: None,
            },
            GateDecision::Revise { note } => Self {
                action: "revise".into(),
                note: Some(note),
                choice: None,
                drafts: None,
                items: None,
            },
            GateDecision::Abort { note } => Self {
                action: "abort".into(),
                note,
                choice: None,
                drafts: None,
                items: None,
            },
        }
    }
}

/// Loads and constructs the typed `GatePayload` from `items_from` (when configured) for a gate step.
pub fn build_gate_payload(
    run_id: &str,
    run_dir: Option<&Path>,
    step_title: &str,
    form: GateForm,
    items_from: Option<&str>,
    choices: &[String],
    description: Option<&str>,
) -> Result<GatePayload, String> {
    let mut payload = GatePayload {
        summary: description
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        ..Default::default()
    };

    let Some(source_ref) = items_from.map(str::trim).filter(|s| !s.is_empty()) else {
        if form == GateForm::TriageList {
            payload.choices = choices.to_vec();
        }
        return Ok(payload);
    };

    let dir = run_dir.ok_or_else(|| {
        format!("Gate references items_from '{source_ref}', but run has no artifact directory.")
    })?;
    let path = resolve_input_ref(dir, source_ref)?;
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("Gate items_from '{source_ref}' could not be read: {e}"))?;

    match form {
        GateForm::Approve => {
            if let Ok(val) = serde_json::from_str::<Value>(raw.trim()) {
                if let Some(obj) = val.as_object() {
                    if let Some(s) = obj.get("summary").and_then(Value::as_str) {
                        if !s.trim().is_empty() {
                            payload.summary = Some(s.trim().to_string());
                        }
                    }
                    if let Some(links) = obj.get("links").and_then(Value::as_array) {
                        for l in links {
                            if let (Some(label), Some(url)) = (
                                l.get("label").and_then(Value::as_str),
                                l.get("url").and_then(Value::as_str),
                            ) {
                                payload.links.push(GateLink {
                                    label: label.to_string(),
                                    url: url.to_string(),
                                });
                            }
                        }
                    }
                    if let Some(images) = obj.get("images").and_then(Value::as_array) {
                        let step_prefix = step_prefix_for_ref(source_ref);
                        payload.images =
                            parse_gate_images(images, Some(run_id), step_prefix.as_deref());
                    }
                }
            } else if !raw.trim().is_empty() {
                payload.summary = Some(raw.trim().to_string());
            }
        }
        GateForm::PickOne => {
            let val: Value = serde_json::from_str(raw.trim()).map_err(|e| {
                format!("pick_one gate source '{source_ref}' is not valid JSON: {e}")
            })?;
            let opts = val
                .get("options")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    format!("pick_one gate source '{source_ref}' missing 'options' array.")
                })?;
            for opt in opts {
                let id = opt
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("pick_one option missing 'id' in '{source_ref}'."))?;
                let label = opt
                    .get("label")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("pick_one option '{id}' missing 'label'."))?;
                payload.options.push(GatePickOption {
                    id: id.to_string(),
                    label: label.to_string(),
                    description: opt
                        .get("description")
                        .and_then(Value::as_str)
                        .map(String::from),
                });
            }
            payload.default = val.get("default").and_then(Value::as_str).map(String::from);
            if let Some(s) = val.get("summary").and_then(Value::as_str) {
                if !s.trim().is_empty() {
                    payload.summary = Some(s.trim().to_string());
                }
            }
        }
        GateForm::EditText => {
            if let Ok(val) = serde_json::from_str::<Value>(raw.trim()) {
                if let Some(drafts) = val.get("drafts").and_then(Value::as_array) {
                    for d in drafts {
                        let id = d.get("id").and_then(Value::as_str).ok_or_else(|| {
                            format!("edit_text draft missing 'id' in '{source_ref}'.")
                        })?;
                        let text = d
                            .get("text")
                            .and_then(Value::as_str)
                            .ok_or_else(|| format!("edit_text draft '{id}' missing 'text'."))?;
                        payload.drafts.push(GateEditDraft {
                            id: id.to_string(),
                            title: d.get("title").and_then(Value::as_str).map(String::from),
                            text: text.to_string(),
                            link: d.get("link").and_then(Value::as_str).map(String::from),
                        });
                    }
                    if let Some(s) = val.get("summary").and_then(Value::as_str) {
                        if !s.trim().is_empty() {
                            payload.summary = Some(s.trim().to_string());
                        }
                    }
                    return Ok(payload);
                }
            }
            // Single Markdown / text file fallback.
            payload.drafts.push(GateEditDraft {
                id: "draft".into(),
                title: Some(step_title.to_string()),
                text: raw,
                link: None,
            });
        }
        GateForm::TriageList => {
            let val: Value = serde_json::from_str(raw.trim()).map_err(|e| {
                format!("triage_list gate source '{source_ref}' is not valid JSON: {e}")
            })?;
            let items = val.get("items").and_then(Value::as_array).ok_or_else(|| {
                format!("triage_list gate source '{source_ref}' missing 'items' array.")
            })?;
            let step_prefix = step_prefix_for_ref(source_ref);
            payload.choices = choices.to_vec();
            payload.items = parse_triage_items_with_context(
                items,
                choices,
                Some(run_id),
                step_prefix.as_deref(),
            )?;
            if let Some(s) = val.get("summary").and_then(Value::as_str) {
                if !s.trim().is_empty() {
                    payload.summary = Some(s.trim().to_string());
                }
            }
            if let Some(links) = val.get("links").and_then(Value::as_array) {
                for l in links {
                    if let (Some(label), Some(url)) = (
                        l.get("label").and_then(Value::as_str),
                        l.get("url").and_then(Value::as_str),
                    ) {
                        payload.links.push(GateLink {
                            label: label.to_string(),
                            url: url.to_string(),
                        });
                    }
                }
            }
            if let Some(images) = val.get("images").and_then(Value::as_array) {
                payload.images = parse_gate_images(images, Some(run_id), step_prefix.as_deref());
            }
        }
    }

    Ok(payload)
}

fn step_prefix_for_ref(source_ref: &str) -> Option<String> {
    source_ref
        .split_once('/')
        .map(|(sid, _)| format!("steps/{sid}/latest"))
}

fn parse_gate_images(
    images: &[Value],
    run_id: Option<&str>,
    step_prefix: Option<&str>,
) -> Vec<GateImage> {
    let mut out = Vec::with_capacity(images.len());
    for img in images {
        let Some(img_path) = img
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let clean_rel = img_path.replace('\\', "/");
        let artifact_rel = if clean_rel.starts_with("steps/") || clean_rel == "trigger.json" {
            clean_rel.clone()
        } else if let Some(prefix) = step_prefix {
            format!("{prefix}/{clean_rel}")
        } else {
            clean_rel.clone()
        };
        let url = img
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| run_id.map(|rid| format!("/api/runs/{rid}/artifacts/{artifact_rel}")));
        out.push(GateImage {
            path: clean_rel,
            caption: img.get("caption").and_then(Value::as_str).map(String::from),
            url,
        });
    }
    out
}

/// Converts JSON array elements (either `triage_items` or `findings` schema) into `GateTriageItem`s.
pub fn parse_triage_items_from_values(
    items: &[Value],
    default_choices: &[String],
) -> Result<Vec<GateTriageItem>, String> {
    parse_triage_items_with_context(items, default_choices, None, None)
}

fn parse_triage_items_with_context(
    items: &[Value],
    default_choices: &[String],
    run_id: Option<&str>,
    step_prefix: Option<&str>,
) -> Result<Vec<GateTriageItem>, String> {
    let mut out = Vec::with_capacity(items.len());
    let fallback_default = default_choices.first().cloned();
    for (idx, item) in items.iter().enumerate() {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("item-{}", idx + 1));

        let raw_title = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id);

        // Support `findings` schema (`severity`, `file`, `line`, `detail`) seamlessly.
        let severity = item.get("severity").and_then(Value::as_str);
        let title = if let Some(sev) = severity {
            format!("[{sev}] {raw_title}")
        } else {
            raw_title.to_string()
        };

        let body = item
            .get("body")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| {
                let mut parts = Vec::new();
                if let Some(file) = item.get("file").and_then(Value::as_str) {
                    if let Some(line) = item.get("line").and_then(Value::as_i64) {
                        parts.push(format!("{file}:{line}"));
                    } else {
                        parts.push(file.to_string());
                    }
                }
                if let Some(detail) = item.get("detail").and_then(Value::as_str) {
                    if !detail.trim().is_empty() {
                        parts.push(detail.trim().to_string());
                    }
                }
                if parts.is_empty() {
                    None
                } else {
                    Some(parts.join("\n"))
                }
            });

        let default = item
            .get("default")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| fallback_default.clone());

        let images = item
            .get("images")
            .and_then(Value::as_array)
            .map(|arr| parse_gate_images(arr, run_id, step_prefix))
            .unwrap_or_default();

        out.push(GateTriageItem {
            id,
            title,
            body,
            default,
            link: item.get("link").and_then(Value::as_str).map(String::from),
            meta: item.get("meta").cloned(),
            images,
        });
    }
    Ok(out)
}

/// Builds a `triage_list` escalation payload from remaining `count`-step findings.
pub fn build_count_escalation_payload(
    title: &str,
    matched_count: usize,
    max_count: usize,
    matched_items: &[Value],
) -> GatePayload {
    let choices = vec!["fix".into(), "ignore".into()];
    let items = parse_triage_items_from_values(matched_items, &choices).unwrap_or_default();
    GatePayload {
        summary: Some(format!(
            "{title}: {matched_count} matching item(s) remain (max allowed: {max_count}) after auto-fix retries."
        )),
        choices,
        items,
        ..Default::default()
    }
}

/// On an exhausted count rule only, a submitted "fix" means another pass through
/// the fix target. Preserve the full decision, but send only chosen findings to it.
pub(crate) fn selected_count_fixes(payload: &GatePayload, answer: &GateAnswer) -> Option<String> {
    let fixes: HashMap<_, _> = answer
        .items
        .as_ref()?
        .iter()
        .filter(|a| a.choice == "fix")
        .map(|a| (a.id.as_str(), &a.note))
        .collect();
    if fixes.is_empty() {
        return None;
    }
    let selected = payload.items.iter().filter_map(|item| {
        let note = fixes.get(item.id.as_str())?;
        Some(json!({ "finding": item, "reviewer_note": note }))
    });
    Some(Value::Array(selected.collect()).to_string())
}

/// Validates a submitted `GateAnswer` against the open gate's form, payload, and `revise_to`.
/// Returns `Err(msg)` mapped to HTTP `422 Unprocessable Entity` on any schema or completeness error.
pub fn validate_gate_answer(
    form: GateForm,
    payload: &GatePayload,
    has_revise_target: bool,
    answer: &GateAnswer,
) -> Result<(), String> {
    let action = answer.action.trim().to_ascii_lowercase();
    match action.as_str() {
        "abort" => Ok(()),
        "revise" => {
            if !has_revise_target {
                return Err("This gate does not have a revise_to target step.".into());
            }
            let note_empty = answer
                .note
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty();
            if note_empty {
                return Err("Revision note must not be empty.".into());
            }
            Ok(())
        }
        "approve" => match form {
            GateForm::Approve => Ok(()),
            GateForm::PickOne => {
                let choice = answer
                    .choice
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        "pick_one gate requires a non-empty 'choice' matching one of options[].id."
                            .to_string()
                    })?;
                if !payload.options.iter().any(|o| o.id == choice) {
                    return Err(format!(
                        "Unknown choice '{choice}' for pick_one gate; expected one of: {}.",
                        payload
                            .options
                            .iter()
                            .map(|o| o.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                Ok(())
            }
            GateForm::EditText => {
                let drafts = answer.drafts.as_ref().ok_or_else(|| {
                    "edit_text gate requires 'drafts' covering every draft id in the gate."
                        .to_string()
                })?;
                let expected_ids: HashSet<&str> =
                    payload.drafts.iter().map(|d| d.id.as_str()).collect();
                let mut seen = HashSet::new();
                for d in drafts {
                    if !expected_ids.contains(d.id.as_str()) {
                        return Err(format!("Unknown draft id '{}' in edit_text answer.", d.id));
                    }
                    if !seen.insert(d.id.as_str()) {
                        return Err(format!(
                            "Duplicate draft id '{}' in edit_text answer.",
                            d.id
                        ));
                    }
                }
                if seen.len() != expected_ids.len() {
                    let missing: Vec<&str> = expected_ids
                        .into_iter()
                        .filter(|id| !seen.contains(id))
                        .collect();
                    return Err(format!(
                        "edit_text answer is missing draft id(s): {}.",
                        missing.join(", ")
                    ));
                }
                Ok(())
            }
            GateForm::TriageList => {
                let items = answer.items.as_ref().ok_or_else(|| {
                    "triage_list gate requires 'items' covering every item id in the gate."
                        .to_string()
                })?;
                let expected_ids: HashSet<&str> =
                    payload.items.iter().map(|i| i.id.as_str()).collect();
                let allowed_choices: HashSet<&str> =
                    payload.choices.iter().map(String::as_str).collect();
                let mut seen = HashSet::new();
                for item in items {
                    if !expected_ids.contains(item.id.as_str()) {
                        return Err(format!(
                            "Unknown item id '{}' in triage_list answer.",
                            item.id
                        ));
                    }
                    if !seen.insert(item.id.as_str()) {
                        return Err(format!(
                            "Duplicate item id '{}' in triage_list answer.",
                            item.id
                        ));
                    }
                    if !allowed_choices.contains(item.choice.as_str()) {
                        return Err(format!(
                            "Disallowed choice '{}' for item '{}'; expected one of: {}.",
                            item.choice,
                            item.id,
                            payload.choices.join(", ")
                        ));
                    }
                }
                if seen.len() != expected_ids.len() {
                    let missing: Vec<&str> = expected_ids
                        .into_iter()
                        .filter(|id| !seen.contains(id))
                        .collect();
                    return Err(format!(
                        "triage_list answer is missing item id(s): {}.",
                        missing.join(", ")
                    ));
                }
                Ok(())
            }
        },
        other => Err(format!(
            "Unsupported gate action '{other}'; expected 'approve', 'revise', or 'abort'."
        )),
    }
}

/// Evaluates an optional `skip_when` condition on a gate step against `<run_dir>`.
pub fn should_skip_gate(run_dir: Option<&Path>, cond: &GateSkipCondition) -> bool {
    let Some(dir) = run_dir else {
        return false;
    };
    let Ok(path) = resolve_input_ref(dir, &cond.source) else {
        return false;
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(raw.trim()) else {
        return false;
    };
    json_get_path(&val, &cond.field) == Some(&cond.equals)
}

/// Builds a deterministic auto-approved `GateAnswer` when `skip_when` skips a gate step.
pub fn build_auto_skip_answer(form: GateForm, payload: &GatePayload) -> GateAnswer {
    match form {
        GateForm::Approve => GateAnswer {
            action: "approve".into(),
            note: Some("Auto-skipped via skip_when condition.".into()),
            choice: None,
            drafts: None,
            items: None,
        },
        GateForm::PickOne => {
            let choice = payload
                .default
                .clone()
                .or_else(|| payload.options.first().map(|o| o.id.clone()));
            GateAnswer {
                action: "approve".into(),
                note: Some("Auto-skipped via skip_when condition.".into()),
                choice,
                drafts: None,
                items: None,
            }
        }
        GateForm::EditText => GateAnswer {
            action: "approve".into(),
            note: Some("Auto-skipped via skip_when condition.".into()),
            choice: None,
            drafts: Some(
                payload
                    .drafts
                    .iter()
                    .map(|d| GateDraftAnswer {
                        id: d.id.clone(),
                        text: d.text.clone(),
                    })
                    .collect(),
            ),
            items: None,
        },
        GateForm::TriageList => {
            let fallback = payload.choices.first().cloned().unwrap_or_default();
            GateAnswer {
                action: "approve".into(),
                note: Some("Auto-skipped via skip_when condition.".into()),
                choice: None,
                drafts: None,
                items: Some(
                    payload
                        .items
                        .iter()
                        .map(|i| GateTriageAnswer {
                            id: i.id.clone(),
                            choice: i.default.clone().unwrap_or_else(|| fallback.clone()),
                            note: None,
                        })
                        .collect(),
                ),
            }
        }
    }
}

/// Serializes and writes `<run_dir>/steps/<gate_step_id>/latest/decision.json` atomically.
pub fn write_decision_json(
    run_dir: &Path,
    gate_step_id: &str,
    form: GateForm,
    answer: &GateAnswer,
    auto_skipped: bool,
) -> Result<String, String> {
    let pretty = decision_json(gate_step_id, form, answer, auto_skipped)?;
    let path = step_latest_dir(run_dir, gate_step_id).join("decision.json");
    write_file_atomic(&path, pretty.as_bytes())?;
    Ok(pretty)
}

pub(super) fn decision_json(
    gate_step_id: &str,
    form: GateForm,
    answer: &GateAnswer,
    auto_skipped: bool,
) -> Result<String, String> {
    let mut doc = json!({
        "gate_id": gate_step_id,
        "form": form.as_str(),
        "action": answer.action.trim().to_ascii_lowercase(),
        "auto_skipped": auto_skipped,
    });
    if let Some(obj) = doc.as_object_mut() {
        if let Some(ref note) = answer.note {
            if !note.trim().is_empty() {
                obj.insert("note".into(), json!(note));
            }
        }
        if let Some(ref choice) = answer.choice {
            obj.insert("choice".into(), json!(choice));
        }
        if let Some(ref drafts) = answer.drafts {
            obj.insert("drafts".into(), json!(drafts));
        }
        if let Some(ref items) = answer.items {
            obj.insert("items".into(), json!(items));
        }
    }
    serde_json::to_string_pretty(&doc)
        .map_err(|e| format!("Failed to serialize decision.json: {e}"))
}
