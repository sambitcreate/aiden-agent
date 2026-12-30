//! Port of `main/services/provider-model-info-core.ts`: model info for the app, with Pi's pinned
//! Codex capabilities kept authoritative and models.dev data display-only.

use aiden_json::{Object, Value};
use aiden_provider_prefs::types::{ModelInfo, ProviderModelMetadata};
use indexmap::IndexMap;

use crate::catalog::{CatalogProvider, catalog_provider_slug};
use crate::provider_list::{OPENAI_CODEX_BASE_URL, OPENAI_CODEX_PROVIDER_ID};

/// `ModelCatalogReader`.
pub trait ModelCatalogReader: Send + Sync {
    /// One model.
    fn info(&self, provider: &CatalogProvider, model_id: &str) -> ModelInfo;
    /// Many models; a missing id reads as unmatched.
    fn info_many(&self, provider: &CatalogProvider, model_ids: &[String]) -> IndexMap<String, ModelInfo>;
}

/// `ProviderModelInfoDependencies`.
/// A stored provider by id.
pub type LegacyProviderLookup = Box<dyn Fn(&str) -> Result<CatalogProvider, String> + Send + Sync>;
/// Pi's pinned Codex model info.
pub type CodexModelInfoLookup = Box<dyn Fn(&str) -> Option<ModelInfo> + Send + Sync>;

pub struct ProviderModelInfoDependencies {
    /// The display catalog.
    pub models_catalog: Box<dyn ModelCatalogReader>,
    /// A stored provider by id.
    pub legacy_provider: LegacyProviderLookup,
    /// Pi's pinned Codex model info.
    pub codex_model_info: CodexModelInfoLookup,
}

impl std::fmt::Debug for ProviderModelInfoDependencies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderModelInfoDependencies").finish_non_exhaustive()
    }
}

fn modalities(vision: bool) -> Vec<String> {
    if vision { vec!["text".into(), "image".into()] } else { vec!["text".into()] }
}

fn provider_info(model_id: &str, metadata: Option<&ProviderModelMetadata>) -> Option<ModelInfo> {
    let metadata = metadata?;
    Some(ModelInfo {
        id: model_id.into(),
        name: metadata.name.clone(),
        vision: Some(metadata.vision.unwrap_or(false)),
        tool_call: Some(metadata.tool_call.unwrap_or(false)),
        reasoning: Some(metadata.reasoning.unwrap_or(false)),
        open_weights: Some(false),
        model_type: metadata.model_type.clone(),
        parameter_count: metadata.parameter_count.clone(),
        format: metadata.format.clone(),
        context_length: metadata.context_length,
        input_modalities: Some(modalities(metadata.vision == Some(true))),
        metadata_source: "provider".into(),
        matched: true,
        ..ModelInfo::default()
    })
}

fn to_object(info: &ModelInfo) -> Object {
    match aiden_json::to_value(info) {
        Ok(Value::Object(o)) => o,
        _ => Object::new(),
    }
}

fn put(o: &mut Object, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        o.insert(key, value);
    }
}

fn with_provider_fallback(
    model_id: &str,
    catalog: ModelInfo,
    metadata: Option<&ProviderModelMetadata>,
    provider_id: &str,
) -> ModelInfo {
    let substitute = if catalog.matched { None } else { provider_info(model_id, metadata) };
    let catalog_info = substitute.unwrap_or(catalog);
    // A model name in a public catalog is not evidence about a private server.
    let info = if catalog_provider_slug(provider_id).is_some() {
        catalog_info
    } else {
        let vision = metadata.and_then(|m| m.vision).unwrap_or(false);
        ModelInfo {
            vision: Some(vision),
            reasoning: Some(metadata.and_then(|m| m.reasoning).unwrap_or(false)),
            input_modalities: Some(modalities(metadata.and_then(|m| m.vision) == Some(true))),
            ..catalog_info
        }
    };
    let Some(Value::Object(overrides)) = metadata.and_then(|m| m.overrides.as_ref()) else { return info };
    let vision = if overrides.get("maxImages").and_then(Value::as_f64) == Some(0.0) {
        false
    } else {
        overrides.get("vision").and_then(Value::as_bool).or(info.vision).unwrap_or(false)
    };
    let mut list: Vec<String> = info.input_modalities.clone().unwrap_or_else(|| vec!["text".into()]);
    let mut set = |item: &str, on: bool| {
        if on && !list.iter().any(|m| m == item) {
            list.push(item.into());
        } else if !on {
            list.retain(|m| m != item);
        }
    };
    set("image", vision);
    match overrides.get("video") {
        Some(Value::Bool(true)) => set("video", true),
        Some(Value::Bool(false)) => set("video", false),
        _ => {}
    }
    let mut detected = Object::new();
    put(&mut detected, "vision", info.vision.map(Value::Bool));
    put(&mut detected, "reasoning", info.reasoning.map(Value::Bool));
    put(&mut detected, "toolCall", info.tool_call.map(Value::Bool));
    put(&mut detected, "openWeights", info.open_weights.map(Value::Bool));
    put(&mut detected, "contextLength", info.context_length.map(Value::Number));
    put(&mut detected, "outputLimit", info.output_limit.map(Value::Number));
    put(&mut detected, "video", info.input_modalities.as_ref().map(|m| Value::Bool(m.iter().any(|x| x == "video"))));
    let mut merged = to_object(&info);
    for (key, value) in overrides.iter() {
        merged.insert(key.as_str(), value.clone());
    }
    merged.insert("detectedCapabilities", Value::Object(detected));
    merged.insert("vision", Value::Bool(vision));
    merged.insert("inputModalities", Value::Array(list.into_iter().map(Value::from).collect()));
    merged.insert("metadataSource", Value::from("provider"));
    merged.insert("matched", Value::Bool(true));
    aiden_json::from_value(Value::Object(merged)).unwrap_or(info)
}

fn codex_catalog_provider() -> CatalogProvider {
    CatalogProvider::new(OPENAI_CODEX_PROVIDER_ID, OPENAI_CODEX_BASE_URL)
}

/// The unmatched fallback row.
pub fn unmatched(model_id: &str) -> ModelInfo {
    ModelInfo {
        vision: Some(false),
        tool_call: Some(false),
        reasoning: Some(false),
        open_weights: Some(false),
        ..ModelInfo::new(model_id, "fallback", false)
    }
}

/// `mergeCodexModelInfo`: Pi's capabilities stay; models.dev adds display-only cost and id.
pub fn merge_codex_model_info(model_id: &str, pinned: Option<ModelInfo>, catalog: &ModelInfo) -> ModelInfo {
    let Some(pinned) = pinned else { return unmatched(model_id) };
    if catalog.cost.is_none() && catalog.canonical_model_id.is_none() {
        return pinned;
    }
    ModelInfo {
        cost: catalog.cost.clone().or(pinned.cost.clone()),
        canonical_model_id: catalog.canonical_model_id.clone().or(pinned.canonical_model_id.clone()),
        matched: true,
        ..pinned
    }
}

/// The provider whose rows of the public list describe `provider`'s models.
pub fn listed_as(provider: CatalogProvider) -> CatalogProvider {
    if provider.id == OPENAI_CODEX_PROVIDER_ID { codex_catalog_provider() } else { provider }
}

/// What the app shows of one model: its row of the public list, corrected by what the connection and
/// the person say (`withProviderFallback`), or by Pi's record of a ChatGPT model
/// (`mergeCodexModelInfo`).
pub fn shown_model_info(
    provider_id: &str,
    metadata: Option<&ProviderModelMetadata>,
    model_id: &str,
    listed: Option<ModelInfo>,
    codex_model_info: &dyn Fn(&str) -> Option<ModelInfo>,
) -> ModelInfo {
    let listed = listed.unwrap_or_else(|| unmatched(model_id));
    if provider_id == OPENAI_CODEX_PROVIDER_ID {
        merge_codex_model_info(model_id, codex_model_info(model_id), &listed)
    } else {
        with_provider_fallback(model_id, listed, metadata, provider_id)
    }
}

/// `createProviderModelInfo`.
#[derive(Debug)]
pub struct ProviderModelInfo(ProviderModelInfoDependencies);

impl ProviderModelInfo {
    /// Over `dependencies`.
    pub fn new(dependencies: ProviderModelInfoDependencies) -> Self {
        Self(dependencies)
    }

    fn provider(&self, provider_id: &str) -> Result<CatalogProvider, String> {
        if provider_id == OPENAI_CODEX_PROVIDER_ID {
            Ok(codex_catalog_provider())
        } else {
            (self.0.legacy_provider)(provider_id)
        }
    }

    fn shown(&self, provider: &CatalogProvider, model_id: &str, listed: Option<ModelInfo>) -> ModelInfo {
        let metadata = provider.model_metadata.as_ref().and_then(|all| all.get(model_id));
        shown_model_info(&provider.id, metadata, model_id, listed, &self.0.codex_model_info)
    }

    /// One model.
    pub fn info(&self, provider_id: &str, model_id: &str) -> Result<ModelInfo, String> {
        let provider = self.provider(provider_id)?;
        let listed = self.0.models_catalog.info(&provider, model_id);
        Ok(self.shown(&provider, model_id, Some(listed)))
    }

    /// Many models, in request order.
    pub fn info_many(&self, provider_id: &str, model_ids: &[String]) -> Result<IndexMap<String, ModelInfo>, String> {
        let provider = self.provider(provider_id)?;
        let mut listed = self.0.models_catalog.info_many(&provider, model_ids);
        Ok(model_ids.iter().map(|id| (id.clone(), self.shown(&provider, id, listed.shift_remove(id)))).collect())
    }
}
