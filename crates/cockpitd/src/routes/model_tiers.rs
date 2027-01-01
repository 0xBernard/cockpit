//! The tier editor uses local configuration only. Never probe adapters or
//! return a ProviderConfig (which may include private connection settings).
use super::*;
use axum::extract::rejection::JsonRejection;
use cockpit_core::{config::ModelTiersConfig, BackendRegistry};
use serde_json::Value;
use std::{fs, io::Write};
use toml_edit::{DocumentMut, Item, Table};

const TIERS: [&str; 3] = ["heavy", "medium", "light"];

pub(super) fn router() -> Router<Arc<DaemonState>> {
    Router::new().route("/api/model-tiers", get(list).put(update))
}

fn valid_model(id: &str) -> bool {
    id.len() <= 160
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/+:@-".contains(&b))
        && model_policy::validate_explicit_selection("tier", id).is_ok()
        && id.split('/').all(|part| !part.is_empty() && part != "..")
}

fn effective(
    tiers: &ModelTiersConfig,
    defaults: &ModelTiersConfig,
    allowed: impl Fn(&str) -> bool,
) -> ModelTiersConfig {
    let resolve = |key| {
        tiers
            .resolve(key)
            .or_else(|| defaults.resolve(key))
            .filter(|id| allowed(id))
            .map(str::to_owned)
    };
    ModelTiersConfig {
        heavy: resolve("heavy"),
        medium: resolve("medium"),
        light: resolve("light"),
    }
}

fn visible_model(registry: &BackendRegistry, provider: &str, model: &str) -> bool {
    valid_model(model) && registry.validate_model(provider, model).is_ok()
}

fn snapshot(config: &Config, builtins: &Config, registry: &BackendRegistry) -> Json<Value> {
    let providers: Vec<_> = config
        .providers
        .iter()
        .filter(|(id, _)| !model_policy::retired_provider(id))
        .map(|(id, provider)| {
            let allowed = |model: &str| visible_model(registry, id, model);
            let empty = ModelTiersConfig::default();
            let defaults = builtins
                .providers
                .get(id)
                .map(|p| effective(&p.tiers, &empty, allowed))
                .unwrap_or_default();
            let tiers = effective(&provider.tiers, &defaults, allowed);
            let mut models: Vec<_> = provider
                .model_catalog
                .iter()
                .map(|s| s.trim())
                .filter(|id| allowed(id))
                .collect();
            if models.is_empty() {
                for source in [&tiers, &defaults] {
                    models.extend(TIERS.iter().filter_map(|key| source.resolve(key)));
                }
            }
            models.sort_unstable();
            models.dedup();
            json!({
                "id": id,
                "name": provider.display_label(id),
                "enabled": provider.enabled,
                "tiers": tiers,
                "defaults": defaults,
                "models": models,
            })
        })
        .collect();
    Json(json!({ "providers": providers }))
}

async fn list(State(state): State<Arc<DaemonState>>) -> Json<Value> {
    let config = state.config.read().unwrap();
    let registry = state.registry.read().unwrap();
    snapshot(&config, &Config::default_providers(), &registry)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    provider: String,
    expected: ModelTiersConfig,
    tiers: ModelTiersConfig,
}

impl Update {
    fn parse(body: Value) -> Option<Self> {
        // ModelTiersConfig is intentionally permissive when reading operator
        // TOML. The API must reject typos and arrays before a full replacement.
        for field in ["expected", "tiers"] {
            for (name, value) in body.get(field)?.as_object()? {
                if !TIERS.contains(&name.as_str())
                    || !(value.is_null() || value.as_str().is_some_and(valid_model))
                {
                    return None;
                }
            }
        }
        let update: Self = serde_json::from_value(body).ok()?;
        (!model_policy::retired_provider(&update.provider)).then_some(update)
    }
}

async fn update(
    State(state): State<Arc<DaemonState>>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let Some(request) = body.ok().and_then(|Json(v)| Update::parse(v)) else {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_model_tiers",
            "Provide a provider, expected tiers and replacement tiers. Use heavy, medium or light with a model ID or null.",
        );
    };
    for model in TIERS.iter().filter_map(|tier| request.tiers.resolve(tier)) {
        if let Err(message) = check_choice(&state, &request.provider, model) {
            return model_policy_error(message);
        }
    }
    match tokio::task::spawn_blocking(move || save(&state, request)).await {
        Ok(Ok(view)) => view.into_response(),
        Ok(Err(SaveError::UnknownProvider)) => error_response(
            StatusCode::NOT_FOUND,
            "unknown_provider",
            "Provider is not configured.",
        ),
        Ok(Err(SaveError::Conflict)) => error_response(
            StatusCode::CONFLICT,
            "stale_model_tiers",
            "Model tiers changed in Cockpit or on disk. Reload before saving.",
        ),
        _ => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "config_save_failed",
            "Unable to update the Cockpit configuration. Check the file and its permissions.",
        ),
    }
}

enum SaveError {
    UnknownProvider,
    Conflict,
    Config,
}

impl From<std::io::Error> for SaveError {
    fn from(_: std::io::Error) -> Self {
        Self::Config
    }
}

fn save(state: &DaemonState, request: Update) -> Result<Json<Value>, SaveError> {
    let builtins = Config::default_providers();
    let id = &request.provider;
    let builtin = builtins.providers.get(id);
    let defaults = builtin.map(|p| p.tiers.clone()).unwrap_or_default();

    // Keep the comparison, durable replacement and publication to new runs
    // under one lock. A second editor with the same expectation must lose.
    let mut config = state.config.write().unwrap();
    let provider = config
        .providers
        .get_mut(id)
        .ok_or(SaveError::UnknownProvider)?;
    // Compare what the editor saw, including hidden catalog aliases. Follow
    // provider edits' config -> registry lock order and release before disk I/O.
    let visible = |tiers: &ModelTiersConfig| {
        let registry = state.registry.read().unwrap();
        effective(tiers, &defaults, |model| {
            visible_model(&registry, id, model)
        })
    };
    if visible(&provider.tiers) != request.expected {
        return Err(SaveError::Conflict);
    }

    let path = &state.config_path;
    let source = read_config(path)?;
    let mut doc = source
        .as_deref()
        .unwrap_or_default()
        .parse::<DocumentMut>()
        .map_err(|_| SaveError::Config)?;
    let disk: Config = toml_edit::de::from_document(doc.clone()).map_err(|_| SaveError::Config)?;
    let previous = disk
        .providers
        .get(id)
        .or(builtin)
        .ok_or(SaveError::Conflict)?;
    if visible(&previous.tiers) != request.expected {
        return Err(SaveError::Conflict);
    }

    let next = effective(&request.tiers, &defaults, valid_model);
    if !disk.providers.contains_key(id) && next == defaults {
        return Ok(snapshot(
            &config,
            &builtins,
            &state.registry.read().unwrap(),
        ));
    }
    edit_tiers(&mut doc, id, previous, &request.tiers, &defaults)?;
    let edited = doc.to_string();
    let checked: Config = toml_edit::de::from_str(&edited).map_err(|_| SaveError::Config)?;
    let saved = checked.providers.get(id).ok_or(SaveError::Config)?;
    if effective(&saved.tiers, &defaults, valid_model) != next {
        return Err(SaveError::Config);
    }
    if Some(&edited) != source.as_ref() {
        replace_config(path, source.as_deref(), &edited)?;
    }
    provider.tiers = next;
    Ok(snapshot(
        &config,
        &builtins,
        &state.registry.read().unwrap(),
    ))
}

fn edit_tiers(
    doc: &mut DocumentMut,
    id: &str,
    previous: &ProviderConfig,
    replacement: &ModelTiersConfig,
    defaults: &ModelTiersConfig,
) -> Result<(), SaveError> {
    let providers = doc
        .entry("providers")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_like_mut()
        .ok_or(SaveError::Config)?;
    if !providers.contains_key(id) {
        // A provider absent from the file inherits its full built-in definition.
        // Materializing just a tiers table would drop transport, enabled, etc.
        let mut template = toml_edit::ser::to_document(previous).map_err(|_| SaveError::Config)?;
        template.remove("tiers");
        providers.insert(id, template.into_item());
    }
    let provider = providers
        .get_mut(id)
        .and_then(Item::as_table_like_mut)
        .ok_or(SaveError::Config)?;
    if !provider.contains_key("tiers") {
        provider.insert("tiers", Item::Table(Table::new()));
    }
    let item = provider.get_mut("tiers").ok_or(SaveError::Config)?;
    let tiers = item.as_table_like_mut().ok_or(SaveError::Config)?;
    let mut comments = Vec::new();
    for key in TIERS {
        let model = replacement.resolve(key);
        if tiers.get(key).and_then(Item::as_str) == model {
            continue;
        }
        if let Some(model) = model.filter(|_| model != defaults.resolve(key)) {
            let mut value = toml_edit::Value::from(model);
            if let Some(old) = tiers.get_mut(key).and_then(Item::as_value_mut) {
                *value.decor_mut() = old.decor().clone();
                *old = value;
            } else {
                tiers.insert(key, Item::Value(value));
            }
        } else if let Some((name, value)) = tiers.get_key_value(key) {
            // A reset removes the setting, but retain notes attached to it.
            let before = name.leaf_decor().prefix();
            let after = value.as_value().and_then(|v| v.decor().suffix());
            for part in [before, after].into_iter().flatten() {
                if let Some(text) = part.as_str().filter(|s| s.contains('#')) {
                    comments.push(text.trim().to_owned());
                }
            }
            tiers.remove(key);
        }
    }
    if !comments.is_empty() {
        let notes = comments.join("\n");
        if let Some(table) = item.as_table_mut().filter(|t| !t.is_dotted()) {
            let header = table
                .decor()
                .suffix()
                .and_then(|s| s.as_str())
                .unwrap_or_default();
            let suffix = format!("{header}\n{notes}");
            table.decor_mut().set_suffix(suffix);
        } else {
            doc.set_trailing(format!(
                "{notes}\n{}",
                doc.trailing().as_str().unwrap_or_default()
            ));
        }
    }
    Ok(())
}

fn read_config(path: &StdPath) -> Result<Option<String>, SaveError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(fs::read_to_string(path)?)),
        Ok(_) => Err(SaveError::Config),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn replace_config(path: &StdPath, original: Option<&str>, edited: &str) -> Result<(), SaveError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // A config may contain secrets. Keep the temporary file private from its
    // creation and rename directly over the original without unlinking it.
    let temp = path.with_file_name(format!(".cockpit-config-{}.tmp", new_id()));
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let result = (|| {
        file.write_all(edited.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if read_config(path)?.as_deref() != original {
            return Err(SaveError::Conflict);
        }
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
