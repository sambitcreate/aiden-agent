//! The errors an image-generation action can end with.

use aiden_fs::StoreError;
use aiden_secrets::SecretsError;

use crate::abort::AbortError;
use crate::types::ImageGenerationErrorCode;

/// `ImageGenerationError`: a safe, known failure with text for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ImageGenerationError {
    /// The failure kind.
    pub code: ImageGenerationErrorCode,
    /// User-facing text.
    pub message: String,
}

impl ImageGenerationError {
    /// A failure of kind `code`.
    pub fn new(code: ImageGenerationErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// Anything the runtime can fail with.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImageRuntimeError {
    /// A known failure, safe to show.
    #[error(transparent)]
    Known(#[from] ImageGenerationError),
    /// The caller stopped waiting.
    #[error(transparent)]
    Aborted(#[from] AbortError),
    /// A storage or credential failure. The text may name paths, so it is only for diagnostics.
    #[error("{0}")]
    Unexpected(String),
}

impl From<StoreError> for ImageRuntimeError {
    fn from(error: StoreError) -> Self {
        Self::Unexpected(error.to_string())
    }
}

impl From<SecretsError> for ImageRuntimeError {
    fn from(error: SecretsError) -> Self {
        Self::Unexpected(error.to_string())
    }
}
