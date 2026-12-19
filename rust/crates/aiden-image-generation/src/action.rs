//! Port of `main/services/image-generation/action.ts`: run one settings action; only safe, known
//! messages ever reach the UI.

use crate::error::ImageRuntimeError;
use crate::types::{ImageGenerationActionResult, ImageGenerationErrorCode, ImageGenerationState};

/// `INVALID_IMAGE_GENERATION_REQUEST`.
pub const INVALID_IMAGE_GENERATION_REQUEST: &str = "Invalid Image Generation request.";

/// `runImageGenerationAction`. `on_unexpected` receives failures whose text is not safe to show.
pub async fn run_image_generation_action(
    operation: impl Future<Output = Result<ImageGenerationState, ImageRuntimeError>>,
    on_unexpected: impl FnOnce(&ImageRuntimeError),
) -> ImageGenerationActionResult {
    match operation.await {
        Ok(state) => ImageGenerationActionResult::Ok { state },
        Err(ImageRuntimeError::Known(error)) => {
            ImageGenerationActionResult::Err { code: error.code, message: error.message }
        }
        Err(error) => {
            on_unexpected(&error);
            ImageGenerationActionResult::Err {
                code: ImageGenerationErrorCode::StorageError,
                message: "Aiden couldn't save your Image Generation settings.".to_owned(),
            }
        }
    }
}
