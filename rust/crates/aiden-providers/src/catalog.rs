//! Port of `main/services/models-catalog-core.ts`: the bundled models.dev display catalog,
//! capability lookup, and request-time limits. Prices here are display-only and never route.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_provider_prefs::helpers::is_local_provider_deployment;
use aiden_provider_prefs::types::{ModelInfo, Provider, ProviderModelMetadata};
use regex::Regex;

mod rows;
mod working_limits;

pub use rows::ModelCatalog;
pub(crate) use rows::pack_row;
pub use working_limits::{
    CLAUDE_WORKING_CONTEXT_CAP, OPENAI_DEFAULT_WORKING_CONTEXT_CAP, OPENAI_SOL_TERRA_WORKING_CONTEXT_CAP,
    with_working_limits,
};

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

impl From<&Provider> for CatalogProvider {
    fn from(provider: &Provider) -> Self {
        Self {
            id: provider.id.clone(),
            kind: Some(provider.kind.clone()),
            base_url: provider.base_url.clone(),
            model_metadata: provider.model_metadata.clone(),
            deployment: provider.deployment.clone(),
        }
    }
}

/// `catalogProviderSlug`: Aiden provider id → shared Pi/models.dev provider id.
pub fn catalog_provider_slug(provider_id: &str) -> Option<&'static str> {
    Some(match provider_id {
        "openai" | "openai-codex" => "openai",
        "anthropic" => "anthropic",
        "azure" => "azure",
        "openrouter" => "openrouter",
        "amazon-bedrock" => "amazon-bedrock",
        "google-vertex" => "google-vertex",
        "github-copilot" => "github-copilot",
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
    /// `"text"`, then `"image"` and `"pdf"` where the model reads them.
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
    optional_limit(limit.and_then(|l| l.get("input")), &path("limit.input"))?;
    optional_limit(limit.and_then(|l| l.get("output")), &path("limit.output"))?;
    let tiers = match record(model.get("cost")).and_then(|cost| cost.get("tiers")) {
        None => return Ok(()),
        Some(Value::Array(tiers)) => tiers,
        Some(_) => return Err(format!("Bundled model catalog {} must be an array.", path("cost.tiers"))),
    };
    for (index, entry) in tiers.iter().enumerate() {
        validate_cost_tier(entry, &path(&format!("cost.tiers[{index}]")))?;
    }
    Ok(())
}

fn validate_cost_tier(entry: &Value, path: &str) -> Result<(), String> {
    if !entry.is_object() {
        return Err(format!("Bundled model catalog {path} must be an object."));
    }
    let tier = entry.get("tier");
    if !matches!(tier.and_then(|t| t.get("type")), Some(Value::String(kind)) if !kind.as_str().is_empty()) {
        return Err(format!("Bundled model catalog {path}.tier must have a non-empty type."));
    }
    // A tier always says from which size it applies.
    optional_limit(Some(tier.and_then(|t| t.get("size")).unwrap_or(&Value::Null)), &format!("{path}.tier.size"))?;
    for (source, _) in MODELS_DEV_COST_FIELDS {
        optional_limit(entry.get(source), &format!("{path}.{source}"))?;
    }
    Ok(())
}

/// `parseModelCatalog`: validate the static models.dev catalog.
pub fn parse_model_catalog(value: &Value) -> Result<ModelCatalog, String> {
    Ok(validated(value)?.clone().into())
}

fn validated(value: &Value) -> Result<&Object, String> {
    validated_with(value, validate_raw_model)
}

/// A list whose rows were checked by [`validate_packed_row`] and packed while it was read.
pub(crate) fn packed_model_catalog(value: Value) -> Result<ModelCatalog, String> {
    // What was not packed is no object, or an empty one, and says which model it is.
    validated_with(
        &value,
        |row, provider_id, model_id| {
            if rows::is_packed(row) { Ok(()) } else { validate_raw_model(row, provider_id, model_id) }
        },
    )?;
    let Value::Object(providers) = value else { return Ok(ModelCatalog::new()) };
    Ok(ModelCatalog::from_packed(providers))
}

/// Checks a row before it is packed, when its provider and id are not known yet.
pub(crate) fn validate_packed_row(row: &Value) -> Result<(), String> {
    validate_raw_model(row, "?", "?")
}

type ModelCheck = fn(&Value, &str, &str) -> Result<(), String>;

fn validated_with(value: &Value, check: ModelCheck) -> Result<&Object, String> {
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
            check(model, provider_id, model_id)?;
            count += 1;
            if count > MAX_MODELS_DEV_MODELS {
                return Err("Bundled model catalog contains too many models.".into());
            }
        }
    }
    if count == 0 {
        return Err("Bundled model catalog must contain at least one model.".into());
    }
    Ok(catalog)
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
        let loaded = load().and_then(|value| {
            validated(&value)?;
            Ok(value)
        });
        let catalog = match loaded {
            Ok(Value::Object(catalog)) => ModelCatalog::from(catalog),
            Ok(_) => ModelCatalog::new(),
            Err(error) => {
                // Diagnostics cannot turn a safe catalog fallback into a chat failure.
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_error(&error))).is_err() {
                    // The diagnostic itself failed; the fallback stands.
                }
                ModelCatalog::new()
            }
        };
        let catalog = Arc::new(catalog);
        *slot = Some(Arc::clone(&catalog));
        catalog
    }
}

fn slug_of(provider_id: &str) -> &'static str {
    catalog_provider_slug(provider_id).unwrap_or("")
}

fn find_raw_for_provider<'a>(catalog: &'a ModelCatalog, provider_id: &str, model_id: &str) -> Option<Cow<'a, Value>> {
    let listed = if catalog.contains_key(provider_id) { provider_id } else { slug_of(provider_id) };
    catalog.find_in(listed, model_id)
}

fn find_raw<'a>(catalog: &'a ModelCatalog, provider_id: &str, model_id: &str) -> Option<Cow<'a, Value>> {
    catalog.find_in(slug_of(provider_id), model_id).or_else(|| catalog.find_anywhere(model_id))
}

/// A row's `limit.context`, `limit.input` or `limit.output`.
fn limit_of(row: Option<&Value>, name: &str) -> Option<f64> {
    row?.get("limit")?.get(name)?.as_f64()
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value?.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

/// `MODELS_DEV_COST_FIELDS`: models.dev's names of the prices, and Aiden's.
const MODELS_DEV_COST_FIELDS: [(&str, &str); 4] =
    [("input", "input"), ("output", "output"), ("cache_read", "cacheRead"), ("cache_write", "cacheWrite")];

fn models_dev_cost(value: Option<&Value>) -> Option<Value> {
    let raw = value?.as_object()?;
    let mut cost = Object::new();
    for (source, target) in MODELS_DEV_COST_FIELDS {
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

fn matches(pattern: &LazyLock<Option<Regex>>, description: &str) -> bool {
    pattern.as_ref().is_some_and(|pattern| pattern.is_match(aiden_shared::js::trim(description)))
}

/// Whether a description says that the model only makes embeddings or ranks results.
pub(crate) fn is_non_chat_description(description: &str) -> bool {
    matches(&EMBEDDING_DESCRIPTION, description) || matches(&RERANKING_DESCRIPTION, description)
}

fn models_dev_info(catalog: &ModelCatalog, provider_id: &str, model_id: &str) -> ModelInfo {
    let Some(raw) = find_raw(catalog, provider_id, model_id) else {
        return ModelInfo::new(model_id, "fallback", false);
    };
    let modalities = raw.get("modalities");
    let inputs = strings(modalities.and_then(|m| m.get("input"))).unwrap_or_default();
    let outputs = strings(modalities.and_then(|m| m.get("output"))).unwrap_or_default();
    let family = raw.get("family").and_then(Value::as_str).map(|f| aiden_shared::js::trim(f).to_lowercase());
    let description = raw.get("description").and_then(Value::as_str).unwrap_or_default();
    let has = |list: &[String], x: &str| list.iter().any(|v| v == x);
    let media = (!outputs.is_empty() && !has(&outputs, "text"))
        .then(|| ["image", "video", "audio"].into_iter().find(|t| has(&outputs, t)))
        .flatten();
    let model_type = if family.as_deref() == Some("text-embedding") || matches(&EMBEDDING_DESCRIPTION, description) {
        Some("embedding")
    } else if matches(&RERANKING_DESCRIPTION, description) {
        Some("reranker")
    } else {
        media
    };
    let bool_of = |key: &str| raw.get(key).and_then(Value::as_bool);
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
        context_length: limit_of(Some(&raw), "context"),
        output_limit: limit_of(Some(&raw), "output"),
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

fn supports(input: Option<&[String]>, kind: &str) -> Option<bool> {
    input.map(|i| i.iter().any(|v| v == kind))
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
    let bundled = bundled.as_deref();
    let bundled_inputs = bundled.and_then(|b| strings(b.get("modalities").and_then(|m| m.get("input"))));
    let attachment = bundled.and_then(|b| b.get("attachment")).and_then(Value::as_bool);
    let bundled_vision = bundled.and_then(|_| {
        if attachment == Some(true) || supports(bundled_inputs.as_deref(), "image") == Some(true) {
            Some(true)
        } else if attachment == Some(false) || bundled_inputs.is_some() {
            Some(false)
        } else {
            None
        }
    });
    let exact_inputs = exact.and_then(|e| e.input.as_deref());
    let vision = supports(exact_inputs, "image").or(bundled_vision).unwrap_or(false);
    // A provider and Pi only know of text and images, so that they don't name PDF files says nothing.
    let pdf = supports(exact_inputs, "pdf") == Some(true) || supports(bundled_inputs.as_deref(), "pdf") == Some(true);
    let input = [("text", true), ("image", vision), ("pdf", pdf)];
    let fallback = conservative_runtime_limits();
    let exact_window = positive_integer(exact.and_then(|e| e.context_window));
    let bundled_window = positive_integer(limit_of(bundled, "context"));
    let bundled_input = positive_integer(limit_of(bundled, "input"));
    let bundled_most = [bundled_window, bundled_input].into_iter().flatten().reduce(f64::min);
    let context_window = exact_window.or(bundled_most).unwrap_or(fallback.context_window);
    let max_tokens = positive_integer(exact.and_then(|e| e.max_tokens))
        .or_else(|| positive_integer(limit_of(bundled, "output")))
        .unwrap_or(fallback.max_tokens);
    let input_capped = exact_window.is_none()
        && bundled_input.is_some_and(|input| bundled_window.is_none_or(|context| input < context));
    RuntimeModelLimits {
        context_window,
        max_tokens: if input_capped { max_tokens.min(context_window) } else { max_tokens },
        reasoning: exact
            .and_then(|e| e.reasoning)
            .or_else(|| bundled.and_then(|b| b.get("reasoning")).and_then(Value::as_bool))
            .unwrap_or(fallback.reasoning),
        input: input.into_iter().filter_map(|(kind, reads)| reads.then_some(kind)).collect(),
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
/// id cannot borrow another provider's catalog row. A known hosted provider's context is lowered to
/// what a chat should use of it.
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
    let capped = working_limits::cap(&mut limits, catalog, provider, model_id);
    let metadata = provider.metadata(model_id);
    if metadata.and_then(|own| override_value(own, "maxImages")).and_then(Value::as_f64) == Some(0.0) {
        limits.input.retain(|kind| *kind != "image");
    }
    if capped || metadata.is_some_and(|own| own.overrides.is_some()) {
        limits.max_tokens = limits.max_tokens.min(limits.context_window);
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
