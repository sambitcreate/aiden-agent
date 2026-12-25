//! The companion model that looks at pictures for a Bot, in an access update.

use serde_json::Value;

use super::{AppBotAccessUpdate, BotApplicationError, map_capability_error};
use crate::capability::bindings::{BindBotProviderModelInput, BoundBotProviderModel, bind_bot_provider_model};
use crate::capability::catalog_core::BotCapabilityCatalogSnapshot;

/// The `visionModel` of a `BotAccessUpdate` in JSON. One without names binds to no model.
pub fn vision_model_choice(update: &Value) -> Option<Option<(String, String)>> {
    let chosen = update.get("visionModel")?;
    let name = |key: &str| chosen.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    Some((!chosen.is_null()).then(|| (name("providerId"), name("modelId"))))
}

pub(super) fn resolve_vision_model_binding(
    access: &AppBotAccessUpdate,
    snapshot: Option<&BotCapabilityCatalogSnapshot>,
) -> Result<Option<BoundBotProviderModel>, BotApplicationError> {
    let Some(Some((provider_id, model_id))) = &access.vision_model else {
        return Ok(None);
    };
    let Some(full_snapshot) = snapshot else {
        return Err(BotApplicationError::CapabilityUnavailable(
            "Bot capability catalog snapshot is required to bind a companion vision model.".into(),
        ));
    };
    bind_bot_provider_model(&BindBotProviderModelInput {
        provider_id,
        model_id,
        catalog_revision: &access.catalog_revision,
        snapshot: full_snapshot,
        require_images: Some(true),
    })
    .map(Some)
    .map_err(map_capability_error)
}
