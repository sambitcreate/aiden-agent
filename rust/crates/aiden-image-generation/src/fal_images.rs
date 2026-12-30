//! Port of `main/services/image-generation/fal-images.ts`: fal queue image generation for the
//! Aiden-owned image API "fal-images". Never fails; a failure is in the result.

use std::sync::Arc;

use aiden_core::utf16_prefix;
use aiden_json::{Object, Value};
use async_trait::async_trait;
use url::Url;

use crate::adapter_core::{
    AdapterDeps, AdapterError, MAX_PROVIDER_JSON_BYTES, NO_REFERENCES, RequestScope, collect_output, data_uri,
    failure_result, has_credentials, http_failure, is_https_origin, json_request, prompt_from_context, read_json,
    reference_bytes, reference_limit_error, references_from_context, requested_aspect_ratio, with_poll_retries,
};
use crate::aspect_ratio::{FalAspectRatioInput, fal_aspect_ratio_input};
use crate::http::FetchRequest;
pub use crate::ids::is_fal_endpoint_id;
use crate::models::{AssistantImages, ImageModel, ImagesApi, ImagesContext, ImagesItem, ImagesOptions};
use crate::types::{FalAdapter, FalReferenceField};

/// `FAL_IMAGES_API`.
pub const FAL_IMAGES_API: &str = "fal-images";
/// `FAL_QUEUE_ORIGIN`.
pub const FAL_QUEUE_ORIGIN: &str = "https://queue.fal.run";
const FAL_QUEUE_HOST: &str = "queue.fal.run";
const FAL_MEDIA: &str = "fal.media";
const PROVIDER: &str = "fal";
/// `FAL_INLINE_REFERENCE_BYTES`: fal takes references inline as data URIs; their decoded total
/// must stay within this.
pub const FAL_INLINE_REFERENCE_BYTES: usize = 8 * 1024 * 1024;
/// `FAL_REFERENCES_TOO_LARGE`.
pub const FAL_REFERENCES_TOO_LARGE: &str = "These reference images are too large for fal; use smaller images.";
/// `sync_mode` returns images inline: the 8 MiB output budget plus base64 overhead.
const MAX_RESULT_BYTES: usize = 12 * 1024 * 1024;

/// Curated, fetched or custom metadata for a model id.
pub type FalMetadata = Arc<dyn Fn(&str) -> Option<FalAdapter> + Send + Sync>;

/// `falImagesApi`.
#[derive(Clone)]
pub struct FalImagesApi {
    deps: AdapterDeps,
    metadata: FalMetadata,
}

fn queue_url(value: Option<&Value>) -> Result<String, AdapterError> {
    let unexpected = || AdapterError::new("fal returned an unexpected queue address.");
    let url = value.and_then(Value::as_str).and_then(|value| Url::parse(value).ok()).ok_or_else(unexpected)?;
    if !is_https_origin(&url, FAL_QUEUE_HOST) || has_credentials(&url) {
        return Err(unexpected());
    }
    Ok(url.into())
}

fn output_sources(value: &Value) -> Result<Vec<String>, AdapterError> {
    let unreadable = || AdapterError::new("fal returned output Aiden can't read.");
    let images = value.get("images").and_then(Value::as_array).ok_or_else(unreadable)?;
    images
        .iter()
        .map(|image| image.get("url").and_then(Value::as_str).map(str::to_owned).ok_or_else(unreadable))
        .collect()
}

/// The endpoint and body for one request.
fn submission(
    meta: &FalAdapter,
    context: &ImagesContext,
    options: &ImagesOptions,
) -> Result<(String, Object), AdapterError> {
    let prompt = prompt_from_context(context);
    if prompt.is_empty() {
        return Err(AdapterError::new("Describe the image to generate."));
    }
    let references = references_from_context(context);
    let mut body = Object::new();
    body.insert("prompt", prompt.into());
    body.insert("num_images", 1_i32.into());
    body.insert("sync_mode", true.into());
    match fal_aspect_ratio_input(meta.aspect_ratio.as_ref(), requested_aspect_ratio(options)) {
        Some(FalAspectRatioInput::AspectRatio(ratio)) => {
            body.insert("aspect_ratio", ratio.as_str().into());
        }
        Some(FalAspectRatioInput::ImageSizePreset(preset)) => {
            body.insert("image_size", preset.into());
        }
        Some(FalAspectRatioInput::ImageSizeCustom { width, height }) => {
            body.insert("image_size", aiden_json::json!({ "width": width, "height": height }));
        }
        None => {}
    }
    let mut endpoint = &meta.text_endpoint;
    if !references.is_empty() {
        endpoint = meta.edit_endpoint.as_ref().ok_or_else(|| AdapterError::new(NO_REFERENCES))?;
        let field = meta.reference_field.unwrap_or(FalReferenceField::ImageUrls);
        let single = field == FalReferenceField::ImageUrl;
        let max = if single { 1 } else { meta.max_references.unwrap_or(4).max(1) as usize };
        if references.len() > max {
            return Err(reference_limit_error(max));
        }
        if reference_bytes(&references) > FAL_INLINE_REFERENCE_BYTES {
            return Err(AdapterError::new(FAL_REFERENCES_TOO_LARGE));
        }
        let mut values = references.iter().map(|image| Value::from(data_uri(image)));
        let value = if single { values.next().unwrap_or(Value::Null) } else { Value::Array(values.collect()) };
        body.insert(field.as_str(), value);
    }
    if !is_fal_endpoint_id(endpoint) {
        return Err(AdapterError::new("This fal model id isn't valid."));
    }
    Ok((endpoint.clone(), body))
}

impl FalImagesApi {
    /// The API over a network and the registered models' metadata.
    pub fn new(deps: AdapterDeps, metadata: FalMetadata) -> Self {
        Self { deps, metadata }
    }

    async fn get(
        &self,
        scope: &RequestScope,
        url: &str,
        authorization: &str,
    ) -> Result<crate::http::FetchResponse, AdapterError> {
        let request = FetchRequest::get(url, &scope.signal).header("authorization", authorization);
        let response = scope.fetch(request).await?;
        if response.ok() { Ok(response) } else { Err(http_failure(response, PROVIDER, &scope.signal).await) }
    }

    async fn run(
        &self,
        scope: &RequestScope,
        key: &str,
        model: &ImageModel,
        context: &ImagesContext,
        options: &ImagesOptions,
        state: &mut Submitted,
    ) -> Result<Vec<ImagesItem>, AdapterError> {
        if key.is_empty() {
            return Err(AdapterError::new("Add a fal key in Settings → Web & Media → Image Generation."));
        }
        let meta =
            (self.metadata)(&model.id).ok_or_else(|| AdapterError::new("This fal model isn't set up in Aiden."))?;
        let (endpoint, body) = submission(&meta, context, options)?;
        let authorization = format!("Key {key}");
        let request = json_request("POST", format!("{FAL_QUEUE_ORIGIN}/{endpoint}"), body, &scope.signal)
            .header("authorization", authorization.as_str())
            .header("x-fal-store-io", "0");
        let submitted = scope.fetch(request).await?;
        if !submitted.ok() {
            return Err(http_failure(submitted, PROVIDER, &scope.signal).await);
        }
        let queued = read_json(submitted, PROVIDER, &scope.signal, MAX_PROVIDER_JSON_BYTES).await?;
        state.cancel_url = Some(queue_url(queued.get("cancel_url"))?);
        let status_url = queue_url(queued.get("status_url"))?;
        let response_url = queue_url(queued.get("response_url"))?;
        state.request_id = queued.get("request_id").and_then(Value::as_str).map(|id| utf16_prefix(id, 128).to_owned());

        let interval = self.deps.poll_interval();
        loop {
            let status = with_poll_retries(scope, interval, || async {
                let polled = self.get(scope, &status_url, &authorization).await?;
                let body = read_json(polled, PROVIDER, &scope.signal, MAX_PROVIDER_JSON_BYTES).await?;
                Ok(body.get("status").and_then(Value::as_str).map(str::to_owned))
            })
            .await?;
            match status.as_deref() {
                Some("COMPLETED") => break,
                Some("IN_QUEUE" | "IN_PROGRESS") => scope.sleep(interval).await?,
                _ => return Err(AdapterError::new("fal returned an unexpected status.")),
            }
        }
        state.cancel_url = None;

        let finished = with_poll_retries(scope, interval, || self.get(scope, &response_url, &authorization)).await?;
        let payload = read_json(finished, PROVIDER, &scope.signal, MAX_RESULT_BYTES).await?;
        collect_output(scope, &output_sources(&payload)?, PROVIDER, FAL_MEDIA).await
    }
}

/// What a submitted request left behind.
#[derive(Default)]
struct Submitted {
    /// Set while the queued request still has to be cancelled.
    cancel_url: Option<String>,
    request_id: Option<String>,
}

#[async_trait]
impl ImagesApi for FalImagesApi {
    async fn generate_images(
        &self,
        model: &ImageModel,
        context: &ImagesContext,
        options: &ImagesOptions,
    ) -> AssistantImages {
        let scope = RequestScope::new(options, &self.deps);
        let key = options.api_key.as_deref().unwrap_or_default().trim();
        let mut state = Submitted::default();
        let outcome = self.run(&scope, key, model, context, options, &mut state).await;
        let mut result = AssistantImages::empty(model, self.deps.clock.now_ms());
        result.response_id = state.request_id;
        match outcome {
            Ok(output) => AssistantImages { output, ..result },
            Err(error) => {
                // A submitted, unfinished request keeps billing until cancelled.
                if let Some(url) = state.cancel_url {
                    scope.cancel("PUT", url, format!("Key {key}")).await;
                }
                failure_result(result, error, PROVIDER, &scope, key)
            }
        }
    }
}
