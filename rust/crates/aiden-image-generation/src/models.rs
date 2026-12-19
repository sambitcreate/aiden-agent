//! The image half of Pi's model types (`ImageModel`, `ImagesContext`, `ImagesOptions`,
//! `AssistantImages`) and the API implementations the registry dispatches to.

use std::sync::Arc;

use aiden_json::Value;
use aiden_pi_ai::{ModelCost, StopReason, Usage};
use async_trait::async_trait;

use crate::abort::AbortSignal;

/// One thing a model reads or returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageModality {
    /// Text.
    Text,
    /// Images.
    Image,
}

/// `ImageModel<ImageApi>`.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageModel {
    /// Provider model id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// The API that runs it.
    pub api: String,
    /// The provider.
    pub provider: String,
    /// The API's base address.
    pub base_url: String,
    /// What it reads.
    pub input: Vec<ImageModality>,
    /// What it returns.
    pub output: Vec<ImageModality>,
    /// List prices; display and accounting only.
    pub cost: ModelCost,
    /// `inputLimits.images.maxPerRequest`.
    pub max_images_per_request: Option<u32>,
}

impl ImageModel {
    /// The model takes reference images.
    pub fn accepts_images(&self) -> bool {
        self.input.contains(&ImageModality::Image)
    }

    /// The model can return text beside its images.
    pub fn returns_text(&self) -> bool {
        self.output.contains(&ImageModality::Text)
    }
}

/// `ImageContent`: base64 bytes with their media type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageContent {
    /// The media type.
    pub mime_type: String,
    /// Standard base64.
    pub data: String,
}

/// One text or image item of a request or a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImagesItem {
    /// Text.
    Text(String),
    /// An image.
    Image(ImageContent),
}

/// `ImagesContext`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImagesContext {
    /// The prompt and its reference images.
    pub input: Vec<ImagesItem>,
}

impl ImagesContext {
    /// A prompt with reference images.
    pub fn new(prompt: impl Into<String>, references: impl IntoIterator<Item = ImageContent>) -> Self {
        let mut input = vec![ImagesItem::Text(prompt.into())];
        input.extend(references.into_iter().map(ImagesItem::Image));
        Self { input }
    }
}

/// Called once auth is resolved, immediately before the provider is contacted (Pi's
/// `transformHeaders`). An error ends the request without sending it.
pub type BeforeDispatch = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// `onPayload`: may replace the request body of an OpenAI-style API.
pub type OnPayload = Arc<dyn Fn(&Value, &ImageModel) -> Option<Value> + Send + Sync>;

/// `ImagesOptions`.
#[derive(Clone, Default)]
pub struct ImagesOptions {
    /// The resolved key; the registry fills it in.
    pub api_key: Option<String>,
    /// Stops the request.
    pub signal: AbortSignal,
    /// Overall limit in milliseconds.
    pub timeout_ms: Option<u64>,
    /// `metadata.aspectRatio`; anything but a known ratio is ignored.
    pub aspect_ratio: Option<String>,
    /// The last gate before dispatch.
    pub before_dispatch: Option<BeforeDispatch>,
    /// May replace the request body.
    pub on_payload: Option<OnPayload>,
}

impl std::fmt::Debug for ImagesOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImagesOptions")
            .field("timeout_ms", &self.timeout_ms)
            .field("aspect_ratio", &self.aspect_ratio)
            .finish_non_exhaustive()
    }
}

/// `AssistantImages`: an image request's outcome. Failures are values, never errors.
#[derive(Debug, Clone, PartialEq)]
pub struct AssistantImages {
    /// The API.
    pub api: String,
    /// The provider.
    pub provider: String,
    /// The model id.
    pub model: String,
    /// What came back.
    pub output: Vec<ImagesItem>,
    /// `stop`, `error` or `aborted`.
    pub stop_reason: StopReason,
    /// User-facing text of a failure.
    pub error_message: Option<String>,
    /// Reported usage.
    pub usage: Option<Usage>,
    /// The provider's id for the request.
    pub response_id: Option<String>,
    /// Epoch ms.
    pub timestamp: i64,
}

impl AssistantImages {
    /// A result with nothing in it yet.
    pub fn empty(model: &ImageModel, now: i64) -> Self {
        Self {
            api: model.api.clone(),
            provider: model.provider.clone(),
            model: model.id.clone(),
            output: Vec::new(),
            stop_reason: StopReason::Stop,
            error_message: None,
            usage: None,
            response_id: None,
            timestamp: now,
        }
    }

    /// `imageErrorResult`.
    pub fn failed(model: &ImageModel, now: i64, message: impl Into<String>, aborted: bool) -> Self {
        Self {
            stop_reason: if aborted { StopReason::Aborted } else { StopReason::Error },
            error_message: Some(message.into()),
            ..Self::empty(model, now)
        }
    }
}

/// `ProviderImages`: one image API. Never fails; a failure is in the result.
#[async_trait]
pub trait ImagesApi: Send + Sync {
    /// Run one request.
    async fn generate_images(
        &self,
        model: &ImageModel,
        context: &ImagesContext,
        options: &ImagesOptions,
    ) -> AssistantImages;
}
