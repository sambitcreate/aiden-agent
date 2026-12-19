//! `main/handlers/provider-payload.ts`: what a custom provider saved from Settings (or a paired
//! phone) may say about itself before it is stored.

use aiden_json::Value;
use aiden_provider_prefs::custom_model_options::parse_custom_model_options;
use aiden_provider_prefs::types::Provider;

/// `createProviderPayloadParser({ persistableArtwork })` for an already typed provider: model
/// options are checked, only chat models are kept, a default model must be one of them, and
/// artwork is validated or re-encoded by `persistable_artwork` (unusable artwork is dropped
/// without refusing the provider).
///
/// # Errors
/// Model options the app can't store.
pub fn parse_provider_payload(
    mut provider: Provider,
    persistable_artwork: impl FnOnce(&Value) -> Option<Value>,
) -> Result<Provider, String> {
    if let Some(metadata) = provider.model_metadata.as_mut() {
        for entry in metadata.values_mut() {
            if let Some(overrides) = entry.overrides.as_ref() {
                let parsed = parse_custom_model_options(Some(overrides)).map_err(|error| error.to_string())?;
                entry.overrides = parsed.map(|options| options.to_value());
            }
        }
    }
    let metadata = provider.model_metadata.as_ref();
    provider.models.retain(|model| {
        let kind = metadata.and_then(|metadata| metadata.get(model)).and_then(|entry| entry.model_type.as_deref());
        kind.is_none_or(|kind| kind == "llm")
    });
    provider.default_model = provider.default_model.take().filter(|model| provider.models.contains(model));
    provider.artwork = provider.artwork.as_ref().and_then(persistable_artwork);
    Ok(provider)
}
