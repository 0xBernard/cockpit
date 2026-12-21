use super::schema::{CountFilter, OutputSchema, OutputSpec};
use crate::store::new_id;
use serde_json::Value;
use std::{
    collections::HashSet,
    path::{Component, Path, PathBuf},
};

pub const DEFAULT_INPUT_MAX_BYTES: usize = 64 * 1024;

pub fn run_dir_for(data_dir: &Path, run_id: &str) -> PathBuf {
    data_dir.join("runs").join(run_id)
}

pub fn step_attempt_dir(run_dir: &Path, step_id: &str, attempt: u32) -> PathBuf {
    run_dir
        .join("steps")
        .join(step_id)
        .join(format!("attempt-{attempt}"))
}

pub fn step_latest_dir(run_dir: &Path, step_id: &str) -> PathBuf {
    run_dir.join("steps").join(step_id).join("latest")
}

/// Validates a relative artifact path so it cannot escape its parent directory via `..` or absolute roots.
pub fn validate_safe_rel_path(rel: &str) -> Result<PathBuf, String> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return Err("Artifact path must not be empty.".into());
    }
    let normalized = trimmed.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!(
            "Artifact path '{rel}' must be relative, not absolute."
        ));
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "Artifact path '{rel}' contains disallowed traversal or root components."
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(format!("Artifact path '{rel}' must point to a file."));
    }
    Ok(clean)
}

/// Resolves a read-only run artifact path strictly inside `run_dir` (canonicalizing symlinks).
pub fn resolve_run_artifact_path(run_dir: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let clean_rel = validate_safe_rel_path(rel_path)?;
    let canon_root = std::fs::canonicalize(run_dir)
        .map_err(|e| format!("Run artifact directory unavailable: {e}"))?;
    let candidate = canon_root.join(clean_rel);
    let canon_target = std::fs::canonicalize(&candidate)
        .map_err(|_| format!("Artifact '{rel_path}' not found."))?;
    if !canon_target.starts_with(&canon_root) {
        return Err(format!(
            "Artifact '{rel_path}' resolves outside the run artifact directory."
        ));
    }
    if !canon_target.is_file() {
        return Err(format!("Artifact '{rel_path}' is not a regular file."));
    }
    Ok(canon_target)
}

/// Resolves `"trigger.json"` (`<run_dir>/trigger.json`), `"run.json"` (`<run_dir>/run.json`),
/// or `"<step_id>/<file>"` (`<run_dir>/steps/<step_id>/latest/<file>`).
pub fn resolve_input_ref(run_dir: &Path, input_ref: &str) -> Result<PathBuf, String> {
    let trimmed = input_ref.trim().replace('\\', "/");
    if trimmed == "trigger.json" || trimmed == "run.json" {
        return Ok(run_dir.join(trimmed));
    }
    let (step_id, file_rel) = trimmed.split_once('/').ok_or_else(|| {
        format!(
            "Input reference '{input_ref}' must be 'trigger.json', 'run.json', or '<step_id>/<file>'."
        )
    })?;
    let clean_step = validate_safe_rel_path(step_id)?;
    if clean_step.components().count() != 1 {
        return Err(format!(
            "Input reference '{input_ref}' has invalid step id '{step_id}'."
        ));
    }
    let clean_file = validate_safe_rel_path(file_rel)?;
    Ok(step_latest_dir(run_dir, step_id).join(clean_file))
}

/// Atomically writes `bytes` to `path` via a sibling temp file + rename.
pub fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create directory '{}': {e}", parent.display()))?;
    }
    let tmp_name = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("artifact"),
        new_id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    std::fs::write(&tmp_path, bytes).map_err(|e| {
        format!(
            "Failed to write temp artifact '{}': {e}",
            tmp_path.display()
        )
    })?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed to promote artifact '{}' -> '{}': {e}",
            tmp_path.display(),
            path.display()
        ));
    }
    Ok(())
}

/// Copies all files from `attempt_dir` into `<run_dir>/steps/<step_id>/latest/` cleanly.
pub fn promote_attempt_to_latest(
    run_dir: &Path,
    step_id: &str,
    attempt_dir: &Path,
) -> Result<PathBuf, String> {
    let latest_dir = step_latest_dir(run_dir, step_id);
    if latest_dir.exists() {
        std::fs::remove_dir_all(&latest_dir).map_err(|e| {
            format!(
                "Failed to clear previous latest dir '{}': {e}",
                latest_dir.display()
            )
        })?;
    }
    std::fs::create_dir_all(&latest_dir).map_err(|e| {
        format!(
            "Failed to create latest dir '{}': {e}",
            latest_dir.display()
        )
    })?;
    if attempt_dir.is_dir() {
        copy_dir_recursive(attempt_dir, &latest_dir)?;
    }
    Ok(latest_dir)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst)
        .map_err(|e| format!("Failed to create '{}': {e}", dst.display()))?;
    let entries =
        std::fs::read_dir(src).map_err(|e| format!("Failed to read '{}': {e}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to iterate '{}': {e}", src.display()))?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else if path.is_file() {
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("Failed to read '{}': {e}", path.display()))?;
            write_file_atomic(&target, &bytes)?;
        }
    }
    Ok(())
}

/// Verifies every relative artifact path exists as a non-empty regular file inside `attempt_dir`.
pub fn verify_required_artifacts(attempt_dir: &Path, required: &[String]) -> Result<(), String> {
    let mut missing = Vec::new();
    for rel in required {
        let clean = validate_safe_rel_path(rel)?;
        let full = attempt_dir.join(&clean);
        match std::fs::metadata(&full) {
            Ok(meta) if meta.is_file() && meta.len() > 0 => {}
            Ok(meta) if meta.is_file() => {
                missing.push(format!("'{rel}' is empty (0 bytes)"));
            }
            _ => {
                missing.push(format!("'{rel}' is missing"));
            }
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Required artifact check failed: {}",
            missing.join("; ")
        ))
    }
}

/// Builds the `<cockpit_output_contract>` prompt block injected into `skill` steps with `output`.
pub fn output_contract_prompt(spec: &OutputSpec) -> String {
    let schema_name = spec.schema.as_str();
    let shape = match spec.schema {
        OutputSchema::TriageItems => {
            r#"JSON object: {"items": [{"id": "unique-string", "title": "string", "body": "optional string", "default": "optional string", "link": "optional url", "meta": {}}]}"#
        }
        OutputSchema::Findings => {
            r#"JSON object: {"items": [{"id": "unique-string", "severity": "CRITICAL"|"MAJOR"|"MINOR"|"NIT", "file": "optional path", "line": 1, "title": "string", "detail": "optional string"}]}"#
        }
        OutputSchema::EditDrafts => {
            r#"JSON object: {"drafts": [{"id": "unique-string", "title": "optional string", "text": "string", "link": "optional url"}]}"#
        }
        OutputSchema::PickOptions => {
            r#"JSON object: {"options": [{"id": "unique-string", "label": "string", "description": "optional string"}], "default": "optional option id"}"#
        }
        OutputSchema::JsonObject => "Any valid JSON object `{ ... }`.",
        OutputSchema::Markdown => "Non-empty Markdown response (written directly as Markdown).",
    };

    if spec.schema == OutputSchema::Markdown {
        format!(
            "<cockpit_output_contract file=\"{}\" schema=\"{schema_name}\">\n\
             Produce non-empty Markdown directly as your final reply. Cockpit will persist it to `{}`.\n\
             </cockpit_output_contract>",
            spec.file, spec.file
        )
    } else {
        format!(
            "<cockpit_output_contract file=\"{}\" schema=\"{schema_name}\">\n\
             End your response with a single valid ```json fenced block (or raw JSON) matching:\n\
             {shape}\n\
             Do not attempt to write `{}` directly under read_only sandboxing; Cockpit validates your JSON output and writes the artifact itself.\n\
             </cockpit_output_contract>",
            spec.file, spec.file
        )
    }
}

/// Extracts and validates structured output from an assistant reply according to `OutputSpec`,
/// returning the canonical string bytes to write to `$COCKPIT_OUT/<file>`.
pub fn extract_and_validate_output(
    assistant_text: &str,
    spec: &OutputSpec,
) -> Result<String, String> {
    let trimmed = assistant_text.trim();
    if spec.schema == OutputSchema::Markdown {
        if trimmed.is_empty() {
            return Err("Expected non-empty Markdown output, got empty response.".into());
        }
        return Ok(trimmed.to_string());
    }

    // Codex may concatenate a progress sentence and the final review without
    // a separator. Parse only a whole trailing object after plain prose, never
    // search inside broken JSON or skip over an earlier finding.
    let candidate =
        if spec.schema == OutputSchema::Findings && trimmed.starts_with(char::is_alphabetic) {
            // Both a raw object and an opening fence may be glued to prose.
            // Allow inline code in the commentary, but never skip a JSON boundary.
            let first = trimmed
                .find('{')
                .into_iter()
                .chain(trimmed.find("```"))
                .min();
            match first {
                Some(i) if !trimmed[..i].contains(['[', ']', '}']) => &trimmed[i..],
                _ => trimmed,
            }
        } else {
            trimmed
        };
    let parsed: Value = match serde_json::from_str(candidate) {
        Ok(val) => val,
        Err(direct_err) => {
            if spec.schema == OutputSchema::Findings
                && (!candidate.starts_with("```")
                    || !candidate.ends_with("```")
                    || candidate.matches("```").count() != 2)
            {
                return Err(format!(
                    "Expected one complete findings object: {direct_err}"
                ));
            }
            let Some(block) = extract_last_fenced_block(candidate) else {
                return Err(format!(
                    "Could not parse response as JSON ({direct_err}) and no fenced ```json block was found."
                ));
            };
            serde_json::from_str(block.trim())
                .map_err(|e| format!("Fenced JSON block could not be parsed: {e}"))?
        }
    };

    validate_json_schema(&parsed, spec.schema)?;
    serde_json::to_string_pretty(&parsed)
        .map_err(|e| format!("Failed to serialize validated JSON: {e}"))
}

/// Validates an already-written file inside `attempt_dir` against `OutputSpec` (for `script` steps).
pub fn validate_artifact_file(attempt_dir: &Path, spec: &OutputSpec) -> Result<(), String> {
    let rel = validate_safe_rel_path(&spec.file)?;
    let full = attempt_dir.join(rel);
    let raw = std::fs::read_to_string(&full).map_err(|e| {
        format!(
            "Expected output artifact '{}' was not readable: {e}",
            spec.file
        )
    })?;
    if spec.schema == OutputSchema::Markdown {
        if raw.trim().is_empty() {
            return Err(format!(
                "Markdown output artifact '{}' is empty.",
                spec.file
            ));
        }
        return Ok(());
    }
    let val: Value = serde_json::from_str(raw.trim())
        .map_err(|e| format!("Output artifact '{}' is not valid JSON: {e}", spec.file))?;
    validate_json_schema(&val, spec.schema)
}

/// Extracts the last fenced code block, preferring ```json over untyped ``` blocks.
fn extract_last_fenced_block(text: &str) -> Option<String> {
    let mut last_json: Option<String> = None;
    let mut last_any: Option<String> = None;

    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim_start();
        if let Some(after_ticks) = trimmed.strip_prefix("```") {
            let lang = after_ticks.trim().to_ascii_lowercase();
            let mut body = Vec::new();
            i += 1;
            let mut closed = false;
            while i < lines.len() {
                if lines[i].trim_start().starts_with("```") {
                    closed = true;
                    break;
                }
                body.push(lines[i]);
                i += 1;
            }
            if closed {
                let content = body.join("\n");
                if lang == "json" {
                    last_json = Some(content.clone());
                }
                last_any = Some(content);
            }
        }
        i += 1;
    }

    last_json.or(last_any)
}

pub fn validate_json_schema(val: &Value, schema: OutputSchema) -> Result<(), String> {
    let Some(obj) = val.as_object() else {
        return Err("Expected top-level JSON object.".into());
    };

    match schema {
        OutputSchema::Markdown => Ok(()),
        OutputSchema::JsonObject => Ok(()),
        OutputSchema::TriageItems => {
            let items = obj.get("items").and_then(Value::as_array).ok_or_else(|| {
                "triage_items schema requires top-level array 'items'.".to_string()
            })?;
            let mut ids = HashSet::new();
            for (idx, item) in items.iter().enumerate() {
                let item_obj = item
                    .as_object()
                    .ok_or_else(|| format!("items[{idx}] must be a JSON object."))?;
                let id = require_non_empty_str(item_obj, "id", &format!("items[{idx}]"))?;
                if !ids.insert(id.to_string()) {
                    return Err(format!("Duplicate item id '{id}' in triage_items."));
                }
                require_non_empty_str(item_obj, "title", &format!("items[{idx}]"))?;
                check_optional_str(item_obj, "body", &format!("items[{idx}]"))?;
                check_optional_str(item_obj, "default", &format!("items[{idx}]"))?;
                check_optional_str(item_obj, "link", &format!("items[{idx}]"))?;
                if let Some(meta) = item_obj.get("meta") {
                    if !meta.is_null() && !meta.is_object() {
                        return Err(format!("items[{idx}].meta must be an object."));
                    }
                }
                check_optional_images(item_obj, &format!("items[{idx}]"))?;
            }
            check_optional_images(obj, "triage_items")?;
            Ok(())
        }
        OutputSchema::Findings => {
            let items = obj
                .get("items")
                .and_then(Value::as_array)
                .ok_or_else(|| "findings schema requires top-level array 'items'.".to_string())?;
            let mut ids = HashSet::new();
            for (idx, item) in items.iter().enumerate() {
                let item_obj = item
                    .as_object()
                    .ok_or_else(|| format!("items[{idx}] must be a JSON object."))?;
                let id = require_non_empty_str(item_obj, "id", &format!("items[{idx}]"))?;
                if !ids.insert(id.to_string()) {
                    return Err(format!("Duplicate finding id '{id}' in findings."));
                }
                // Count filters match the stored value exactly, including whitespace.
                let sev = item_obj
                    .get("severity")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !matches!(sev, "CRITICAL" | "MAJOR" | "MINOR" | "NIT") {
                    return Err(format!(
                        "items[{idx}].severity '{sev}' must be one of CRITICAL, MAJOR, MINOR, NIT."
                    ));
                }
                require_non_empty_str(item_obj, "title", &format!("items[{idx}]"))?;
                check_optional_str(item_obj, "file", &format!("items[{idx}]"))?;
                check_optional_str(item_obj, "detail", &format!("items[{idx}]"))?;
                if let Some(line) = item_obj.get("line") {
                    if !line.is_null() && !line.is_i64() && !line.is_u64() {
                        return Err(format!("items[{idx}].line must be an integer."));
                    }
                }
            }
            Ok(())
        }
        OutputSchema::EditDrafts => {
            let drafts = obj.get("drafts").and_then(Value::as_array).ok_or_else(|| {
                "edit_drafts schema requires top-level array 'drafts'.".to_string()
            })?;
            let mut ids = HashSet::new();
            for (idx, draft) in drafts.iter().enumerate() {
                let draft_obj = draft
                    .as_object()
                    .ok_or_else(|| format!("drafts[{idx}] must be a JSON object."))?;
                let id = require_non_empty_str(draft_obj, "id", &format!("drafts[{idx}]"))?;
                if !ids.insert(id.to_string()) {
                    return Err(format!("Duplicate draft id '{id}' in edit_drafts."));
                }
                if !draft_obj.get("text").is_some_and(Value::is_string) {
                    return Err(format!("drafts[{idx}].text must be a string."));
                }
                check_optional_str(draft_obj, "title", &format!("drafts[{idx}]"))?;
                check_optional_str(draft_obj, "link", &format!("drafts[{idx}]"))?;
            }
            Ok(())
        }
        OutputSchema::PickOptions => {
            let options = obj
                .get("options")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    "pick_options schema requires top-level array 'options'.".to_string()
                })?;
            if options.is_empty() {
                return Err("pick_options 'options' array must not be empty.".into());
            }
            let mut ids = HashSet::new();
            for (idx, opt) in options.iter().enumerate() {
                let opt_obj = opt
                    .as_object()
                    .ok_or_else(|| format!("options[{idx}] must be a JSON object."))?;
                let id = require_non_empty_str(opt_obj, "id", &format!("options[{idx}]"))?;
                if !ids.insert(id.to_string()) {
                    return Err(format!("Duplicate option id '{id}' in pick_options."));
                }
                require_non_empty_str(opt_obj, "label", &format!("options[{idx}]"))?;
                check_optional_str(opt_obj, "description", &format!("options[{idx}]"))?;
            }
            if let Some(default_val) = obj.get("default") {
                if !default_val.is_null() {
                    let Some(def_id) = default_val.as_str() else {
                        return Err("pick_options.default must be a string.".into());
                    };
                    if !ids.contains(def_id) {
                        return Err(format!(
                            "pick_options.default '{def_id}' does not match any option id."
                        ));
                    }
                }
            }
            Ok(())
        }
    }
}

fn require_non_empty_str<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
    ctx: &str,
) -> Result<&'a str, String> {
    let val = obj
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{ctx}.{key} must be a non-empty string."))?;
    Ok(val)
}

fn check_optional_str(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    ctx: &str,
) -> Result<(), String> {
    if let Some(v) = obj.get(key) {
        if !v.is_null() && !v.is_string() {
            return Err(format!("{ctx}.{key} must be a string."));
        }
    }
    Ok(())
}

fn check_optional_images(obj: &serde_json::Map<String, Value>, ctx: &str) -> Result<(), String> {
    let Some(val) = obj.get("images") else {
        return Ok(());
    };
    if val.is_null() {
        return Ok(());
    }
    let Some(arr) = val.as_array() else {
        return Err(format!("{ctx}.images must be an array."));
    };
    for (idx, entry) in arr.iter().enumerate() {
        let entry_ctx = format!("{ctx}.images[{idx}]");
        let Some(img_obj) = entry.as_object() else {
            return Err(format!("{entry_ctx} must be a JSON object."));
        };
        require_non_empty_str(img_obj, "path", &entry_ctx)?;
        check_optional_str(img_obj, "caption", &entry_ctx)?;
        check_optional_str(img_obj, "url", &entry_ctx)?;
    }
    Ok(())
}

/// Traverses a dot-separated field path inside a JSON value.
pub fn json_get_path<'a>(val: &'a Value, field_path: &str) -> Option<&'a Value> {
    let mut cur = val;
    for part in field_path.split('.').filter(|s| !s.is_empty()) {
        cur = cur.get(part)?;
    }
    Some(cur)
}

#[derive(Clone, Debug)]
pub struct CountEvalResult {
    pub total_count: usize,
    pub matched_count: usize,
    pub matched_items: Vec<Value>,
}

pub fn evaluate_count_step(
    run_dir: &Path,
    source_step: &str,
    file: &str,
    items_field: &str,
    filter: Option<&CountFilter>,
) -> Result<CountEvalResult, String> {
    let clean_file = validate_safe_rel_path(file)?;
    let path = step_latest_dir(run_dir, source_step).join(clean_file);
    let raw = std::fs::read_to_string(&path).map_err(|e| {
        format!("Count source artifact '{source_step}/{file}' could not be read: {e}")
    })?;
    let json: Value = serde_json::from_str(&raw).map_err(|e| {
        format!("Count source artifact '{source_step}/{file}' is not valid JSON: {e}")
    })?;
    let arr = json_get_path(&json, items_field)
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!("Count source '{source_step}/{file}' does not contain array '{items_field}'.")
        })?;

    let mut matched_items = Vec::new();
    for item in arr {
        let matches = match filter {
            None => true,
            Some(f) => {
                let field_val = json_get_path(item, &f.field);
                let in_ok = match &f.in_values {
                    Some(allowed) => match field_val {
                        Some(Value::String(s)) => allowed.iter().any(|a| a == s),
                        Some(other) => {
                            let s = other.to_string();
                            allowed.iter().any(|a| a == &s)
                        }
                        None => false,
                    },
                    None => true,
                };
                let eq_ok = match &f.equals {
                    Some(expected) => field_val == Some(expected),
                    None => true,
                };
                in_ok && eq_ok
            }
        };
        if matches {
            matched_items.push(item.clone());
        }
    }

    Ok(CountEvalResult {
        total_count: arr.len(),
        matched_count: matched_items.len(),
        matched_items,
    })
}
