//! Port of `main/services/image-generation/replicate-images.ts`: Replicate image generation for
//! the Aiden-owned image API "replicate-images". Never fails; a failure is in the result.

use std::sync::Arc;

use aiden_json::{Object, Value};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use url::Url;

use crate::adapter_core::{
    AdapterDeps, AdapterError, MAX_PROVIDER_JSON_BYTES, NO_REFERENCES, RequestScope, collect_output, data_uri,
    failure_result, http_failure, is_https_origin, json_request, prompt_from_context, provider_detail, read_json,
    reference_limit_error, references_from_context, requested_aspect_ratio, with_poll_retries,
};
use crate::http::{FetchBody, FetchRequest, FetchResponse};
use crate::ids::{encode_uri_component, is_alphanumeric, is_replicate_id, is_replicate_version};
use crate::image_output::base64_byte_length;
use crate::models::{AssistantImages, ImageContent, ImageModel, ImagesApi, ImagesContext, ImagesItem, ImagesOptions};
use crate::types::{ReplicateAdapter, ReplicateReferenceMode};

/// `REPLICATE_IMAGES_API`.
pub const REPLICATE_IMAGES_API: &str = "replicate-images";
/// `REPLICATE_API_BASE`.
pub const REPLICATE_API_BASE: &str = "https://api.replicate.com/v1";
const REPLICATE_API_HOST: &str = "api.replicate.com";
const REPLICATE_DELIVERY: &str = "replicate.delivery";
const PROVIDER: &str = "Replicate";
/// `REPLICATE_INLINE_REFERENCE_BYTES`: references at or under this many bytes go inline as data
/// URIs.
pub const REPLICATE_INLINE_REFERENCE_BYTES: usize = 256 * 1024;

/// Curated, fetched or custom metadata for a model id.
pub type ReplicateMetadata = Arc<dyn Fn(&str) -> Option<ReplicateAdapter> + Send + Sync>;

/// `replicateImagesApi`.
#[derive(Clone)]
pub struct ReplicateImagesApi {
    deps: AdapterDeps,
    metadata: ReplicateMetadata,
}

struct Prediction {
    id: String,
    status: String,
    output: Value,
    error: Value,
}

fn parse_prediction(body: &Value) -> Result<Prediction, AdapterError> {
    let text = |name: &str| body.get(name).and_then(Value::as_str);
    match (text("id"), text("status")) {
        (Some(id), Some(status)) if is_alphanumeric(id, 64) => Ok(Prediction {
            id: id.to_owned(),
            status: status.to_owned(),
            output: body.get("output").cloned().unwrap_or(Value::Null),
            error: body.get("error").cloned().unwrap_or(Value::Null),
        }),
        _ => Err(AdapterError::new("Replicate returned an unexpected prediction.")),
    }
}

fn output_sources(output: &Value) -> Result<Vec<String>, AdapterError> {
    let sources = match (output.as_str(), output.as_array()) {
        (Some(source), _) => Some(vec![source.to_owned()]),
        (None, Some(list)) => list.iter().map(|entry| entry.as_str().map(str::to_owned)).collect(),
        (None, None) => None,
    };
    sources.ok_or_else(|| AdapterError::new("Replicate returned output Aiden can't read."))
}

fn is_terminal(status: &str) -> bool {
    matches!(status, "succeeded" | "failed" | "canceled" | "aborted")
}

/// One generation: its scope and key.
struct Call<'a> {
    scope: &'a RequestScope,
    authorization: String,
}

impl Call<'_> {
    /// Send, and turn a non-2xx answer into its error.
    async fn ok(&self, request: FetchRequest) -> Result<FetchResponse, AdapterError> {
        let response = self.send(request).await?;
        if response.ok() { Ok(response) } else { Err(http_failure(response, PROVIDER, &self.scope.signal).await) }
    }

    async fn send(&self, request: FetchRequest) -> Result<FetchResponse, AdapterError> {
        self.scope.fetch(request.header("authorization", self.authorization.as_str())).await
    }

    async fn json(&self, response: FetchResponse) -> Result<Value, AdapterError> {
        read_json(response, PROVIDER, &self.scope.signal, MAX_PROVIDER_JSON_BYTES).await
    }

    async fn upload_reference(&self, image: &ImageContent) -> Result<String, AdapterError> {
        let refused = || AdapterError::new("Replicate didn't accept the reference image.");
        let extension = image.mime_type.split('/').nth(1).unwrap_or("bin");
        let body = FetchBody::File {
            field: "content",
            file_name: format!("reference.{extension}"),
            content_type: image.mime_type.clone(),
            bytes: STANDARD.decode(&image.data).map_err(|_| refused())?,
        };
        let request = FetchRequest::new("POST", format!("{REPLICATE_API_BASE}/files"), body, &self.scope.signal);
        let answer = self.json(self.ok(request).await?).await?;
        let url = answer.get("urls").and_then(|urls| urls.get("get")).and_then(Value::as_str).ok_or_else(refused)?;
        let url = Url::parse(url).map_err(|_| refused())?;
        if !is_https_origin(&url, REPLICATE_API_HOST) {
            return Err(AdapterError::new("Replicate returned an unexpected file address."));
        }
        Ok(url.into())
    }

    async fn reference_value(&self, image: &ImageContent) -> Result<String, AdapterError> {
        if base64_byte_length(&image.data) <= REPLICATE_INLINE_REFERENCE_BYTES {
            Ok(data_uri(image))
        } else {
            self.upload_reference(image).await
        }
    }

    async fn latest_version(&self, model_path: &str) -> Result<String, AdapterError> {
        let response = self.ok(FetchRequest::get(model_path, &self.scope.signal)).await?;
        let body = self.json(response).await?;
        body.get("latest_version")
            .and_then(|version| version.get("id"))
            .and_then(Value::as_str)
            .filter(|version| is_replicate_version(version))
            .map(str::to_owned)
            .ok_or_else(|| AdapterError::new("Replicate doesn't have a runnable version of this model."))
    }

    async fn create(&self, url: String, body: Object) -> Result<FetchResponse, AdapterError> {
        self.send(json_request("POST", url, body, &self.scope.signal).header("prefer", "wait=60")).await
    }

    async fn create_by_version(&self, version: &str, input: Object) -> Result<FetchResponse, AdapterError> {
        let mut body = Object::new();
        body.insert("version", version.into());
        body.insert("input", Value::Object(input));
        self.create(format!("{REPLICATE_API_BASE}/predictions"), body).await
    }

    /// The prediction's input: fixed inputs, prompt, shape and references.
    async fn input(
        &self,
        meta: &ReplicateAdapter,
        context: &ImagesContext,
        options: &ImagesOptions,
    ) -> Result<Object, AdapterError> {
        let prompt = prompt_from_context(context);
        if prompt.is_empty() {
            return Err(AdapterError::new("Describe the image to generate."));
        }
        let references = references_from_context(context);
        let mut input = meta.input.clone().unwrap_or_default();
        input.insert("prompt", prompt.into());
        if let Some(ratio) = requested_aspect_ratio(options)
            && meta.aspect_ratios.as_ref().is_some_and(|ratios| ratios.contains(&ratio))
        {
            input.insert("aspect_ratio", ratio.as_str().into());
        }
        if references.is_empty() {
            return Ok(input);
        }
        let field = meta.reference_field.ok_or_else(|| AdapterError::new(NO_REFERENCES))?;
        let single = meta.reference_mode() == Some(ReplicateReferenceMode::Single);
        let max = if single { 1 } else { meta.max_references.unwrap_or(4).max(1) as usize };
        if references.len() > max {
            return Err(reference_limit_error(max));
        }
        let mut values = Vec::new();
        for image in references {
            values.push(Value::from(self.reference_value(image).await?));
        }
        let value = if single { values.into_iter().next().unwrap_or(Value::Null) } else { Value::Array(values) };
        input.insert(field.as_str(), value);
        Ok(input)
    }
}

/// What a submitted request left behind.
#[derive(Default)]
struct Submitted {
    /// Set while the prediction still has to be cancelled.
    unfinished: Option<String>,
    prediction_id: Option<String>,
}

impl ReplicateImagesApi {
    /// The API over a network and the registered models' metadata.
    pub fn new(deps: AdapterDeps, metadata: ReplicateMetadata) -> Self {
        Self { deps, metadata }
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
            return Err(AdapterError::new("Add a Replicate key in Settings → Web & Media → Image Generation."));
        }
        let (owner, name) = model
            .id
            .split_once('/')
            .filter(|_| is_replicate_id(&model.id))
            .ok_or_else(|| AdapterError::new("This Replicate model id isn't valid."))?;
        let meta = (self.metadata)(&model.id).unwrap_or_default();
        let call = Call { scope, authorization: format!("Bearer {key}") };
        let input = call.input(&meta, context, options).await?;

        let model_path =
            format!("{REPLICATE_API_BASE}/models/{}/{}", encode_uri_component(owner), encode_uri_component(name));
        let created = match meta.version.as_deref().filter(|version| is_replicate_version(version)) {
            Some(version) => call.create_by_version(version, input).await?,
            None => {
                let mut body = Object::new();
                body.insert("input", Value::Object(input.clone()));
                let created = call.create(format!("{model_path}/predictions"), body).await?;
                // Only official models run by name; a community model needs its version.
                if created.status == 404 {
                    drop(created);
                    let version = call.latest_version(&model_path).await?;
                    call.create_by_version(&version, input).await?
                } else {
                    created
                }
            }
        };
        if !created.ok() {
            return Err(http_failure(created, PROVIDER, &scope.signal).await);
        }
        let mut prediction = parse_prediction(&call.json(created).await?)?;
        state.unfinished = Some(prediction.id.clone());
        state.prediction_id = Some(prediction.id.clone());

        let interval = self.deps.poll_interval();
        while !is_terminal(&prediction.status) {
            if !matches!(prediction.status.as_str(), "starting" | "processing") {
                return Err(AdapterError::new("Replicate returned an unexpected status."));
            }
            scope.sleep(interval).await?;
            let id = prediction.id;
            let url = format!("{REPLICATE_API_BASE}/predictions/{id}");
            prediction = with_poll_retries(scope, interval, || async {
                let polled = call.ok(FetchRequest::get(url.as_str(), &scope.signal)).await?;
                let next = parse_prediction(&call.json(polled).await?)?;
                if next.id != id {
                    return Err(AdapterError::new("Replicate returned an unexpected prediction."));
                }
                Ok(next)
            })
            .await?;
        }
        // A finished prediction has nothing left to cancel.
        state.unfinished = None;

        match prediction.status.as_str() {
            "failed" => Err(AdapterError::new(match provider_detail(&prediction.error) {
                Some(detail) => format!("Replicate couldn't generate this image: {detail}"),
                None => "Replicate couldn't generate this image.".to_owned(),
            })),
            "canceled" | "aborted" => Err(AdapterError::new("Replicate cancelled this prediction.")),
            _ => collect_output(scope, &output_sources(&prediction.output)?, PROVIDER, REPLICATE_DELIVERY).await,
        }
    }
}

#[async_trait]
impl ImagesApi for ReplicateImagesApi {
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
        result.response_id = state.prediction_id;
        match outcome {
            Ok(output) => AssistantImages { output, ..result },
            Err(error) => {
                // A submitted, unfinished prediction keeps billing until cancelled.
                if let Some(id) = state.unfinished {
                    let url = format!("{REPLICATE_API_BASE}/predictions/{id}/cancel");
                    scope.cancel("POST", url, format!("Bearer {key}")).await;
                }
                failure_result(result, error, PROVIDER, &scope, key)
            }
        }
    }
}
