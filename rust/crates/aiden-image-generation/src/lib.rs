//! Headless image generation.
//!
//! Port of `renderer/shared/image-generation/` and `main/services/image-generation/`. Image keys
//! live only in the `aiden-internal:image-gen:<provider>` credential namespace and never
//! authorize chat. Nothing here runs on startup: the network is touched only by an explicit
//! generation or a user-pressed Fetch latest models.

#![forbid(unsafe_code)]

pub mod abort;
pub mod action;
pub mod adapter_core;
pub mod aspect_ratio;
pub mod catalog;
pub mod catalog_fetch;
pub mod credential_view;
pub mod error;
pub mod fal_images;
pub mod http;
mod ids;
pub mod image_output;
pub mod models;
pub mod openrouter_images;
pub mod parse;
pub mod placeholder_spec;
pub mod replicate_images;
pub mod runtime;
pub mod settings_store;
pub mod types;

pub use ids::is_auto_router;

/// The provider of `DEFAULT_IMAGE_MODEL` (`renderer/shared/images/schema.ts`), shared with Create
/// Images.
pub const DEFAULT_IMAGE_MODEL_PROVIDER: &str = "openrouter";
/// The id of `DEFAULT_IMAGE_MODEL`: Nano Banana 2.
pub const DEFAULT_IMAGE_MODEL_ID: &str = "google/gemini-3.1-flash-image";
