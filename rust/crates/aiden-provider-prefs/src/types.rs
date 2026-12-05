//! Renderer-facing provider and model metadata (`renderer/shared/ipc-provider-contracts.ts`
//! `Provider`/`ProviderModelMetadata`, `ipc-chat-schedule-contracts.ts` `ModelInfo`). Fields
//! owned by other packages (artwork, custom model options, cost) stay opaque JSON.

use std::collections::BTreeMap;

use aiden_json::Value;
use serde::{Deserialize, Serialize};

/// `ProviderModelMetadata`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelMetadata {
    /// `CustomModelOptions` (opaque).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manually_added: Option<bool>,
    /// `lmstudio` | `ollama` | `provider`.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `llm` | `embedding` | `reranker` | `image` | `audio` | `video`.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub model_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    /// Distinct Aiden thinking choices supported by this native model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_levels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_can_disable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter_count: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

impl ProviderModelMetadata {
    /// Metadata from `source` with nothing else known.
    pub fn new(source: &str) -> Self {
        Self { source: source.to_owned(), ..Self::default() }
    }
}

/// `Provider` (a `StoredProvider` plus renderer-derived fields).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: String,
    /// `openai` | `anthropic`.
    pub kind: String,
    pub label: String,
    /// `ProviderArtwork` (opaque; never a filesystem path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artwork: Option<Value>,
    pub base_url: String,
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_metadata: Option<BTreeMap<String, ProviderModelMetadata>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_model_options: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    pub needs_key: bool,
    /// `local` | `hosted`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llama_cpp_classifier_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_preset: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_builtin: Option<bool>,
    pub has_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_logout: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector_key_sharing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_methods: Option<Value>,
}

impl Provider {
    /// The metadata reported for `model`.
    pub fn metadata(&self, model: &str) -> Option<&ProviderModelMetadata> {
        self.model_metadata.as_ref()?.get(model)
    }
}

/// `ModelInfo`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_capabilities: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_images: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<bool>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_weights: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter_count: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    /// `ModelCost` (display-only; never routes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_model_id: Option<String>,
    /// `models-dev` | `provider` | ... .
    pub metadata_source: String,
    pub matched: bool,
}

impl ModelInfo {
    /// A matched or unmatched row for `id` from `metadata_source`.
    pub fn new(id: &str, metadata_source: &str, matched: bool) -> Self {
        Self { id: id.to_owned(), metadata_source: metadata_source.to_owned(), matched, ..Self::default() }
    }
}
