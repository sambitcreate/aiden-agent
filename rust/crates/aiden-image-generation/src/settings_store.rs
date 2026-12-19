//! Port of `main/services/image-generation/settings-store.ts`: device-local Image Generation
//! settings. Per-model enable choices, the default model, custom model ids and the cached "Fetch
//! latest models" lists. Keys never live here; they are in the encrypted credential store.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use aiden_core::utf16_len;
use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

use crate::aspect_ratio::{FalAspectRatioSupport, ImageAspectRatio, supported_image_aspect_ratios};
use crate::error::{ImageGenerationError, ImageRuntimeError};
use crate::ids::{is_fal_endpoint_id, is_open_router_id, is_replicate_id, is_replicate_version};
use crate::types::{
    FalAdapter, FalReferenceField, ImageCatalogEntry, ImageGenerationProviderId, ImageModelAdapter, ImageModelRef,
    MAX_IMAGE_REFERENCES, OpenRouterAdapter, ReplicateAdapter, ReplicateReferenceField, ReplicateReferenceMode, limits,
};

/// `IMAGE_GENERATION_SETTINGS_FILE`.
pub const IMAGE_GENERATION_SETTINGS_FILE: &str = "image-generation-settings.json";
/// `MAX_ENABLED_CHOICES`.
pub const MAX_ENABLED_CHOICES: usize = 2000;
const MAX_FIXED_INPUTS: usize = 16;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `FetchedImageCatalog`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchedImageCatalog {
    /// Epoch ms.
    pub fetched_at: i64,
    /// The models.
    pub models: Vec<ImageCatalogEntry>,
}

/// `ImageGenerationSettings`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenerationSettings {
    /// Always 1.
    pub version: u32,
    /// Explicit choices. A model without one is enabled unless it came from a fetch.
    pub enabled: BTreeMap<ImageGenerationProviderId, BTreeMap<String, bool>>,
    /// The default model.
    pub default_model: Option<ImageModelRef>,
    /// Models the user added.
    pub custom: BTreeMap<ImageGenerationProviderId, Vec<ImageCatalogEntry>>,
    /// The last fetched lists.
    pub fetched: BTreeMap<ImageGenerationProviderId, FetchedImageCatalog>,
}

impl Default for ImageGenerationSettings {
    /// `defaultImageGenerationSettings`.
    fn default() -> Self {
        Self {
            version: 1,
            enabled: BTreeMap::new(),
            default_model: None,
            custom: BTreeMap::new(),
            fetched: BTreeMap::new(),
        }
    }
}

/// `isValidImageModelId`.
pub fn is_valid_image_model_id(provider: ImageGenerationProviderId, id: &str) -> bool {
    id.len() <= limits::MAX_MODEL_ID_LENGTH
        && match provider {
            ImageGenerationProviderId::Openrouter => is_open_router_id(id),
            ImageGenerationProviderId::Replicate => is_replicate_id(id),
            ImageGenerationProviderId::Fal => is_fal_endpoint_id(id),
        }
}

/// The document or entry does not have the stored shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Image generation settings are invalid.")]
pub struct InvalidImageGenerationSettings;

type Parsed<T> = Result<T, InvalidImageGenerationSettings>;
const FAIL: InvalidImageGenerationSettings = InvalidImageGenerationSettings;

fn ensure(condition: bool) -> Parsed<()> {
    if condition { Ok(()) } else { Err(FAIL) }
}

fn record(value: Option<&Value>) -> Parsed<&Object> {
    value.and_then(Value::as_object).ok_or(FAIL)
}

/// An optional string field; any other type is invalid.
fn optional_str<'a>(object: &'a Object, name: &str) -> Parsed<Option<&'a str>> {
    object.get(name).map(|value| value.as_str().ok_or(FAIL)).transpose()
}

fn safe_integer(value: &Value) -> Option<i64> {
    value.as_f64().filter(|n| n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER).map(|n| n as i64)
}

fn max_references(value: Option<&Value>) -> Parsed<Option<u32>> {
    value
        .map(|value| {
            safe_integer(value)
                .and_then(|max| u32::try_from(max).ok())
                .filter(|max| (1..=MAX_IMAGE_REFERENCES as u32).contains(max))
                .ok_or(FAIL)
        })
        .transpose()
}

fn aspect_ratios(value: Option<&Value>) -> Parsed<Option<Vec<ImageAspectRatio>>> {
    value
        .map(|value| {
            let values = value.as_array().ok_or(FAIL)?;
            let ratios = supported_image_aspect_ratios(values);
            ensure(!ratios.is_empty() && ratios.len() == values.len())?;
            Ok(ratios)
        })
        .transpose()
}

fn fal_aspect_ratio(value: Option<&Value>) -> Parsed<Option<FalAspectRatioSupport>> {
    let Some(value) = value else { return Ok(None) };
    let support = record(Some(value))?;
    match support.get("field").and_then(Value::as_str) {
        Some("image_size") => Ok(Some(FalAspectRatioSupport::ImageSize {
            custom_sizes: support.get("customSizes").and_then(Value::as_bool).filter(|custom| *custom),
        })),
        Some("aspect_ratio") => {
            let values = aspect_ratios(support.get("values"))?.ok_or(FAIL)?;
            Ok(Some(FalAspectRatioSupport::AspectRatio { values }))
        }
        _ => Err(FAIL),
    }
}

fn is_input_key(key: &str) -> bool {
    key.len() <= 64
        && key.bytes().next().is_some_and(|byte| byte.is_ascii_lowercase() || byte == b'_')
        && key.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        && key != "prompt"
}

fn fixed_inputs(value: &Value) -> Parsed<Object> {
    let raw = record(Some(value))?;
    ensure(raw.len() <= MAX_FIXED_INPUTS)?;
    for (key, entry) in raw.iter() {
        let allowed = match entry.as_str() {
            Some(text) => utf16_len(text) <= 200,
            None => entry.as_f64().is_some() || entry.as_bool().is_some(),
        };
        ensure(is_input_key(key) && allowed)?;
    }
    Ok(raw.clone())
}

fn parse_replicate_adapter(adapter: &Object) -> Parsed<ReplicateAdapter> {
    let max = max_references(adapter.get("maxReferences"))?;
    let field = optional_str(adapter, "referenceField")?
        .map(|field| ReplicateReferenceField::parse(field).ok_or(FAIL))
        .transpose()?;
    let mode = optional_str(adapter, "referenceMode")?
        .map(|mode| ReplicateReferenceMode::parse(mode).ok_or(FAIL))
        .transpose()?;
    ensure(mode.is_none() || field.is_some())?;
    let version = optional_str(adapter, "version")?;
    ensure(version.is_none_or(is_replicate_version))?;
    Ok(ReplicateAdapter {
        reference_field: field,
        reference_mode: mode,
        max_references: max.filter(|_| field.is_some()),
        input: adapter.get("input").map(fixed_inputs).transpose()?,
        version: version.map(str::to_owned),
        aspect_ratios: aspect_ratios(adapter.get("aspectRatios"))?,
    })
}

fn parse_fal_adapter(id: &str, adapter: &Object) -> Parsed<FalAdapter> {
    let max = max_references(adapter.get("maxReferences"))?;
    ensure(adapter.get("textEndpoint").and_then(Value::as_str) == Some(id))?;
    let edit = optional_str(adapter, "editEndpoint")?;
    ensure(edit.is_none_or(is_fal_endpoint_id))?;
    let field = optional_str(adapter, "referenceField")?
        .map(|field| FalReferenceField::parse(field).ok_or(FAIL))
        .transpose()?;
    Ok(FalAdapter {
        text_endpoint: id.to_owned(),
        edit_endpoint: edit.map(str::to_owned),
        reference_field: edit.map(|_| field.unwrap_or(FalReferenceField::ImageUrls)),
        max_references: max.filter(|_| edit.is_some()),
        aspect_ratio: fal_aspect_ratio(adapter.get("aspectRatio"))?,
    })
}

fn parse_adapter(provider: ImageGenerationProviderId, id: &str, value: Option<&Value>) -> Parsed<ImageModelAdapter> {
    let adapter = record(value)?;
    ensure(adapter.get("kind").and_then(Value::as_str) == Some(provider.as_str()))?;
    Ok(match provider {
        ImageGenerationProviderId::Openrouter => {
            let text_output =
                adapter.get("textOutput").map(|value| value.as_bool().ok_or(FAIL)).transpose()?.filter(|text| *text);
            ImageModelAdapter::Openrouter(OpenRouterAdapter { text_output })
        }
        ImageGenerationProviderId::Replicate => ImageModelAdapter::Replicate(parse_replicate_adapter(adapter)?),
        ImageGenerationProviderId::Fal => ImageModelAdapter::Fal(parse_fal_adapter(id, adapter)?),
    })
}

fn is_maker(maker: &str) -> bool {
    maker.len() <= 40
        && !maker.starts_with('-')
        && !maker.is_empty()
        && maker.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// `parseImageCatalogEntry`: one stored catalog entry for a provider. Reference support is derived
/// from the adapter, never trusted from the file.
pub fn parse_image_catalog_entry(provider: ImageGenerationProviderId, value: &Value) -> Parsed<ImageCatalogEntry> {
    let entry = record(Some(value))?;
    let text = |name: &str| entry.get(name).and_then(Value::as_str).ok_or(FAIL);
    ensure(text("provider")? == provider.as_str())?;
    let id = text("id")?;
    ensure(is_valid_image_model_id(provider, id))?;
    let name = text("name")?;
    ensure(!name.trim().is_empty() && utf16_len(name) <= limits::MAX_MODEL_NAME_LENGTH)?;
    let maker = optional_str(entry, "maker")?;
    ensure(maker.is_none_or(is_maker))?;
    let adapter = parse_adapter(provider, id, entry.get("adapter"))?;
    let accepts_reference_images = match &adapter {
        ImageModelAdapter::Replicate(adapter) => adapter.reference_field.is_some(),
        ImageModelAdapter::Fal(adapter) => adapter.edit_endpoint.is_some(),
        ImageModelAdapter::Openrouter(_) => entry.get("acceptsReferenceImages").and_then(Value::as_bool).ok_or(FAIL)?,
    };
    Ok(ImageCatalogEntry {
        provider,
        id: id.to_owned(),
        name: name.trim().to_owned(),
        maker: maker.map(str::to_owned),
        accepts_reference_images,
        adapter,
    })
}

fn parse_entries(
    provider: ImageGenerationProviderId,
    value: Option<&Value>,
    limit: usize,
) -> Parsed<Vec<ImageCatalogEntry>> {
    let list = value.and_then(Value::as_array).filter(|list| list.len() <= limit).ok_or(FAIL)?;
    let mut seen = HashSet::new();
    list.iter()
        .map(|raw| {
            let entry = parse_image_catalog_entry(provider, raw)?;
            ensure(seen.insert(entry.id.clone()))?;
            Ok(entry)
        })
        .collect()
}

/// The entries of an optional per-provider record.
fn by_provider<T>(
    value: Option<&Value>,
    parse: impl Fn(ImageGenerationProviderId, &Value) -> Parsed<T>,
) -> Parsed<BTreeMap<ImageGenerationProviderId, T>> {
    let Some(value) = value else { return Ok(BTreeMap::new()) };
    record(Some(value))?
        .iter()
        .map(|(provider, raw)| {
            let provider = ImageGenerationProviderId::parse(provider).ok_or(FAIL)?;
            Ok((provider, parse(provider, raw)?))
        })
        .collect()
}

/// `normalizeImageGenerationSettings`: validate a whole settings document.
pub fn normalize_image_generation_settings(value: &Value) -> Parsed<ImageGenerationSettings> {
    let document = record(Some(value))?;
    ensure(document.get("version").and_then(Value::as_f64) == Some(1.0))?;
    let enabled = by_provider(document.get("enabled"), |provider, raw| {
        let choices = record(Some(raw))?;
        ensure(choices.len() <= MAX_ENABLED_CHOICES)?;
        choices
            .iter()
            .map(|(id, enabled)| {
                ensure(is_valid_image_model_id(provider, id))?;
                Ok((id.clone(), enabled.as_bool().ok_or(FAIL)?))
            })
            .collect()
    })?;
    let default_model = match document.get("defaultModel").filter(|model| !model.is_null()) {
        None => None,
        Some(model) => {
            let text = |name: &str| record(Some(model))?.get(name).and_then(Value::as_str).ok_or(FAIL);
            let provider = ImageGenerationProviderId::parse(text("provider")?).ok_or(FAIL)?;
            let id = text("id")?;
            ensure(is_valid_image_model_id(provider, id))?;
            Some(ImageModelRef { provider, id: id.to_owned() })
        }
    };
    let custom = by_provider(document.get("custom"), |provider, raw| {
        parse_entries(provider, Some(raw), limits::MAX_CUSTOM_MODELS_PER_PROVIDER)
    })?;
    let fetched = by_provider(document.get("fetched"), |provider, raw| {
        let cache = record(Some(raw))?;
        let fetched_at = cache.get("fetchedAt").and_then(safe_integer).filter(|at| *at > 0).ok_or(FAIL)?;
        let models = parse_entries(provider, cache.get("models"), limits::MAX_FETCHED_MODELS_PER_PROVIDER)?;
        Ok(FetchedImageCatalog { fetched_at, models })
    })?;
    Ok(ImageGenerationSettings { version: 1, enabled, default_model, custom, fetched })
}

/// A change to the settings document; an error leaves it as it was.
pub type SettingsMutation = Box<dyn FnOnce(&mut ImageGenerationSettings) -> Result<(), ImageGenerationError> + Send>;

/// `ImageGenerationSettingsStore`.
pub trait ImageGenerationSettingsStore: Send + Sync {
    /// The current document.
    fn read(&self) -> Result<ImageGenerationSettings, ImageRuntimeError>;
    /// One serialized read-modify-write; returns the stored document.
    fn update(&self, mutate: SettingsMutation) -> Result<ImageGenerationSettings, ImageRuntimeError>;
    /// Back to defaults.
    fn reset(&self) -> Result<(), ImageRuntimeError>;
    /// The file existed but failed validation and defaults are in use.
    fn loaded_from_corrupt_file(&self) -> Result<bool, ImageRuntimeError>;
}

/// The store over `image-generation-settings.json`.
pub struct FileImageGenerationSettingsStore {
    store: DataStore<ImageGenerationSettings>,
}

impl FileImageGenerationSettingsStore {
    /// `createImageGenerationSettingsStore`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let normalize = |value: &Value| normalize_image_generation_settings(value).map_err(StoreError::other);
        let options = DataStoreOptions {
            max_bytes: Some(4 * 1024 * 1024),
            file_mode: Some(0o600),
            try_normalize: Some(Arc::new(normalize)),
            ..DataStoreOptions::default()
        };
        Self { store: DataStore::at(IMAGE_GENERATION_SETTINGS_FILE, ImageGenerationSettings::default(), root, options) }
    }
}

impl ImageGenerationSettingsStore for FileImageGenerationSettingsStore {
    fn read(&self) -> Result<ImageGenerationSettings, ImageRuntimeError> {
        Ok(self.store.load()?)
    }

    fn update(&self, mutate: SettingsMutation) -> Result<ImageGenerationSettings, ImageRuntimeError> {
        let mut refused = None;
        let updated = self.store.mutate(|draft| {
            if let Err(error) = mutate(draft) {
                let message = error.message.clone();
                refused = Some(error);
                return Err(StoreError::other(message));
            }
            // Re-validate so a buggy mutation can never persist an invalid document.
            let value = aiden_json::to_value(draft).map_err(StoreError::other)?;
            *draft = normalize_image_generation_settings(&value).map_err(StoreError::other)?;
            Ok(draft.clone())
        });
        match refused {
            Some(error) => Err(error.into()),
            None => Ok(updated?),
        }
    }

    fn reset(&self) -> Result<(), ImageRuntimeError> {
        Ok(self.store.save(ImageGenerationSettings::default(), &|| true)?)
    }

    fn loaded_from_corrupt_file(&self) -> Result<bool, ImageRuntimeError> {
        Ok(self.store.loaded_from_corrupt_file()?)
    }
}
