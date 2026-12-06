//! The provider intent / discovery-cache split of `main/services/portable-config-core.ts`
//! (`splitStoredProvider` / `composeStoredProvider`).
//!
//! Documents are [`Object`]s rather than typed structs so hand-authored JSON keeps JavaScript's
//! behaviour exactly: unknown keys survive, `__proto__` is ordinary data, and the spread order is
//! the TS spread order.

use aiden_json::{Object, Value};

/// `splitStoredProvider`: portable intent plus this machine's regenerable cache.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredProviderSplit {
    /// `PortableProvider`: everything the user configured, without the cache.
    pub intent: Object,
    /// `ProviderModelCacheEntry`.
    pub cache: Object,
}

fn custom_model_options(model_metadata: &Object) -> Object {
    let mut custom = Object::new();
    for (id, metadata) in model_metadata {
        let Some(metadata) = metadata.as_object() else { continue };
        let has_overrides = metadata.contains_key("overrides");
        let manually_added = metadata.get("manuallyAdded").and_then(Value::as_bool) == Some(true);
        if !has_overrides && !manually_added {
            continue;
        }
        let mut options = Object::new();
        if let Some(Value::Object(overrides)) = metadata.get("overrides") {
            for (key, value) in overrides {
                options.insert(key.clone(), value.clone());
            }
        }
        if manually_added {
            options.insert("manuallyAdded", Value::Bool(true));
        }
        custom.insert(id.clone(), Value::Object(options));
    }
    custom
}

/// `splitStoredProvider`.
pub fn split_stored_provider(provider: &Object) -> StoredProviderSplit {
    let mut intent = provider.clone();
    intent.remove("models");
    intent.remove("modelMetadata");
    if let Some(Value::Object(metadata)) = provider.get("modelMetadata") {
        let custom = custom_model_options(metadata);
        if custom.is_empty() {
            intent.remove("customModelOptions");
        } else {
            intent.insert("customModelOptions", Value::Object(custom));
        }
    }
    let mut cache = Object::new();
    if let Some(models) = provider.get("models") {
        cache.insert("models", models.clone());
    }
    if let Some(metadata) = provider.get("modelMetadata") {
        cache.insert("modelMetadata", metadata.clone());
    }
    StoredProviderSplit { intent, cache }
}

fn detected_metadata(metadata: &Object) -> Object {
    let mut detected = metadata.clone();
    detected.remove("overrides");
    detected.remove("manuallyAdded");
    detected
}

/// `composeStoredProvider`: recombine portable intent with this machine's discovery cache.
pub fn compose_stored_provider(intent: &Object, cache: Option<&Object>) -> Object {
    let mut safe_intent = intent.clone();
    safe_intent.remove("models");
    safe_intent.remove("modelMetadata");
    let mut composed = safe_intent.clone();
    let models = cache.and_then(|c| c.get("models")).and_then(Value::as_array).cloned().unwrap_or_default();
    composed.insert("models", Value::Array(models));
    if let Some(Value::Object(metadata)) = cache.and_then(|c| c.get("modelMetadata")) {
        let mut next = Object::new();
        for (id, metadata) in metadata {
            match metadata.as_object() {
                Some(metadata) => next.insert(id.clone(), Value::Object(detected_metadata(metadata))),
                None => next.insert(id.clone(), metadata.clone()),
            };
        }
        composed.insert("modelMetadata", Value::Object(next));
    }
    let Some(Value::Object(options_by_id)) = safe_intent.get("customModelOptions") else {
        return composed;
    };
    for (id, options) in options_by_id {
        let Some(options) = options.as_object() else { continue };
        let manually_added = options.get("manuallyAdded").and_then(Value::as_bool) == Some(true);
        let has_overrides = options.keys().any(|key| key != "manuallyAdded");
        let mut next = Object::new();
        next.insert("source", Value::from("provider"));
        let existing = composed
            .get("modelMetadata")
            .and_then(Value::as_object)
            .and_then(|m| m.get(id))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (key, value) in &existing {
            next.insert(key.clone(), value.clone());
        }
        if has_overrides {
            let mut overrides = Object::new();
            for (key, value) in options {
                if key != "manuallyAdded" {
                    overrides.insert(key.clone(), value.clone());
                }
            }
            next.insert("overrides", Value::Object(overrides));
        }
        if manually_added {
            next.insert("manuallyAdded", Value::Bool(true));
        }
        let mut metadata = composed.get("modelMetadata").and_then(Value::as_object).cloned().unwrap_or_default();
        metadata.insert(id.clone(), Value::Object(next));
        composed.insert("modelMetadata", Value::Object(metadata));
        if manually_added {
            let mut models = composed.get("models").and_then(Value::as_array).cloned().unwrap_or_default();
            if !models.iter().any(|m| m.as_str() == Some(id.as_str())) {
                models.push(Value::from(id.as_str()));
                composed.insert("models", Value::Array(models));
            }
        }
    }
    composed
}
