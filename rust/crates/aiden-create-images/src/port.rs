//! Port of `renderer/shared/images/port.ts`: the provider-agnostic image generation contract. The
//! scheduler and executor depend on this, never on a provider.

use aiden_image_generation::abort::{AbortError, AbortSignal};
use aiden_pi_ai::types::Usage;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::schema::{ImageModelRef, default_image_model};

/// `ImageModelOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageModelOption {
    /// Provider id.
    pub provider: String,
    /// Provider name.
    pub provider_label: String,
    /// Model id.
    pub model: String,
    /// Model name.
    pub label: String,
    /// Whether it takes reference images.
    pub accepts_references: bool,
    /// Most reference images one request may carry, never above Aiden's 4. Present only when
    /// `accepts_references` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_references: Option<usize>,
    /// It can return text with its images.
    pub text_output: bool,
    /// The default chosen in Settings → Image Generation (`isDefault` is present only when true).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
    /// Maker slug for the model's logo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
}

/// One reference image's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceImage {
    /// Its MIME type.
    pub mime_type: String,
    /// Its bytes.
    pub bytes: Vec<u8>,
}

/// `ImageGenerationRequest`.
#[derive(Debug, Clone)]
pub struct ImageGenerationRequest {
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// The prompt.
    pub prompt: String,
    /// Reference images.
    pub references: Vec<ReferenceImage>,
    /// Stops the request.
    pub signal: AbortSignal,
}

/// `ImageGenerationFailureCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageGenerationFailureCode {
    /// Stopped.
    Aborted,
    /// The model is not available.
    UnknownModel,
    /// The references cannot be sent.
    ReferencesUnsupported,
    /// The claim was refused.
    RequestLimit,
    /// The provider failed.
    ProviderError,
    /// The output is unusable.
    OutputInvalid,
}

impl ImageGenerationFailureCode {
    /// The wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aborted => "aborted",
            Self::UnknownModel => "unknown-model",
            Self::ReferencesUnsupported => "references-unsupported",
            Self::RequestLimit => "request-limit",
            Self::ProviderError => "provider-error",
            Self::OutputInvalid => "output-invalid",
        }
    }
}

/// `GeneratedImage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedImage {
    /// Its MIME type.
    pub mime_type: String,
    /// Its bytes.
    pub bytes: Vec<u8>,
    /// Pixels.
    pub width: u32,
    /// Pixels.
    pub height: u32,
}

/// The `images` arm of `ImageGenerationResult`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GeneratedImages {
    /// The images kept.
    pub images: Vec<GeneratedImage>,
    /// True when the provider returned more images than the port keeps.
    pub truncated: bool,
    /// Text returned beside them.
    pub text: Option<String>,
    /// Reported usage.
    pub usage: Option<Usage>,
    /// The provider's response id.
    pub response_id: Option<String>,
}

/// The `failed` arm of `ImageGenerationResult` and `ImageGenerationPreflight`.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageGenerationFailure {
    /// The failure kind.
    pub code: ImageGenerationFailureCode,
    /// User-facing text.
    pub message: String,
    /// Reported usage of a request that was sent.
    pub usage: Option<Usage>,
}

/// `ImageGenerationResult`.
pub type ImageGenerationResult = Result<GeneratedImages, ImageGenerationFailure>;

/// Called once after local authentication, immediately before dispatch. False sends nothing.
pub type ClaimRequest = Box<dyn FnOnce() -> bool + Send>;

/// The `ready` arm of `ImageGenerationPreflight`.
#[async_trait]
pub trait PreparedImageRequest: Send {
    /// Claims once immediately before provider dispatch, then sends. A refused claim sends nothing.
    async fn send(self: Box<Self>, claim: Option<ClaimRequest>) -> ImageGenerationResult;
}

/// `ImageGenerationPreflight`: the local half of a request. A refusal here never reached a
/// provider, so it can never have been billed.
pub type ImageGenerationPreflight = Result<Box<dyn PreparedImageRequest>, ImageGenerationFailure>;

/// `ImageGenerationPort`.
#[async_trait]
pub trait ImageGenerationPort: Send + Sync {
    /// A registry that cannot load lists no models; only the caller's abort rejects.
    async fn list_models(&self, signal: Option<&AbortSignal>) -> Result<Vec<ImageModelOption>, AbortError>;

    /// Every local check that cannot involve the network. Sends nothing.
    async fn preflight(&self, request: ImageGenerationRequest) -> ImageGenerationPreflight;

    /// Preflight then send. Provider outcomes are results.
    async fn generate(&self, request: ImageGenerationRequest) -> ImageGenerationResult {
        self.preflight(request).await?.send(None).await
    }
}

/// `imageModelConsentLabel`: a catalog-fetched name is provider-supplied, so the model id is added
/// whenever it differs from the display name.
pub fn image_model_consent_label(option: &ImageModelOption) -> String {
    if option.label == option.model { option.model.clone() } else { format!("{} ({})", option.label, option.model) }
}

/// `pickDefaultImageModel` with its usual preference, Nano Banana 2.
pub fn pick_default_image_model(models: &[ImageModelOption]) -> Option<ImageModelRef> {
    pick_preferred_image_model(models, &default_image_model())
}

/// `pickDefaultImageModel`: the Settings default, else `preferred`, else the first configured model.
pub fn pick_preferred_image_model(models: &[ImageModelOption], preferred: &ImageModelRef) -> Option<ImageModelRef> {
    models
        .iter()
        .find(|option| option.is_default)
        .or_else(|| models.iter().find(|option| option.provider == preferred.provider && option.model == preferred.id))
        .or_else(|| models.first())
        .map(|option| ImageModelRef::new(&option.provider, &option.model))
}
