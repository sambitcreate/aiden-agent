//! `main/services/pi-model-metadata.ts`: project Pi's executable model contract into renderer and
//! remote-client metadata.

use aiden_pi_ai::types::Model;
use aiden_provider_prefs::thinking::{ANTHROPIC, CODEX, GOOGLE, ThinkingModel};
use aiden_provider_prefs::types::ProviderModelMetadata;

use crate::generation_runtime::pi_thinking_levels_for_model;

/// `ProviderModelMetadata` as `piModelMetadataFor` builds it.
#[derive(Debug, Clone, PartialEq)]
pub struct PiModelMetadata {
    /// `source`.
    pub source: &'static str,
    /// `name`.
    pub name: String,
    /// `type`.
    pub model_type: &'static str,
    /// `vision`.
    pub vision: bool,
    /// `reasoning`.
    pub reasoning: bool,
    /// `thinkingLevels`.
    pub thinking_levels: Option<Vec<&'static str>>,
    /// `thinkingCanDisable`.
    pub thinking_can_disable: Option<bool>,
    /// `contextLength`.
    pub context_length: f64,
}

fn thinking(model: &Model) -> ThinkingModel {
    ThinkingModel { reasoning: Some(model.reasoning), thinking_level_map: model.thinking_level_map.clone() }
}

/// `codexThinkingLevelsForModel`: Codex offers no ordinary `off`.
pub fn codex_thinking_levels_for_model(model: &Model) -> Vec<&'static str> {
    CODEX.levels_for_model(&thinking(model))
}

/// `piThinkingLevelsForModel` for a Pi model.
pub fn pi_levels_for_model(model: &Model) -> Vec<&'static str> {
    pi_thinking_levels_for_model(&thinking(model))
}

/// `googleProviderModelMetadata`: Pi's bundled Google catalog as provider metadata.
pub fn google_provider_model_metadata() -> Vec<(String, ProviderModelMetadata)> {
    aiden_pi_ai::catalog::pinned_models("google")
        .into_iter()
        .map(|model| {
            let metadata = pi_model_metadata_for("google", &model);
            let value = ProviderModelMetadata {
                source: metadata.source.to_owned(),
                name: Some(metadata.name),
                model_type: Some(metadata.model_type.to_owned()),
                vision: Some(metadata.vision),
                reasoning: Some(metadata.reasoning),
                thinking_levels: metadata.thinking_levels.map(|levels| levels.into_iter().map(str::to_owned).collect()),
                thinking_can_disable: metadata.thinking_can_disable,
                context_length: Some(metadata.context_length),
                ..ProviderModelMetadata::default()
            };
            (model.id, value)
        })
        .collect()
}

/// `piModelMetadataFor`.
pub fn pi_model_metadata_for(provider_id: &str, model: &Model) -> PiModelMetadata {
    let (thinking_levels, thinking_can_disable) = if provider_id == "anthropic" {
        let levels = ANTHROPIC.levels_for_model(&thinking(model));
        (Some(levels), Some(ANTHROPIC.can_disable(&thinking(model))))
    } else if provider_id == "google" {
        let levels = GOOGLE.levels_for_model(&thinking(model));
        (Some(levels), Some(GOOGLE.can_disable(&thinking(model))))
    } else if model.reasoning {
        let can_disable = model.thinking_level_map.as_ref().and_then(|m| m.get("off")).is_none_or(|off| !off.is_null());
        (Some(pi_levels_for_model(model)), Some(can_disable))
    } else {
        (None, None)
    };
    PiModelMetadata {
        source: "provider",
        name: model.name.clone(),
        model_type: "llm",
        vision: model.input.iter().any(|m| m == "image"),
        reasoning: model.reasoning,
        thinking_levels,
        thinking_can_disable,
        context_length: model.context_window,
    }
}
