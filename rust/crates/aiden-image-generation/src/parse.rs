//! Port of `main/handlers/image-generation-parse.ts`: exact-shape request parsers for the
//! `imageGeneration:*` channels. Anything else is rejected before any store, key or network is
//! touched.

use std::collections::HashSet;

use aiden_core::utf16_len;
use aiden_json::guards::has_exact_keys;
use aiden_json::{Object, Value};

use crate::action::INVALID_IMAGE_GENERATION_REQUEST;
use crate::error::{ImageGenerationError, ImageRuntimeError};
use crate::types::{
    ImageGenerationAddCustomModelRequest, ImageGenerationErrorCode, ImageGenerationProviderId,
    ImageGenerationSetKeyRequest, ImageGenerationSetModelEnabledRequest, ImageModelRef, limits,
};

type Parsed<T> = Result<T, ImageRuntimeError>;

fn invalid() -> ImageRuntimeError {
    ImageGenerationError::new(ImageGenerationErrorCode::InvalidRequest, INVALID_IMAGE_GENERATION_REQUEST).into()
}

fn shape<'a>(value: &'a Value, required: &[&str], optional: &[&str]) -> Parsed<&'a Object> {
    value
        .as_object()
        .filter(|object| has_exact_keys(object, required.iter().copied(), optional.iter().copied()))
        .ok_or_else(invalid)
}

fn provider(request: &Object) -> Parsed<ImageGenerationProviderId> {
    request.get("provider").and_then(Value::as_str).and_then(ImageGenerationProviderId::parse).ok_or_else(invalid)
}

fn bounded_string(value: Option<&Value>, max: usize) -> Parsed<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && utf16_len(text) <= max)
        .map(str::to_owned)
        .ok_or_else(invalid)
}

fn model_id(value: Option<&Value>) -> Parsed<String> {
    bounded_string(value, limits::MAX_MODEL_ID_LENGTH)
}

/// `parseProviderRequest`.
pub fn parse_provider_request(value: &Value) -> Parsed<ImageGenerationProviderId> {
    provider(shape(value, &["provider"], &[])?)
}

/// `parseSetKeyRequest`. The key is length-bounded here; content rules are applied by the runtime.
pub fn parse_set_key_request(value: &Value) -> Parsed<ImageGenerationSetKeyRequest> {
    let request = shape(value, &["provider", "key"], &[])?;
    Ok(ImageGenerationSetKeyRequest {
        provider: provider(request)?,
        key: bounded_string(request.get("key"), limits::MAX_KEY_LENGTH * 2)?,
    })
}

/// `parseModelRef`.
pub fn parse_model_ref(value: &Value) -> Parsed<ImageModelRef> {
    let request = shape(value, &["provider", "id"], &[])?;
    Ok(ImageModelRef { provider: provider(request)?, id: model_id(request.get("id"))? })
}

/// `parseSetModelEnabledRequest`.
pub fn parse_set_model_enabled_request(value: &Value) -> Parsed<ImageGenerationSetModelEnabledRequest> {
    let request = shape(value, &["provider", "id", "enabled"], &[])?;
    Ok(ImageGenerationSetModelEnabledRequest {
        provider: provider(request)?,
        id: model_id(request.get("id"))?,
        enabled: request.get("enabled").and_then(Value::as_bool).ok_or_else(invalid)?,
    })
}

/// `parseSetModelsEnabledRequest`: 1 to 2000 distinct models; a repeated model is rejected.
pub fn parse_set_models_enabled_request(value: &Value) -> Parsed<Vec<ImageGenerationSetModelEnabledRequest>> {
    let changes = shape(value, &["changes"], &[])?
        .get("changes")
        .and_then(Value::as_array)
        .filter(|changes| (1..=limits::MAX_BULK_MODEL_CHANGES).contains(&changes.len()))
        .ok_or_else(invalid)?;
    let mut seen = HashSet::new();
    changes
        .iter()
        .map(|change| {
            let request = parse_set_model_enabled_request(change)?;
            if seen.insert((request.provider, request.id.clone())) { Ok(request) } else { Err(invalid()) }
        })
        .collect()
}

/// `parseSetDefaultModelRequest`.
pub fn parse_set_default_model_request(value: &Value) -> Parsed<Option<ImageModelRef>> {
    if value.is_null() { Ok(None) } else { parse_model_ref(value).map(Some) }
}

/// `parseAddCustomModelRequest`. An empty name or edit endpoint counts as absent.
pub fn parse_add_custom_model_request(value: &Value) -> Parsed<ImageGenerationAddCustomModelRequest> {
    let request =
        shape(value, &["provider", "id"], &["name", "acceptsReferenceImages", "referenceField", "editEndpoint"])?;
    let filled = |name: &str| request.get(name).filter(|value| value.as_str() != Some(""));
    Ok(ImageGenerationAddCustomModelRequest {
        provider: provider(request)?,
        id: model_id(request.get("id"))?,
        name: filled("name").map(|name| bounded_string(Some(name), limits::MAX_MODEL_NAME_LENGTH)).transpose()?,
        accepts_reference_images: request
            .get("acceptsReferenceImages")
            .map(|value| value.as_bool().ok_or_else(invalid))
            .transpose()?,
        reference_field: request.get("referenceField").map(|field| bounded_string(Some(field), 64)).transpose()?,
        edit_endpoint: filled("editEndpoint").map(|edit| model_id(Some(edit))).transpose()?,
    })
}
