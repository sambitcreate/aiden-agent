//! `parse<Family>ThinkingSelection` (`anthropic-provider.ts`, `google-provider.ts`): the one
//! check a `settings:set<Family>Thinking` request passes before its level is saved.

use aiden_json::Value;
use aiden_pi_ai::types::Model;
use aiden_provider_prefs::thinking::{ThinkingFamily, ThinkingModel};

/// `{ modelId, level }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinkingSelection {
    /// `modelId`.
    pub model_id: String,
    /// `level`.
    pub level: &'static str,
}

/// The capabilities of `model` the level filters read.
pub fn thinking_model(model: &Model) -> ThinkingModel {
    ThinkingModel { reasoning: Some(model.reasoning), thinking_level_map: model.thinking_level_map.clone() }
}

/// Parse an untrusted `(modelId, level)` pair against `family` and the model `resolve` finds.
pub fn parse_thinking_selection(
    family: &ThinkingFamily,
    model_id: &Value,
    level: &Value,
    resolve: &dyn Fn(&str) -> Option<ThinkingModel>,
) -> Result<ThinkingSelection, String> {
    let name = family.name;
    let model_id = model_id.as_str().ok_or_else(|| format!("Invalid {name} model."))?;
    let model = resolve(model_id)
        .filter(|model| model.reasoning == Some(true))
        .ok_or_else(|| format!("This {name} model does not support thinking."))?;
    let level = family
        .levels_for_model(&model)
        .into_iter()
        .find(|supported| level.as_str() == Some(supported))
        .ok_or_else(|| format!("This thinking level is not supported by the selected {name} model."))?;
    Ok(ThinkingSelection { model_id: model_id.to_owned(), level })
}
