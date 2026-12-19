//! Port of `main/services/image-generation/catalog-fetch.ts`: the user-pressed "Fetch latest
//! models" for the three image providers. Fixed endpoints, no redirects, bounded bytes and pages,
//! strict parsing. Nothing here runs on startup, in the background, or during onboarding.

use std::collections::HashSet;
use std::time::Duration;

use aiden_core::{utf16_len, utf16_prefix};
use aiden_json::{Object, Value};

use crate::abort::{AbortReason, AbortSignal};
use crate::adapter_core::parse_json_body;
use crate::aspect_ratio::{ImageAspectRatio, supported_image_aspect_ratios};
use crate::catalog::{infer_image_model_maker, open_router_image_model_display_name};
use crate::http::{BodyError, FetchRequest, ImageFetch, send};
use crate::ids::{
    is_auto_router, is_fal_endpoint_id, is_open_router_id, is_replicate_segment, is_replicate_version, single_line,
};
use crate::types::{
    FalAdapter, FalReferenceField, ImageCatalogEntry, ImageGenerationErrorCode, ImageGenerationProviderId,
    ImageModelAdapter, MAX_IMAGE_REFERENCES, OpenRouterAdapter, ReplicateAdapter, ReplicateReferenceField,
    ReplicateReferenceMode, limits,
};

/// `OPENROUTER_IMAGE_MODELS_URL`.
pub const OPENROUTER_IMAGE_MODELS_URL: &str = "https://openrouter.ai/api/v1/models?output_modalities=image";
/// `FAL_MODELS_URL`.
pub const FAL_MODELS_URL: &str = "https://api.fal.ai/v1/models";
/// `REPLICATE_TEXT_TO_IMAGE_COLLECTION_URL`.
pub const REPLICATE_TEXT_TO_IMAGE_COLLECTION_URL: &str = "https://api.replicate.com/v1/collections/text-to-image";
/// `IMAGE_CATALOG_FETCH_TIMEOUT_MS`: the whole user-pressed fetch, every page included.
pub const IMAGE_CATALOG_FETCH_TIMEOUT: Duration = Duration::from_secs(30);

const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_PAGES_PER_CATEGORY: usize = 5;
const MAX_MODELS: usize = limits::MAX_FETCHED_MODELS_PER_PROVIDER;
const SCHEMAS: &str = "#/components/schemas/";

/// `CatalogFetchError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct CatalogFetchError {
    /// `network_error`, `rejected_key`, `invalid_catalog` or `key_required`.
    pub code: ImageGenerationErrorCode,
    /// User-facing text.
    pub message: String,
}

impl CatalogFetchError {
    fn new(code: ImageGenerationErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

type Fetched<T> = Result<T, CatalogFetchError>;

fn strings(value: Option<&Value>) -> Vec<&str> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect()
}

fn clean_name(value: Option<&Value>, fallback: &str) -> String {
    let name = value.and_then(Value::as_str).map(single_line).unwrap_or_default();
    if name.is_empty() || utf16_len(&name) > limits::MAX_MODEL_NAME_LENGTH { fallback.to_owned() } else { name }
}

fn humanize(slug: &str) -> String {
    let words: Vec<String> = slug
        .split(['-', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
        })
        .collect();
    utf16_prefix(&words.join(" "), limits::MAX_MODEL_NAME_LENGTH).to_owned()
}

fn stopped(provider: &str, signal: &AbortSignal) -> CatalogFetchError {
    let message = if signal.reason() == Some(AbortReason::Timeout) {
        format!("{provider} took too long to list its models. Try again.")
    } else {
        "Fetching models was cancelled.".to_owned()
    };
    CatalogFetchError::new(ImageGenerationErrorCode::NetworkError, message)
}

fn invalid(provider: &str) -> CatalogFetchError {
    CatalogFetchError::new(
        ImageGenerationErrorCode::InvalidCatalog,
        format!("{provider} returned a model list Aiden can't read."),
    )
}

async fn get_json(
    fetch: &dyn ImageFetch,
    url: &str,
    provider: &str,
    authorization: Option<&str>,
    signal: &AbortSignal,
) -> Fetched<Value> {
    use ImageGenerationErrorCode::{InvalidCatalog, NetworkError, RejectedKey};
    let unreachable_host = || {
        if signal.aborted() {
            stopped(provider, signal)
        } else {
            CatalogFetchError::new(NetworkError, format!("Aiden couldn't reach {provider}."))
        }
    };
    let mut request = FetchRequest::get(url, signal).header("accept", "application/json");
    if let Some(authorization) = authorization {
        request = request.header("authorization", authorization);
    }
    let response = send(fetch, request).await.map_err(|_| unreachable_host())?;
    if matches!(response.status, 401 | 403) {
        return Err(CatalogFetchError::new(RejectedKey, format!("The {provider} image key was rejected.")));
    }
    if !response.ok() {
        let message = format!("{provider} couldn't list models ({}).", response.status);
        return Err(CatalogFetchError::new(NetworkError, message));
    }
    let bytes = response.read_bounded(MAX_CATALOG_BYTES, signal).await.map_err(|error| match error {
        BodyError::TooLarge => {
            CatalogFetchError::new(InvalidCatalog, format!("{provider} returned an oversized model list."))
        }
        BodyError::Missing => invalid(provider),
        BodyError::Fetch(_) => unreachable_host(),
    })?;
    parse_json_body(&bytes).ok_or_else(|| invalid(provider))
}

// ---- OpenRouter ----

/// `parseOpenRouterImageModels`.
pub fn parse_open_router_image_models(value: &Value) -> Fetched<Vec<ImageCatalogEntry>> {
    let provider = ImageGenerationProviderId::Openrouter;
    let data = value.get("data").and_then(Value::as_array).ok_or_else(|| invalid("OpenRouter"))?;
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for entry in data {
        if models.len() >= MAX_MODELS {
            break;
        }
        let id = entry.get("id").and_then(Value::as_str).unwrap_or_default().trim();
        if id.len() > limits::MAX_MODEL_ID_LENGTH || !is_open_router_id(id) || seen.contains(id) || is_auto_router(id) {
            continue;
        }
        let modalities = |name: &str| strings(entry.get("architecture").and_then(|entry| entry.get(name)));
        let output = modalities("output_modalities");
        if !output.contains(&"image") {
            continue;
        }
        seen.insert(id);
        models.push(ImageCatalogEntry {
            provider,
            id: id.to_owned(),
            name: open_router_image_model_display_name(&clean_name(entry.get("name"), id)),
            maker: infer_image_model_maker(provider.as_str(), id).map(str::to_owned),
            accepts_reference_images: modalities("input_modalities").contains(&"image"),
            adapter: ImageModelAdapter::Openrouter(OpenRouterAdapter { text_output: Some(output.contains(&"text")) }),
        });
    }
    Ok(models)
}

/// `fetchOpenRouterImageModels`.
pub async fn fetch_open_router_image_models(
    fetch: &dyn ImageFetch,
    signal: &AbortSignal,
) -> Fetched<Vec<ImageCatalogEntry>> {
    parse_open_router_image_models(&get_json(fetch, OPENROUTER_IMAGE_MODELS_URL, "OpenRouter", None, signal).await?)
}

// ---- fal ----

/// `FalModelSummary`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FalModelSummary {
    /// The endpoint id.
    pub endpoint: String,
    /// Display name.
    pub name: String,
    /// The model group's key.
    pub group: Option<String>,
    /// The model group's label.
    pub group_label: Option<String>,
}

/// `parseFalModelsPage`: one page of `GET /v1/models` and the cursor of the next.
pub fn parse_fal_models_page(value: &Value) -> Fetched<(Vec<FalModelSummary>, Option<String>)> {
    let list = value.get("models").and_then(Value::as_array).ok_or_else(|| invalid("fal"))?;
    let models = list
        .iter()
        .filter_map(|entry| {
            let endpoint = entry.get("endpoint_id").and_then(Value::as_str)?.trim();
            if endpoint.len() > limits::MAX_MODEL_ID_LENGTH || !is_fal_endpoint_id(endpoint) {
                return None;
            }
            let metadata = entry.get("metadata").filter(|metadata| metadata.is_object());
            let field = |name: &str| metadata.and_then(|metadata| metadata.get(name));
            let absent_or = |name: &str, expected: &str| field(name).is_none_or(|v| v.as_str() == Some(expected));
            if !absent_or("status", "active") || !absent_or("kind", "inference") {
                return None;
            }
            let group = |name: &str| field("group")?.get(name)?.as_str().map(str::to_owned);
            Some(FalModelSummary {
                endpoint: endpoint.to_owned(),
                name: clean_name(field("display_name"), endpoint),
                group: group("key"),
                group_label: group("label"),
            })
        })
        .collect();
    let is_cursor = |cursor: &&str| {
        (1..=128).contains(&cursor.len())
            && cursor.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+/=_-".contains(&byte))
    };
    let next = (value.get("has_more").and_then(Value::as_bool) == Some(true))
        .then(|| value.get("next_cursor").and_then(Value::as_str).filter(is_cursor).map(str::to_owned))
        .flatten();
    Ok((models, next))
}

fn edit_candidates(endpoint: &str) -> Vec<String> {
    let mut candidates = vec![format!("{endpoint}/edit")];
    if let Some((parent, "text-to-image" | "generate")) = endpoint.rsplit_once('/') {
        candidates.extend(["edit", "edit-image", "image-to-image"].map(|name| format!("{parent}/{name}")));
    }
    candidates
}

/// `/\bedit/iu`.
fn has_edit_word(label: &str) -> bool {
    label
        .to_ascii_lowercase()
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .any(|word| word.starts_with("edit"))
}

/// `pairFalModels`: text-to-image endpoints with their edit siblings. A known path pattern first,
/// then the same model group with an "Edit" label inside the same namespace. Paired edit endpoints
/// take `image_urls`.
pub fn pair_fal_models(text_models: &[FalModelSummary], edit_models: &[FalModelSummary]) -> Vec<ImageCatalogEntry> {
    let provider = ImageGenerationProviderId::Fal;
    let edit_endpoints: HashSet<&str> = edit_models.iter().map(|model| model.endpoint.as_str()).collect();
    let namespace = |endpoint: &str| endpoint.split('/').next().unwrap_or_default().to_owned();
    let mut seen = HashSet::new();
    text_models
        .iter()
        .filter(|model| seen.insert(model.endpoint.as_str()))
        .take(MAX_MODELS)
        .map(|model| {
            let by_path = edit_candidates(&model.endpoint)
                .into_iter()
                .find(|candidate| edit_endpoints.contains(candidate.as_str()));
            let edit = by_path.or_else(|| {
                let group = model.group.as_ref().filter(|group| !group.is_empty())?;
                edit_models
                    .iter()
                    .find(|candidate| {
                        candidate.group.as_ref() == Some(group)
                            && has_edit_word(candidate.group_label.as_deref().unwrap_or_default())
                            && namespace(&candidate.endpoint) == namespace(&model.endpoint)
                    })
                    .map(|candidate| candidate.endpoint.clone())
            });
            ImageCatalogEntry {
                provider,
                id: model.endpoint.clone(),
                name: model.name.clone(),
                maker: infer_image_model_maker(provider.as_str(), &model.endpoint).map(str::to_owned),
                accepts_reference_images: edit.is_some(),
                adapter: ImageModelAdapter::Fal(FalAdapter {
                    text_endpoint: model.endpoint.clone(),
                    reference_field: edit.as_ref().map(|_| FalReferenceField::ImageUrls),
                    max_references: edit.as_ref().map(|_| 4),
                    edit_endpoint: edit,
                    aspect_ratio: None,
                }),
            }
        })
        .collect()
}

fn fal_page_url(category: &str, cursor: Option<&str>) -> String {
    let mut query = url::form_urlencoded::Serializer::new(format!("{FAL_MODELS_URL}?"));
    query.append_pair("category", category).append_pair("status", "active");
    if let Some(cursor) = cursor {
        query.append_pair("cursor", cursor);
    }
    query.finish()
}

async fn fetch_fal_category(
    fetch: &dyn ImageFetch,
    category: &str,
    key: Option<&str>,
    signal: &AbortSignal,
) -> Fetched<Vec<FalModelSummary>> {
    let authorization = key.map(|key| format!("Key {key}"));
    let mut models = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES_PER_CATEGORY {
        let url = fal_page_url(category, cursor.as_deref());
        let page = get_json(fetch, &url, "fal", authorization.as_deref(), signal).await?;
        let (found, next) = parse_fal_models_page(&page)?;
        models.extend(found);
        if next.is_none() || next == cursor || models.len() >= MAX_MODELS {
            break;
        }
        cursor = next;
    }
    Ok(models)
}

/// `fetchFalImageModels`.
pub async fn fetch_fal_image_models(
    fetch: &dyn ImageFetch,
    key: Option<&str>,
    signal: &AbortSignal,
) -> Fetched<Vec<ImageCatalogEntry>> {
    let text_models = fetch_fal_category(fetch, "text-to-image", key, signal).await?;
    let edit_models = fetch_fal_category(fetch, "image-to-image", key, signal).await?;
    Ok(pair_fal_models(&text_models, &edit_models))
}

// ---- Replicate ----

const REFERENCE_FIELD_PREFERENCE: [ReplicateReferenceField; 6] = [
    ReplicateReferenceField::ImageInput,
    ReplicateReferenceField::InputImages,
    ReplicateReferenceField::Images,
    ReplicateReferenceField::Image,
    ReplicateReferenceField::InputImage,
    ReplicateReferenceField::SubjectReference,
];

fn schemas(schema: Option<&Value>) -> Option<&Object> {
    schema?.get("components")?.get("schemas")?.as_object()
}

fn input_property<'a>(schemas: Option<&'a Object>, name: &str) -> Option<&'a Value> {
    schemas?.get("Input")?.get("properties")?.get(name)
}

/// What `pick` finds in a schema node, with `$ref` and `allOf`/`anyOf`/`oneOf` wrappers followed,
/// the way Cog writes them.
fn resolve_schema<'a, T>(
    node: &'a Value,
    schemas: Option<&'a Object>,
    depth: usize,
    pick: &impl Fn(&'a Object) -> Option<T>,
) -> Option<T> {
    let object = node.as_object().filter(|_| depth <= 3)?;
    if let Some(found) = pick(object) {
        return Some(found);
    }
    if let Some(name) = object.get("$ref").and_then(Value::as_str).and_then(|name| name.strip_prefix(SCHEMAS)) {
        return resolve_schema(schemas?.get(name)?, schemas, depth + 1, pick);
    }
    ["allOf", "anyOf", "oneOf"]
        .iter()
        .filter_map(|key| object.get(key)?.as_array())
        .flatten()
        .find_map(|item| resolve_schema(item, schemas, depth + 1, pick))
}

/// The reference field of a Replicate model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplicateReference {
    /// The input field.
    pub field: ReplicateReferenceField,
    /// Most images in one request.
    pub max: u32,
    /// Whether the field takes a list.
    pub mode: ReplicateReferenceMode,
}

/// `replicateReferenceField`, read from an OpenAPI Input schema. The property's own type decides
/// whether it takes a list or one image, so a model whose `image` input is an array is sent an
/// array.
pub fn replicate_reference_field(schema: Option<&Value>) -> Option<ReplicateReference> {
    let schemas = schemas(schema);
    REFERENCE_FIELD_PREFERENCE.into_iter().find_map(|field| {
        let typed = |node: &'_ Object| node.get("type").and_then(Value::as_str).map(|_| node.clone());
        let property = resolve_schema(input_property(schemas, field.as_str())?, schemas, 0, &typed)?;
        match property.get("type").and_then(Value::as_str)? {
            "array" => {
                let max = property
                    .get("maxItems")
                    .and_then(Value::as_f64)
                    .filter(|max| max.fract() == 0.0 && *max >= 1.0)
                    .map_or(4, |max| max.min(MAX_IMAGE_REFERENCES as f64) as u32);
                Some(ReplicateReference { field, max, mode: ReplicateReferenceMode::Array })
            }
            "string" => Some(ReplicateReference { field, max: 1, mode: ReplicateReferenceMode::Single }),
            _ => None,
        }
    })
}

/// `replicateAspectRatios`: the ratios a Replicate model accepts on its `aspect_ratio` input, read
/// from the schema's `enum`. `None` when the model has no such enum or it holds none of Aiden's
/// ratios.
pub fn replicate_aspect_ratios(schema: Option<&Value>) -> Option<Vec<ImageAspectRatio>> {
    let schemas = schemas(schema);
    let values = |node: &'_ Object| node.get("enum").and_then(Value::as_array).cloned();
    let values = resolve_schema(input_property(schemas, "aspect_ratio")?, schemas, 0, &values)?;
    Some(supported_image_aspect_ratios(&values)).filter(|ratios| !ratios.is_empty())
}

/// `parseReplicateCollection`.
pub fn parse_replicate_collection(value: &Value) -> Fetched<Vec<ImageCatalogEntry>> {
    let provider = ImageGenerationProviderId::Replicate;
    let list = value.get("models").and_then(Value::as_array).ok_or_else(|| invalid("Replicate"))?;
    let mut entries: Vec<ImageCatalogEntry> = Vec::new();
    let mut seen = HashSet::new();
    for model in list {
        if entries.len() >= MAX_MODELS {
            break;
        }
        let segment =
            |name: &str| model.get(name).and_then(Value::as_str).filter(|segment| is_replicate_segment(segment));
        let (Some(owner), Some(name)) = (segment("owner"), segment("name")) else { continue };
        let id = format!("{owner}/{name}");
        if id.len() > limits::MAX_MODEL_ID_LENGTH || !seen.insert(id.clone()) {
            continue;
        }
        let latest = model.get("latest_version").filter(|latest| latest.is_object());
        let schema = latest.and_then(|latest| latest.get("openapi_schema"));
        let reference = replicate_reference_field(schema);
        entries.push(ImageCatalogEntry {
            provider,
            name: humanize(name),
            maker: infer_image_model_maker(provider.as_str(), &id).map(str::to_owned),
            id,
            accepts_reference_images: reference.is_some(),
            adapter: ImageModelAdapter::Replicate(ReplicateAdapter {
                reference_field: reference.map(|reference| reference.field),
                // Stored only when the schema disagrees with the field name's usual shape.
                reference_mode: reference
                    .filter(|reference| reference.mode != reference.field.usual_mode())
                    .map(|reference| reference.mode),
                max_references: reference.map(|reference| reference.max),
                input: None,
                // Community models only run by version, so keep the one the schema came from.
                version: latest
                    .and_then(|latest| latest.get("id"))
                    .and_then(Value::as_str)
                    .filter(|version| is_replicate_version(version))
                    .map(str::to_owned),
                aspect_ratios: replicate_aspect_ratios(schema),
            }),
        });
    }
    Ok(entries)
}

/// `fetchReplicateImageModels`.
pub async fn fetch_replicate_image_models(
    fetch: &dyn ImageFetch,
    key: Option<&str>,
    signal: &AbortSignal,
) -> Fetched<Vec<ImageCatalogEntry>> {
    let key = key.filter(|key| !key.is_empty()).ok_or_else(|| {
        CatalogFetchError::new(ImageGenerationErrorCode::KeyRequired, "Add a Replicate key to fetch its model list.")
    })?;
    let authorization = format!("Bearer {key}");
    parse_replicate_collection(
        &get_json(fetch, REPLICATE_TEXT_TO_IMAGE_COLLECTION_URL, "Replicate", Some(&authorization), signal).await?,
    )
}

/// `fetchImageModels`.
pub async fn fetch_image_models(
    provider: ImageGenerationProviderId,
    fetch: &dyn ImageFetch,
    key: Option<&str>,
    signal: &AbortSignal,
) -> Fetched<Vec<ImageCatalogEntry>> {
    match provider {
        ImageGenerationProviderId::Openrouter => fetch_open_router_image_models(fetch, signal).await,
        ImageGenerationProviderId::Fal => fetch_fal_image_models(fetch, key, signal).await,
        ImageGenerationProviderId::Replicate => fetch_replicate_image_models(fetch, key, signal).await,
    }
}
