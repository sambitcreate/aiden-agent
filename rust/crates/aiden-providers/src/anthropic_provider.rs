//! Port of `main/services/anthropic-provider.ts`: the Anthropic preset's defaults, pinned Claude
//! thinking capabilities, and exact effort selections.

use aiden_json::Value;
use aiden_pi_ai::catalog::{pinned_model, pinned_models};
use aiden_provider_prefs::thinking::{ANTHROPIC, ThinkingModel};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};

use crate::google_provider::LastSelection;
use crate::thinking_selection::{ThinkingSelection, parse_thinking_selection, thinking_model};

/// `ANTHROPIC_PROVIDER_ID`.
pub const ANTHROPIC_PROVIDER_ID: &str = "anthropic";
/// `ANTHROPIC_DEFAULT_MODELS`.
pub const ANTHROPIC_DEFAULT_MODELS: [&str; 3] = ["claude-sonnet-5", "claude-opus-4-8", "claude-haiku-4-5"];
/// `ANTHROPIC_DEFAULT_MODEL`.
pub const ANTHROPIC_DEFAULT_MODEL: &str = ANTHROPIC_DEFAULT_MODELS[0];
const LEGACY_DEFAULT_MODELS: [&str; 3] =
    ["claude-sonnet-4-20250514", "claude-3-7-sonnet-latest", "claude-3-5-haiku-latest"];

/// `enrichAnthropicProviders`: add pinned Pi thinking capabilities without replacing discovered
/// display metadata.
pub fn enrich_anthropic_providers(mut providers: Vec<Provider>) -> Vec<Provider> {
    let pinned = pinned_models(ANTHROPIC_PROVIDER_ID);
    for provider in providers.iter_mut().filter(|provider| provider.id == ANTHROPIC_PROVIDER_ID) {
        let metadata = provider.model_metadata.get_or_insert_default();
        for model in pinned.iter().filter(|model| provider.models.contains(&model.id)) {
            let capabilities = thinking_model(model);
            let entry = metadata.entry(model.id.clone()).or_insert_with(|| ProviderModelMetadata::new("provider"));
            entry.reasoning = Some(model.reasoning);
            entry.thinking_levels =
                Some(ANTHROPIC.levels_for_model(&capabilities).into_iter().map(str::to_owned).collect());
            entry.thinking_can_disable = Some(ANTHROPIC.can_disable(&capabilities));
        }
    }
    providers
}

/// `parseAnthropicThinkingSelection(modelId, level)` over Pi's pinned models.
pub fn parse_anthropic_thinking_selection(model_id: &Value, level: &Value) -> Result<ThinkingSelection, String> {
    parse_anthropic_thinking_selection_with(model_id, level, &|id| {
        pinned_model(ANTHROPIC_PROVIDER_ID, id).map(|model| thinking_model(&model))
    })
}

/// `parseAnthropicThinkingSelection(modelId, level, resolveModel)`.
pub fn parse_anthropic_thinking_selection_with(
    model_id: &Value,
    level: &Value,
    resolve: &dyn Fn(&str) -> Option<ThinkingModel>,
) -> Result<ThinkingSelection, String> {
    parse_thinking_selection(&ANTHROPIC, model_id, level, resolve)
}

/// `migrateLegacyAnthropicPreset`: refresh only Aiden's untouched legacy preset; a user's own
/// model list is kept.
pub fn migrate_legacy_anthropic_preset(providers: &mut [Provider], settings: &mut LastSelection) -> bool {
    let Some(provider) = providers.iter_mut().find(|provider| provider.id == ANTHROPIC_PROVIDER_ID) else {
        return false;
    };
    if provider.is_preset != Some(true) || provider.models != LEGACY_DEFAULT_MODELS {
        return false;
    }
    provider.models = ANTHROPIC_DEFAULT_MODELS.iter().map(|id| (*id).to_owned()).collect();
    provider.default_model = Some(ANTHROPIC_DEFAULT_MODEL.to_owned());
    provider.model_metadata = None;
    if settings.provider_id.as_deref() == Some(ANTHROPIC_PROVIDER_ID) {
        settings.model = Some(ANTHROPIC_DEFAULT_MODEL.to_owned());
    }
    true
}
