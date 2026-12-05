//! Port of `renderer/lib/composer-thinking-levels.ts`: the reasoning efforts the composer offers
//! for one model (Google, Codex, Anthropic, then built-in and effort-controlled custom
//! providers) and the level that applies when nothing was chosen.

use aiden_shared::generation_thinking::is_generation_thinking_level;
use aiden_shared::google_provider::GOOGLE_PROVIDER_ID;

use crate::helpers::custom_model_thinking_levels;
use crate::thinking::{ANTHROPIC, CODEX, GOOGLE, ThinkingModel, normalize_provider_thinking_level};
use crate::types::Provider;

/// `OPENAI_CODEX_PROVIDER_ID`.
pub const OPENAI_CODEX_PROVIDER_ID: &str = "openai-codex";
const ANTHROPIC_PROVIDER_ID: &str = "anthropic";

/// `ComposerThinkingLevels`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComposerThinkingLevels {
    /// Lowest to highest; empty when the composer offers no effort.
    pub levels: Vec<&'static str>,
    /// The level used when none was saved; absent with no levels.
    pub default_level: Option<&'static str>,
}

fn filter_declared(levels: &[&'static str], declared: &[String]) -> Vec<&'static str> {
    levels.iter().copied().filter(|l| declared.iter().any(|d| d == l)).collect()
}

/// `composerThinkingLevels`: `reasoning` is the catalog's `ModelInfo.reasoning`; a model not
/// known to reason gets no levels.
pub fn composer_thinking_levels(
    provider: Option<&Provider>,
    model: &str,
    reasoning: Option<bool>,
) -> ComposerThinkingLevels {
    let Some(provider) = provider.filter(|_| !model.is_empty() && reasoning == Some(true)) else {
        return ComposerThinkingLevels::default();
    };
    let metadata = provider.metadata(model);
    let declared: Option<&[String]> = metadata.and_then(|m| m.thinking_levels.as_deref()).filter(|d| !d.is_empty());
    if provider.id == GOOGLE_PROVIDER_ID {
        let supported = match declared {
            Some(d) => filter_declared(GOOGLE.levels, d),
            None => GOOGLE.levels_for_model(&ThinkingModel::reasoning(None)),
        };
        let levels =
            if supported.contains(&"off") { supported } else { std::iter::once("off").chain(supported).collect() };
        let default_level = GOOGLE.normalize(&levels, None);
        return ComposerThinkingLevels { levels, default_level: Some(default_level) };
    }
    let family = match provider.id.as_str() {
        OPENAI_CODEX_PROVIDER_ID => Some(CODEX),
        ANTHROPIC_PROVIDER_ID => Some(ANTHROPIC),
        _ => None,
    };
    if let Some(family) = family {
        let levels = declared.map(|d| filter_declared(family.levels, d)).unwrap_or_default();
        if levels.is_empty() {
            return ComposerThinkingLevels::default();
        }
        let default_level = family.normalize(&levels, None);
        return ComposerThinkingLevels { levels, default_level: Some(default_level) };
    }
    let custom = if provider.kind == "openai" {
        custom_model_thinking_levels(metadata.and_then(|m| m.overrides.as_ref()))
    } else {
        None
    };
    if provider.is_builtin != Some(true) && custom.is_none() {
        return ComposerThinkingLevels::default();
    }
    let levels: Vec<&'static str> = custom.unwrap_or_else(|| {
        metadata
            .and_then(|m| m.thinking_levels.as_deref())
            .map(|d| {
                d.iter()
                    .filter(|l| is_generation_thinking_level(l))
                    .filter_map(|l| {
                        aiden_shared::generation_thinking::GENERATION_THINKING_LEVELS.iter().copied().find(|g| g == l)
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    if levels.is_empty() {
        return ComposerThinkingLevels::default();
    }
    let default_level = normalize_provider_thinking_level(&levels, None);
    ComposerThinkingLevels { levels, default_level: Some(default_level) }
}
