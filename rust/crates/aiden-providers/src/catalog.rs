//! Port of `main/services/models-catalog-core.ts`: the bundled models.dev display catalog,
//! capability lookup, and request-time limits. Prices here are display-only and never route.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_provider_prefs::helpers::{is_local_provider_deployment, model_id_leaf};
use aiden_provider_prefs::types::{ModelInfo, ProviderModelMetadata};
use regex::Regex;

/// A parsed models.dev catalog (`Record<providerId, RawProvider>`), key order kept.
pub type ModelCatalog = Object;

/// Limits on a catalog document.
pub const MAX_MODELS_DEV_PROVIDERS: usize = 1_024;
/// Limits on a catalog document.
pub const MAX_MODELS_DEV_MODELS: usize = 100_000;
/// Limits on a catalog document.
pub const MAX_MODELS_DEV_ID_LENGTH: usize = 512;
/// Limits on a catalog document.
pub const MAX_MODELS_DEV_NUMERIC_VALUE: f64 = 1_000_000_000.0;
const MAX_MODELS_DEV_CANONICAL_ID_LENGTH: usize = 256;

/// `ModelCatalogProvider` / `RuntimeCatalogProvider`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatalogProvider {
    /// Provider id.
    pub id: String,
    /// `openai` | `anthropic`, when known.
    pub kind: Option<String>,
    /// Base URL.
    pub base_url: String,
    /// Connection-reported metadata.
    pub model_metadata: Option<BTreeMap<String, ProviderModelMetadata>>,
    /// `local` | `hosted`.
    pub deployment: Option<String>,
}

impl CatalogProvider {
    /// A provider with only an id and base URL.
    pub fn new(id: &str, base_url: &str) -> Self {
        Self { id: id.into(), base_url: base_url.into(), ..Self::default() }
    }
    fn metadata(&self, model_id: &str) -> Option<&ProviderModelMetadata> {
        self.model_metadata.as_ref()?.get(model_id)
    }
}

/// `catalogProviderSlug`: Aiden provider id → shared Pi/models.dev provider id.
pub fn catalog_provider_slug(provider_id: &str) -> Option<&'static str> {
    Some(match provider_id {
        "openai" | "openai-codex" => "openai",
        "anthropic" => "anthropic",
        "gemini" | "google" => "google",
        "deepseek" => "deepseek",
        "moonshot" | "moonshotai" => "moonshotai",
        "xai" => "xai",
        "mistral" => "mistral",
        "minimax" => "minimax",
        "zai" => "zai",
        "nvidia" => "nvidia",
        _ => return None,
    })
}

/// `RuntimeModelMetadata`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuntimeModelMetadata {
    /// Context window.
    pub context_window: Option<f64>,
    /// Output limit.
    pub max_tokens: Option<f64>,
    /// Reasoning.
    pub reasoning: Option<bool>,
    /// Input modalities.
    pub input: Option<Vec<String>>,
    /// Per-level sampling.
    pub sampling_params_by_thinking_level: Option<Value>,
    /// Pi's level map.
    pub thinking_level_map: Option<Value>,
    /// Anthropic adaptive thinking.
    pub force_adaptive_thinking: Option<bool>,
}

/// `RuntimeModelLimits`.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeModelLimits {
    /// Context window.
    pub context_window: f64,
    /// Output limit.
    pub max_tokens: f64,
    /// Reasoning.
    pub reasoning: bool,
    /// `["text"]` or `["text", "image"]`.
    pub input: Vec<&'static str>,
    /// Per-level sampling.
    pub sampling_params_by_thinking_level: Option<Value>,
    /// Pi's level map.
    pub thinking_level_map: Option<Value>,
    /// Anthropic adaptive thinking.
    pub force_adaptive_thinking: Option<bool>,
}

/// `CONSERVATIVE_RUNTIME_LIMITS`.
pub fn conservative_runtime_limits() -> RuntimeModelLimits {
    RuntimeModelLimits {
        context_window: 128_000.0,
        max_tokens: 8_192.0,
        reasoning: false,
        input: vec!["text"],
        sampling_params_by_thinking_level: None,
        thinking_level_map: None,
        force_adaptive_thinking: None,
    }
}

fn record(value: Option<&Value>) -> Option<&Object> {
    value.and_then(Value::as_object)
}

fn optional_string(value: Option<&Value>, field: &str) -> Result<(), String> {
    match value {
        None | Some(Value::String(_)) => Ok(()),
        Some(_) => Err(format!("Bundled model catalog {field} must be a string when present.")),
    }
}

fn optional_bool(value: Option<&Value>, field: &str) -> Result<(), String> {
    match value {
        None | Some(Value::Bool(_)) => Ok(()),
        Some(_) => Err(format!("Bundled model catalog {field} must be a boolean when present.")),
    }
}

fn optional_string_array(value: Option<&Value>, field: &str) -> Result<(), String> {
    match value {
        None => Ok(()),
        Some(Value::Array(a)) if a.iter().all(|v| matches!(v, Value::String(_))) => Ok(()),
        Some(_) => Err(format!("Bundled model catalog {field} must be a string array when present.")),
    }
}

fn optional_limit(value: Option<&Value>, field: &str) -> Result<(), String> {
    match value {
        None => Ok(()),
        Some(Value::Number(n)) if n.is_finite() && *n >= 0.0 && *n <= MAX_MODELS_DEV_NUMERIC_VALUE => Ok(()),
        Some(_) => Err(format!("Bundled model catalog {field} must be a non-negative number when present.")),
    }
}

fn validate_raw_model(value: &Value, provider_id: &str, model_id: &str) -> Result<(), String> {
    let Some(model) = value.as_object() else {
        return Err(format!("Bundled model catalog provider {provider_id} has an invalid model {model_id}."));
    };
    if !matches!(model.get("name"), Some(Value::String(s)) if !s.as_str().is_empty()) {
        return Err(format!("Bundled model catalog model {provider_id}/{model_id} must have a name."));
    }
    let path = |field: &str| format!("{provider_id}/{model_id}.{field}");
    for field in ["id", "description", "family", "knowledge", "release_date", "last_updated"] {
        optional_string(model.get(field), &path(field))?;
    }
    for field in ["attachment", "reasoning", "tool_call", "open_weights"] {
        optional_bool(model.get(field), &path(field))?;
    }
    let modalities = match model.get("modalities") {
        None => None,
        Some(Value::Object(m)) => Some(m),
        Some(_) => return Err(format!("Bundled model catalog {provider_id}/{model_id}.modalities must be an object.")),
    };
    optional_string_array(modalities.and_then(|m| m.get("input")), &path("modalities.input"))?;
    optional_string_array(modalities.and_then(|m| m.get("output")), &path("modalities.output"))?;
    let limit = match model.get("limit") {
        None => None,
        Some(Value::Object(l)) => Some(l),
        Some(_) => return Err(format!("Bundled model catalog {provider_id}/{model_id}.limit must be an object.")),
    };
    optional_limit(limit.and_then(|l| l.get("context")), &path("limit.context"))?;
    optional_limit(limit.and_then(|l| l.get("output")), &path("limit.output"))?;
    Ok(())
}

/// `parseModelCatalog`: validate the static models.dev catalog.
pub fn parse_model_catalog(value: &Value) -> Result<ModelCatalog, String> {
    let Some(catalog) = value.as_object() else { return Err("Bundled model catalog must be an object.".into()) };
    if catalog.len() > MAX_MODELS_DEV_PROVIDERS {
        return Err("Bundled model catalog contains too many providers.".into());
    }
    let mut count = 0usize;
    for (provider_id, provider) in catalog.iter() {
        let length = provider_id.encode_utf16().count();
        if length == 0 || length > MAX_MODELS_DEV_ID_LENGTH {
            return Err("Bundled model catalog contains an invalid provider identity.".into());
        }
        let Some(models) = record(provider.get("models")).filter(|_| provider.is_object()) else {
            return Err(format!("Bundled model catalog provider {provider_id} must contain models."));
        };
        for (model_id, model) in models.iter() {
            let length = model_id.encode_utf16().count();
            if length == 0 || length > MAX_MODELS_DEV_ID_LENGTH {
                return Err(format!("Bundled model catalog provider {provider_id} contains an invalid model id."));
            }
            validate_raw_model(model, provider_id, model_id)?;
            count += 1;
            if count > MAX_MODELS_DEV_MODELS {
                return Err("Bundled model catalog contains too many models.".into());
            }
        }
    }
    if count == 0 {
        return Err("Bundled model catalog must contain at least one model.".into());
    }
    Ok(catalog.clone())
}

/// `createModelCatalogLoader`: one shared load; a failure reports once and yields `{}`.
pub fn model_catalog_loader(
    load: impl Fn() -> Result<Value, String> + Send + Sync + 'static,
    on_error: impl Fn(&str) + Send + Sync + 'static,
) -> impl Fn() -> Arc<ModelCatalog> + Send + Sync {
    let snapshot: Mutex<Option<Arc<ModelCatalog>>> = Mutex::new(None);
    move || {
        let mut slot = snapshot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(catalog) = slot.as_ref() {
            return Arc::clone(catalog);
        }
        let catalog = match load().and_then(|v| parse_model_catalog(&v)) {
            Ok(catalog) => catalog,
            Err(error) => {
                // Diagnostics cannot turn a safe catalog fallback into a chat failure.
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_error(&error))).is_err() {
                    // The diagnostic itself failed; the fallback stands.
                }
                Object::new()
            }
        };
        let catalog = Arc::new(catalog);
        *slot = Some(Arc::clone(&catalog));
        catalog
    }
}

fn models_of(provider: Option<&Value>) -> Vec<(&str, &Value)> {
    record(provider.and_then(|p| p.get("models")))
        .into_iter()
        .flat_map(|m| m.iter().map(|(k, v)| (k.as_str(), v)))
        .collect()
}

/// An exact (case-insensitive) id match wins over a leaf match; first occurrence wins.
fn lookup<'a>(rows: Vec<(&'a str, &'a Value)>, model_id: &str) -> Option<&'a Value> {
    let exact = model_id.to_lowercase();
    let leaf = model_id_leaf(model_id);
    rows.iter()
        .find(|(k, _)| k.to_lowercase() == exact)
        .or_else(|| rows.iter().find(|(k, _)| model_id_leaf(k) == leaf))
        .map(|(_, v)| *v)
}

fn find_raw_in_provider<'a>(provider: Option<&'a Value>, model_id: &str) -> Option<&'a Value> {
    provider.and_then(|p| lookup(models_of(Some(p)), model_id))
}

fn slug_provider<'a>(catalog: &'a ModelCatalog, provider_id: &str) -> Option<&'a Value> {
    catalog.get(catalog_provider_slug(provider_id).unwrap_or(""))
}

fn find_raw_for_provider<'a>(catalog: &'a ModelCatalog, provider_id: &str, model_id: &str) -> Option<&'a Value> {
    find_raw_in_provider(catalog.get(provider_id).or_else(|| slug_provider(catalog, provider_id)), model_id)
}

fn find_raw<'a>(catalog: &'a ModelCatalog, provider_id: &str, model_id: &str) -> Option<&'a Value> {
    find_raw_in_provider(slug_provider(catalog, provider_id), model_id)
        .or_else(|| lookup(catalog.values().flat_map(|p| models_of(Some(p))).collect(), model_id))
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value?.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn models_dev_cost(value: Option<&Value>) -> Option<Value> {
    let raw = value?.as_object()?;
    let mut cost = Object::new();
    for (source, target) in
        [("input", "input"), ("output", "output"), ("cache_read", "cacheRead"), ("cache_write", "cacheWrite")]
    {
        if let Some(Value::Number(price)) = raw.get(source)
            && price.is_finite()
            && *price >= 0.0
        {
            cost.insert(target, Value::Number(*price));
        }
    }
    (!cost.is_empty()).then_some(Value::Object(cost))
}

static EMBEDDING_DESCRIPTION: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^embedding model(?-u:\b)").ok());
static RERANKING_DESCRIPTION: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^reranking model(?-u:\b)").ok());

fn models_dev_info(catalog: &ModelCatalog, provider_id: &str, model_id: &str) -> ModelInfo {
    let Some(raw) = find_raw(catalog, provider_id, model_id) else {
        return ModelInfo::new(model_id, "fallback", false);
    };
    let modalities = raw.get("modalities");
    let inputs = strings(modalities.and_then(|m| m.get("input"))).unwrap_or_default();
    let outputs = strings(modalities.and_then(|m| m.get("output"))).unwrap_or_default();
    let family = raw.get("family").and_then(Value::as_str).map(|f| aiden_shared::js::trim(f).to_lowercase());
    let description = raw.get("description").and_then(Value::as_str).map_or("", aiden_shared::js::trim);
    let has = |list: &[String], x: &str| list.iter().any(|v| v == x);
    let media = (!outputs.is_empty() && !has(&outputs, "text"))
        .then(|| ["image", "video", "audio"].into_iter().find(|t| has(&outputs, t)))
        .flatten();
    let matches = |re: &LazyLock<Option<Regex>>| re.as_ref().is_some_and(|r| r.is_match(description));
    let model_type = if family.as_deref() == Some("text-embedding") || matches(&EMBEDDING_DESCRIPTION) {
        Some("embedding")
    } else if matches(&RERANKING_DESCRIPTION) {
        Some("reranker")
    } else {
        media
    };
    let bool_of = |key: &str| raw.get(key).and_then(Value::as_bool);
    let limit = raw.get("limit");
    let number = |key: &str| limit.and_then(|l| l.get(key)).and_then(Value::as_f64);
    let canonical = raw
        .get("canonical_model_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.encode_utf16().count() <= MAX_MODELS_DEV_CANONICAL_ID_LENGTH);
    ModelInfo {
        id: model_id.into(),
        name: raw.get("name").and_then(Value::as_str).map(str::to_owned),
        vision: match bool_of("attachment") {
            Some(attachment) => Some(attachment || has(&inputs, "image")),
            None if !inputs.is_empty() => Some(has(&inputs, "image")),
            None => None,
        },
        tool_call: bool_of("tool_call"),
        reasoning: bool_of("reasoning"),
        open_weights: bool_of("open_weights"),
        model_type: model_type.map(str::to_owned),
        context_length: number("context"),
        output_limit: number("output"),
        input_modalities: (!inputs.is_empty()).then_some(inputs),
        knowledge: raw.get("knowledge").and_then(Value::as_str).map(str::to_owned),
        release_date: raw.get("release_date").and_then(Value::as_str).map(str::to_owned),
        cost: models_dev_cost(raw.get("cost")),
        canonical_model_id: canonical.map(str::to_owned),
        metadata_source: "models-dev".into(),
        matched: true,
        ..ModelInfo::default()
    }
}

/// `lookupCatalogModelInfo`: models.dev-only capability lookup.
pub fn lookup_catalog_model_info(catalog: &ModelCatalog, provider_id: &str, model_id: &str) -> ModelInfo {
    models_dev_info(catalog, provider_id, model_id)
}

fn positive_integer(value: Option<f64>) -> Option<f64> {
    let value = value.filter(|v| v.is_finite() && *v > 0.0)?.floor();
    (value > 0.0).then_some(value)
}

fn supports_image(input: Option<&[String]>) -> Option<bool> {
    input.map(|i| i.iter().any(|v| v == "image"))
}

/// `resolveRuntimeLimits`: exact Pi metadata, then the provider's bundled row, then the
/// conservative fallback, field by field.
pub fn resolve_runtime_limits(
    catalog: &ModelCatalog,
    provider_id: &str,
    model_id: &str,
    exact: Option<&RuntimeModelMetadata>,
) -> RuntimeModelLimits {
    let bundled = find_raw_for_provider(catalog, provider_id, model_id);
    let bundled_inputs = bundled.and_then(|b| strings(b.get("modalities").and_then(|m| m.get("input"))));
    let attachment = bundled.and_then(|b| b.get("attachment")).and_then(Value::as_bool);
    let bundled_vision = bundled.and_then(|_| {
        if attachment == Some(true) || supports_image(bundled_inputs.as_deref()) == Some(true) {
            Some(true)
        } else if attachment == Some(false) || bundled_inputs.is_some() {
            Some(false)
        } else {
            None
        }
    });
    let vision = supports_image(exact.and_then(|e| e.input.as_deref())).or(bundled_vision).unwrap_or(false);
    let limit = |key: &str| bundled.and_then(|b| b.get("limit")).and_then(|l| l.get(key)).and_then(Value::as_f64);
    let fallback = conservative_runtime_limits();
    RuntimeModelLimits {
        context_window: positive_integer(exact.and_then(|e| e.context_window))
            .or_else(|| positive_integer(limit("context")))
            .unwrap_or(fallback.context_window),
        max_tokens: positive_integer(exact.and_then(|e| e.max_tokens))
            .or_else(|| positive_integer(limit("output")))
            .unwrap_or(fallback.max_tokens),
        reasoning: exact
            .and_then(|e| e.reasoning)
            .or_else(|| bundled.and_then(|b| b.get("reasoning")).and_then(Value::as_bool))
            .unwrap_or(fallback.reasoning),
        input: if vision { vec!["text", "image"] } else { vec!["text"] },
        sampling_params_by_thinking_level: exact.and_then(|e| e.sampling_params_by_thinking_level.clone()),
        thinking_level_map: exact.and_then(|e| e.thinking_level_map.clone()),
        force_adaptive_thinking: exact.and_then(|e| e.force_adaptive_thinking),
    }
}

fn override_value<'a>(metadata: &'a ProviderModelMetadata, key: &str) -> Option<&'a Value> {
    metadata.overrides.as_ref()?.get(key).filter(|v| !v.is_null())
}

fn discovered_runtime_metadata(provider: &CatalogProvider, model_id: &str) -> Option<RuntimeModelMetadata> {
    let metadata = provider.metadata(model_id)?;
    let vision = override_value(metadata, "vision").and_then(Value::as_bool).or(metadata.vision);
    Some(RuntimeModelMetadata {
        context_window: override_value(metadata, "contextLength").and_then(Value::as_f64).or(metadata.context_length),
        max_tokens: override_value(metadata, "outputLimit").and_then(Value::as_f64),
        sampling_params_by_thinking_level: override_value(metadata, "samplingParamsByThinkingLevel").cloned(),
        reasoning: override_value(metadata, "reasoning").and_then(Value::as_bool).or(metadata.reasoning),
        input: vision.map(|v| if v { vec!["text".into(), "image".into()] } else { vec!["text".into()] }),
        ..RuntimeModelMetadata::default()
    })
}

fn merge_runtime_metadata(
    primary: Option<RuntimeModelMetadata>,
    fallback: Option<&RuntimeModelMetadata>,
) -> Option<RuntimeModelMetadata> {
    let Some(primary) = primary else { return fallback.cloned() };
    let Some(fallback) = fallback else { return Some(primary) };
    Some(RuntimeModelMetadata {
        context_window: primary.context_window.or(fallback.context_window),
        max_tokens: primary.max_tokens.or(fallback.max_tokens),
        reasoning: primary.reasoning.or(fallback.reasoning),
        input: primary.input.or_else(|| fallback.input.clone()),
        sampling_params_by_thinking_level: primary
            .sampling_params_by_thinking_level
            .or_else(|| fallback.sampling_params_by_thinking_level.clone()),
        thinking_level_map: primary.thinking_level_map.or_else(|| fallback.thinking_level_map.clone()),
        force_adaptive_thinking: primary.force_adaptive_thinking.or(fallback.force_adaptive_thinking),
    })
}

/// `resolveProviderRuntimeLimits`: Pi's composition semantics. Built-in metadata survives a
/// proxy base URL; connection-discovered fields act as per-model overrides; an unrelated custom
/// id cannot borrow another provider's catalog row.
pub fn resolve_provider_runtime_limits(
    catalog: &ModelCatalog,
    provider: &CatalogProvider,
    model_id: &str,
    pi_exact: Option<&RuntimeModelMetadata>,
) -> RuntimeModelLimits {
    let slug = catalog_provider_slug(&provider.id);
    let discovered = discovered_runtime_metadata(provider, model_id);
    let exact = if slug.is_some() { merge_runtime_metadata(discovered, pi_exact) } else { discovered };
    let mut limits =
        resolve_runtime_limits(catalog, if slug.is_some() { &provider.id } else { "" }, model_id, exact.as_ref());
    if let Some(metadata) = provider.metadata(model_id) {
        if override_value(metadata, "maxImages").and_then(Value::as_f64) == Some(0.0) {
            limits.input = vec!["text"];
        }
        if metadata.overrides.is_some() {
            limits.max_tokens = limits.max_tokens.min(limits.context_window);
        }
    }
    limits
}

fn local_info(model_id: &str, metadata: &ProviderModelMetadata, fallback: ModelInfo) -> ModelInfo {
    let input_modalities = match metadata.vision {
        Some(true) => Some(vec!["text".into(), "image".into()]),
        Some(false) => Some(vec!["text".into()]),
        None => fallback.input_modalities.clone(),
    };
    let non_llm = |t: &Option<String>| t.as_deref().is_some_and(|t| t != "llm");
    let model_type = if non_llm(&metadata.model_type) {
        metadata.model_type.clone()
    } else if non_llm(&fallback.model_type) {
        fallback.model_type.clone()
    } else {
        metadata.model_type.clone().or_else(|| fallback.model_type.clone())
    };
    ModelInfo {
        id: model_id.into(),
        name: metadata.name.clone().or_else(|| fallback.name.clone()),
        vision: metadata.vision.or(fallback.vision),
        tool_call: metadata.tool_call.or(fallback.tool_call),
        reasoning: metadata.reasoning.or(fallback.reasoning),
        model_type,
        parameter_count: metadata.parameter_count.clone(),
        format: metadata.format.clone(),
        context_length: metadata.context_length.or(fallback.context_length),
        input_modalities,
        metadata_source: "local".into(),
        matched: true,
        ..fallback
    }
}

/// `resolveModelInfo`: local metadata wins for local providers; hosted models use models.dev.
pub fn resolve_model_info(catalog: &ModelCatalog, provider: &CatalogProvider, model_id: &str) -> ModelInfo {
    let info = models_dev_info(catalog, &provider.id, model_id);
    if is_local_provider_deployment(provider.deployment.as_deref(), Some(&provider.base_url))
        && let Some(metadata) = provider.metadata(model_id)
    {
        return local_info(model_id, metadata, info);
    }
    info
}
