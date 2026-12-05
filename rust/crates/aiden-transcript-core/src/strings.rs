//! Fixed transcript copy the views render, copied verbatim from the TypeScript components.

/// `message-bubble.tsx`: the fold toggle while folded.
pub const SHOW_FULL_MESSAGE: &str = "Show full message";
/// `message-bubble.tsx`: the fold toggle while expanded.
pub const SHOW_LESS: &str = "Show less";
/// `message-actions.tsx` / `message-bubble.tsx`: the copy action.
pub const COPY_MESSAGE: &str = "Copy message";
/// `copy-button.tsx`: after a successful copy.
pub const COPIED: &str = "Copied";
/// `copy-button.tsx`: after a failed copy.
pub const COPY_FAILED: &str = "Copy failed — try again";
/// `ui.tsx`: the jump-to-latest control.
pub const SCROLL_TO_BOTTOM: &str = "Scroll to bottom";
/// `transcript-image.tsx`: the consent button.
pub const LOAD_IMAGE: &str = "Load image";
/// `transcript-image.tsx`: the consent button while fetching.
pub const LOADING_IMAGE: &str = "Loading image…";
/// `transcript-image.tsx`: label and host fallback.
pub const EXTERNAL_IMAGE: &str = "External image";
pub use crate::effects::{IMAGE_DECODE_FAILED, IMAGE_LOAD_FAILED};
