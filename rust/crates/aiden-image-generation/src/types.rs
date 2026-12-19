//! Port of `renderer/shared/image-generation/types.ts`: the contract shared by Settings → Image
//! Generation and the image registry.

use aiden_json::Object;
use serde::{Deserialize, Serialize};

use crate::aspect_ratio::{FalAspectRatioSupport, ImageAspectRatio};

/// `ImageGenerationProviderId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageGenerationProviderId {
    /// OpenRouter.
    Openrouter,
    /// Replicate.
    Replicate,
    /// fal.
    Fal,
}

/// `IMAGE_GENERATION_PROVIDER_IDS`.
pub const IMAGE_GENERATION_PROVIDER_IDS: [ImageGenerationProviderId; 3] =
    [ImageGenerationProviderId::Openrouter, ImageGenerationProviderId::Replicate, ImageGenerationProviderId::Fal];

impl ImageGenerationProviderId {
    /// The wire id.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Openrouter => "openrouter",
            Self::Replicate => "replicate",
            Self::Fal => "fal",
        }
    }

    /// `IMAGE_GENERATION_PROVIDER_NAMES`.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Openrouter => "OpenRouter",
            Self::Replicate => "Replicate",
            Self::Fal => "fal",
        }
    }

    /// `isImageGenerationProviderId` as a parse.
    pub fn parse(value: &str) -> Option<Self> {
        IMAGE_GENERATION_PROVIDER_IDS.into_iter().find(|id| id.as_str() == value)
    }
}

/// `ReplicateReferenceField`: Replicate input fields that carry reference images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplicateReferenceField {
    /// `image_input`.
    ImageInput,
    /// `images`.
    Images,
    /// `input_images`.
    InputImages,
    /// `image`.
    Image,
    /// `input_image`.
    InputImage,
    /// `subject_reference`.
    SubjectReference,
}

/// The keys of `REPLICATE_REFERENCE_FIELDS`, in order.
pub const REPLICATE_REFERENCE_FIELDS: [ReplicateReferenceField; 6] = [
    ReplicateReferenceField::ImageInput,
    ReplicateReferenceField::Images,
    ReplicateReferenceField::InputImages,
    ReplicateReferenceField::Image,
    ReplicateReferenceField::InputImage,
    ReplicateReferenceField::SubjectReference,
];

impl ReplicateReferenceField {
    /// The input field name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ImageInput => "image_input",
            Self::Images => "images",
            Self::InputImages => "input_images",
            Self::Image => "image",
            Self::InputImage => "input_image",
            Self::SubjectReference => "subject_reference",
        }
    }

    /// The field named `value`.
    pub fn parse(value: &str) -> Option<Self> {
        REPLICATE_REFERENCE_FIELDS.into_iter().find(|field| field.as_str() == value)
    }

    /// `REPLICATE_REFERENCE_FIELDS[field]`: how many images the field usually holds.
    pub const fn usual_mode(self) -> ReplicateReferenceMode {
        match self {
            Self::ImageInput | Self::Images | Self::InputImages => ReplicateReferenceMode::Array,
            Self::Image | Self::InputImage | Self::SubjectReference => ReplicateReferenceMode::Single,
        }
    }
}

/// `ReplicateReferenceMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplicateReferenceMode {
    /// The field takes a list.
    Array,
    /// The field takes one image.
    Single,
}

impl ReplicateReferenceMode {
    /// The mode named `value`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "array" => Some(Self::Array),
            "single" => Some(Self::Single),
            _ => None,
        }
    }
}

/// `FalReferenceField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FalReferenceField {
    /// `image_urls`.
    ImageUrls,
    /// `image_url`.
    ImageUrl,
}

impl FalReferenceField {
    /// The input field name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ImageUrls => "image_urls",
            Self::ImageUrl => "image_url",
        }
    }

    /// The field named `value`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "image_urls" => Some(Self::ImageUrls),
            "image_url" => Some(Self::ImageUrl),
            _ => None,
        }
    }
}

/// `MAX_IMAGE_REFERENCES`: most reference images any adapter sends in one request.
pub const MAX_IMAGE_REFERENCES: usize = 14;

/// The `openrouter` arm of `ImageModelAdapter`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenRouterAdapter {
    /// The model can also return text alongside images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_output: Option<bool>,
}

/// The `replicate` arm of `ImageModelAdapter`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplicateAdapter {
    /// The input field that carries reference images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_field: Option<ReplicateReferenceField>,
    /// Whether the field takes a list or one image, when it differs from the field's usual shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_mode: Option<ReplicateReferenceMode>,
    /// Most reference images in one request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_references: Option<u32>,
    /// Extra fixed inputs sent with every prediction (strings, numbers and booleans).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Object>,
    /// A pinned model version: community models run only through `POST /v1/predictions` with one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Ratios the model accepts on `aspect_ratio`; absent means the field is never sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_ratios: Option<Vec<ImageAspectRatio>>,
}

impl ReplicateAdapter {
    /// `replicateReferenceMode`: the model's own mode, else the field's usual one.
    pub fn reference_mode(&self) -> Option<ReplicateReferenceMode> {
        let field = self.reference_field?;
        Some(self.reference_mode.unwrap_or(field.usual_mode()))
    }
}

/// The `fal` arm of `ImageModelAdapter`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FalAdapter {
    /// Endpoint for text-to-image.
    pub text_endpoint: String,
    /// Endpoint used when reference images are present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_endpoint: Option<String>,
    /// The input field that carries reference images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_field: Option<FalReferenceField>,
    /// Most reference images in one request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_references: Option<u32>,
    /// How the model takes a requested shape; absent means it is never sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<FalAspectRatioSupport>,
}

/// `ImageModelAdapter`: per-provider request metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ImageModelAdapter {
    /// OpenRouter chat completions.
    Openrouter(OpenRouterAdapter),
    /// A Replicate `owner/name`.
    Replicate(ReplicateAdapter),
    /// A fal logical model: a text endpoint and an optional edit endpoint.
    Fal(FalAdapter),
}

/// `ImageCatalogEntry`: one curated, fetched or custom image model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageCatalogEntry {
    /// The provider that runs it.
    pub provider: ImageGenerationProviderId,
    /// Provider model id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Logo slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
    /// Whether the model takes reference images.
    pub accepts_reference_images: bool,
    /// How requests are built.
    pub adapter: ImageModelAdapter,
}

/// `ImageModelOrigin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageModelOrigin {
    /// Bundled with Aiden.
    Curated,
    /// From Fetch latest models.
    Fetched,
    /// Added by the user.
    Custom,
}

/// `ImageModelRef` of the image-generation settings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageModelRef {
    /// The provider.
    pub provider: ImageGenerationProviderId,
    /// The model id.
    pub id: String,
}

/// Where a connected key comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageKeySource {
    /// Saved in the encrypted credential store.
    Stored,
    /// From the provider's `AIDEN_IMAGE_*` variable.
    Env,
}

/// `ImageGenerationKeyStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageGenerationKeyStatus {
    /// A key is available.
    pub connected: bool,
    /// Where it comes from.
    pub source: Option<ImageKeySource>,
}

/// `ImageGenerationProviderView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenerationProviderView {
    /// The provider.
    pub id: ImageGenerationProviderId,
    /// Display name.
    pub name: String,
    /// Key presence; never the key.
    pub key: ImageGenerationKeyStatus,
    /// Epoch ms of the last successful Fetch latest models.
    pub fetched_at: Option<i64>,
    /// How many models that fetch returned.
    pub fetched_count: usize,
    /// Replicate's catalog needs a key; OpenRouter and fal do not.
    pub fetch_requires_key: bool,
}

/// `ImageGenerationModelView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenerationModelView {
    /// The provider.
    pub provider: ImageGenerationProviderId,
    /// The model id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Logo slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
    /// Whether the model takes reference images.
    pub accepts_reference_images: bool,
    /// Whether the user has it turned on.
    pub enabled: bool,
    /// Where the entry comes from.
    pub origin: ImageModelOrigin,
}

/// `ImageGenerationState`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenerationState {
    /// The three providers.
    pub providers: Vec<ImageGenerationProviderView>,
    /// Every listed model.
    pub models: Vec<ImageGenerationModelView>,
    /// The stored default, kept even while it is disabled or its key is missing.
    pub default_model: Option<ImageModelRef>,
}

/// The default model in an [`ImageGenerationSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageGenerationSnapshotModel {
    /// The provider.
    pub provider: ImageGenerationProviderId,
    /// The model id.
    pub id: String,
    /// The curated name, otherwise the model id: safe for a system prompt.
    pub name: String,
}

/// `ImageGenerationSnapshot`: whether any image model can run, and the one to preselect.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenerationSnapshot {
    /// Any image model can run.
    pub available: bool,
    /// The model to preselect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<ImageGenerationSnapshotModel>,
}

/// `ImageGenerationSetKeyRequest`.
#[derive(Clone, PartialEq, Eq)]
pub struct ImageGenerationSetKeyRequest {
    /// The provider.
    pub provider: ImageGenerationProviderId,
    /// The key as typed.
    pub key: String,
}

impl std::fmt::Debug for ImageGenerationSetKeyRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageGenerationSetKeyRequest").field("provider", &self.provider).finish_non_exhaustive()
    }
}

/// `ImageGenerationSetModelEnabledRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageGenerationSetModelEnabledRequest {
    /// The provider.
    pub provider: ImageGenerationProviderId,
    /// The model id.
    pub id: String,
    /// The new choice.
    pub enabled: bool,
}

/// `ImageGenerationAddCustomModelRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageGenerationAddCustomModelRequest {
    /// The provider.
    pub provider: ImageGenerationProviderId,
    /// OpenRouter model id, Replicate `owner/name`, or fal text endpoint id.
    pub id: String,
    /// Display name.
    pub name: Option<String>,
    /// OpenRouter only: the model takes reference images as input.
    pub accepts_reference_images: Option<bool>,
    /// Replicate or fal: the input field that carries reference images.
    pub reference_field: Option<String>,
    /// fal only: endpoint used when reference images are present.
    pub edit_endpoint: Option<String>,
}

impl ImageGenerationAddCustomModelRequest {
    /// A request naming only a model.
    pub fn new(provider: ImageGenerationProviderId, id: impl Into<String>) -> Self {
        Self {
            provider,
            id: id.into(),
            name: None,
            accepts_reference_images: None,
            reference_field: None,
            edit_endpoint: None,
        }
    }
}

/// `ImageGenerationErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageGenerationErrorCode {
    /// The request is malformed or not allowed.
    InvalidRequest,
    /// The typed key is malformed.
    InvalidKey,
    /// The action needs a key.
    KeyRequired,
    /// The model is not listed.
    UnknownModel,
    /// The provider could not be reached.
    NetworkError,
    /// The provider refused the key.
    RejectedKey,
    /// The provider's catalog is unusable.
    InvalidCatalog,
    /// Settings could not be saved.
    StorageError,
}

impl ImageGenerationErrorCode {
    /// The wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::InvalidKey => "invalid_key",
            Self::KeyRequired => "key_required",
            Self::UnknownModel => "unknown_model",
            Self::NetworkError => "network_error",
            Self::RejectedKey => "rejected_key",
            Self::InvalidCatalog => "invalid_catalog",
            Self::StorageError => "storage_error",
        }
    }
}

/// `ImageGenerationActionResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageGenerationActionResult {
    /// The new state.
    Ok {
        /// The redacted settings state.
        state: ImageGenerationState,
    },
    /// A safe, known failure.
    Err {
        /// The failure kind.
        code: ImageGenerationErrorCode,
        /// User-facing text.
        message: String,
    },
}

/// `IMAGE_GENERATION_LIMITS`.
pub mod limits {
    /// Shortest key, in UTF-16 units.
    pub const MIN_KEY_LENGTH: usize = 8;
    /// Longest key.
    pub const MAX_KEY_LENGTH: usize = 512;
    /// Longest model id.
    pub const MAX_MODEL_ID_LENGTH: usize = 200;
    /// Longest model name.
    pub const MAX_MODEL_NAME_LENGTH: usize = 120;
    /// Most custom models per provider.
    pub const MAX_CUSTOM_MODELS_PER_PROVIDER: usize = 50;
    /// Most fetched models per provider.
    pub const MAX_FETCHED_MODELS_PER_PROVIDER: usize = 500;
    /// Most enable choices one bulk request may carry.
    pub const MAX_BULK_MODEL_CHANGES: usize = 2000;
}
