//! The models.dev snapshot validator and atomic writer (port of
//! `scripts/model-snapshot-core.mjs`).
//!
//! Release tooling validates a fetched models.dev payload before it may replace the packaged
//! `resources/model-capabilities.json`, then writes it through a temporary file in the same
//! directory so a failed refresh keeps the known-good snapshot.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

/// Most providers a models.dev snapshot may carry.
pub const MAX_MODELS_DEV_PROVIDERS: usize = 1_024;
/// Most models a models.dev snapshot may carry across every provider.
pub const MAX_MODELS_DEV_MODELS: usize = 100_000;
/// Longest provider or model id (UTF-16 code units, as JavaScript counts).
pub const MAX_MODELS_DEV_ID_LENGTH: usize = 512;
/// Largest numeric limit a model may declare.
pub const MAX_MODELS_DEV_NUMERIC_VALUE: f64 = 1_000_000_000.0;
/// Most bytes a serialized snapshot may occupy.
pub const MAX_MODELS_DEV_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

/// JavaScript's `String.prototype.length`: UTF-16 code units.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn record(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn assert_optional_string(value: Option<&Value>, field: &str) -> Result<(), String> {
    if let Some(value) = value
        && !value.is_string()
    {
        return Err(format!("models.dev model {field} must be a string when present."));
    }
    Ok(())
}

fn assert_optional_boolean(value: Option<&Value>, field: &str) -> Result<(), String> {
    if let Some(value) = value
        && !value.is_boolean()
    {
        return Err(format!("models.dev model {field} must be a boolean when present."));
    }
    Ok(())
}

fn assert_optional_string_array(value: Option<&Value>, field: &str) -> Result<(), String> {
    if let Some(value) = value {
        let valid = value.as_array().is_some_and(|entries| entries.iter().all(Value::is_string));
        if !valid {
            return Err(format!("models.dev model {field} must be a string array when present."));
        }
    }
    Ok(())
}

fn assert_optional_limit(value: Option<&Value>, field: &str) -> Result<(), String> {
    if let Some(value) = value {
        let valid = value
            .as_f64()
            .is_some_and(|number| number.is_finite() && (0.0..=MAX_MODELS_DEV_NUMERIC_VALUE).contains(&number));
        if !valid {
            return Err(format!("models.dev model {field} must be a non-negative number when present."));
        }
    }
    Ok(())
}

fn validate_model(model_value: &Value, provider_id: &str, model_id: &str) -> Result<(), String> {
    let Some(model) = record(model_value) else {
        return Err(format!("models.dev provider {provider_id} has an invalid model {model_id}."));
    };
    match model.get("name") {
        Some(Value::String(name)) if !name.is_empty() => {}
        _ => return Err(format!("models.dev model {provider_id}/{model_id} must have a name.")),
    }
    for field in ["id", "description", "family", "knowledge", "release_date", "last_updated"] {
        assert_optional_string(model.get(field), &format!("{provider_id}/{model_id}.{field}"))?;
    }
    for field in ["attachment", "reasoning", "tool_call", "open_weights"] {
        assert_optional_boolean(model.get(field), &format!("{provider_id}/{model_id}.{field}"))?;
    }

    let modalities = match model.get("modalities") {
        None => None,
        Some(value) => Some(
            record(value)
                .ok_or_else(|| format!("models.dev model {provider_id}/{model_id}.modalities must be an object."))?,
        ),
    };
    assert_optional_string_array(
        modalities.and_then(|m| m.get("input")),
        &format!("{provider_id}/{model_id}.modalities.input"),
    )?;
    assert_optional_string_array(
        modalities.and_then(|m| m.get("output")),
        &format!("{provider_id}/{model_id}.modalities.output"),
    )?;

    let limit = match model.get("limit") {
        None => None,
        Some(value) => Some(
            record(value)
                .ok_or_else(|| format!("models.dev model {provider_id}/{model_id}.limit must be an object."))?,
        ),
    };
    assert_optional_limit(limit.and_then(|l| l.get("context")), &format!("{provider_id}/{model_id}.limit.context"))?;
    assert_optional_limit(limit.and_then(|l| l.get("input")), &format!("{provider_id}/{model_id}.limit.input"))?;
    assert_optional_limit(limit.and_then(|l| l.get("output")), &format!("{provider_id}/{model_id}.limit.output"))?;

    let Some(tiers) = model.get("cost").and_then(record).and_then(|cost| cost.get("tiers")) else { return Ok(()) };
    let path = format!("{provider_id}/{model_id}.cost.tiers");
    let Some(tiers) = tiers.as_array() else {
        return Err(format!("models.dev model {path} must be an array."));
    };
    tiers.iter().enumerate().try_for_each(|(index, tier)| validate_cost_tier(tier, &format!("{path}[{index}]")))
}

/// The price of a model from a size of the request on.
fn validate_cost_tier(entry: &Value, path: &str) -> Result<(), String> {
    let Some(entry) = record(entry) else {
        return Err(format!("models.dev model {path} must be an object."));
    };
    let tier = entry.get("tier").and_then(record);
    if !tier.and_then(|tier| tier.get("type")).and_then(Value::as_str).is_some_and(|kind| !kind.is_empty()) {
        return Err(format!("models.dev model {path}.tier must have a non-empty type."));
    }
    let size = tier.and_then(|tier| tier.get("size")).filter(|size| size.is_number());
    if size.is_none() {
        return Err(format!("models.dev model {path}.tier.size must be a non-negative number."));
    }
    assert_optional_limit(size, &format!("{path}.tier.size"))?;
    ["input", "output", "cache_read", "cache_write"]
        .into_iter()
        .try_for_each(|field| assert_optional_limit(entry.get(field), &format!("{path}.{field}")))
}

/// Validate a fetched models.dev catalog and return it unchanged.
///
/// A payload with no provider or no model is an error, as is any malformed field, so an empty or
/// half-parsed response can never replace the packaged snapshot.
///
/// # Errors
/// The message names the first invalid field, the way the release script reports it.
pub fn validate_models_dev_snapshot(value: &Value) -> Result<&Value, String> {
    let Some(catalog) = record(value) else {
        return Err("models.dev returned an unexpected payload.".to_owned());
    };
    let mut model_count = 0usize;
    if catalog.len() > MAX_MODELS_DEV_PROVIDERS {
        return Err("models.dev returned too many providers.".to_owned());
    }
    for (provider_id, provider_value) in catalog {
        if provider_id.is_empty() || js_length(provider_id) > MAX_MODELS_DEV_ID_LENGTH {
            return Err("models.dev returned an invalid provider identity.".to_owned());
        }
        let models = record(provider_value).and_then(|provider| provider.get("models")).and_then(record);
        let Some(models) = models else {
            return Err(format!("models.dev provider {provider_id} must contain a models object."));
        };
        for (model_id, model) in models {
            if model_id.is_empty() || js_length(model_id) > MAX_MODELS_DEV_ID_LENGTH {
                return Err(format!("models.dev provider {provider_id} contains an invalid model id."));
            }
            validate_model(model, provider_id, model_id)?;
            model_count += 1;
            if model_count > MAX_MODELS_DEV_MODELS {
                return Err("models.dev returned too many models.".to_owned());
            }
        }
    }
    if catalog.is_empty() || model_count == 0 {
        return Err("models.dev returned an empty catalog.".to_owned());
    }
    Ok(value)
}

/// Serialize a validated snapshot the way the packaged file is written (two-space JSON, a final
/// newline) and refuse one larger than `maximum_bytes`.
///
/// # Errors
/// A non-positive limit, or a serialization above it.
pub fn serialize_models_dev_snapshot(value: &Value, maximum_bytes: usize) -> Result<String, String> {
    if maximum_bytes == 0 {
        return Err("models.dev snapshot byte limit must be a positive safe integer.".to_owned());
    }
    let mut serialized =
        serde_json::to_string_pretty(value).map_err(|error| format!("models.dev snapshot: {error}"))?;
    serialized.push('\n');
    if serialized.len() > maximum_bytes {
        return Err("Validated models.dev snapshot exceeds the packaged snapshot byte limit.".to_owned());
    }
    Ok(serialized)
}

/// Write `contents` through a temporary file next to `destination`, then rename it into place.
///
/// The temporary file is removed on every path, so a failed rename leaves no partial snapshot.
///
/// # Errors
/// The directory, write or rename failure.
pub fn write_file_atomically(contents: &str, destination: &Path) -> Result<(), String> {
    static TEMPORARY_COUNTER: AtomicU64 = AtomicU64::new(0);
    let directory = destination.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&directory).map_err(|error| format!("{}: {error}", directory.display()))?;
    let unique = TEMPORARY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temporary = destination.with_file_name(format!(
        "{}.tmp-{}-{unique}",
        destination.file_name().map(|name| name.to_string_lossy()).unwrap_or_default(),
        std::process::id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        file.write_all(contents.as_bytes())?;
        drop(file);
        std::fs::rename(&temporary, destination)
    })();
    drop(std::fs::remove_file(&temporary));
    result.map_err(|error| error.to_string())
}
