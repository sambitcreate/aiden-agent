//! Renderer-side model logic: picker data, model display, provider display names, model selection, catalog revalidation, model preferences and per-provider thinking levels.
//!
//! Tier 3 headless crate owned by `w1-provider-protocol` (docs/plans/rust-rune-port-plan.md,
//! section 2.2; providers.md). Every module is a port of one TS module; React hooks become state
//! types driven by injected storage, schedulers and IPC sinks:
//!
//! - [`thinking`] ports `renderer/shared/{anthropic,codex,google,provider}-thinking.ts`.
//! - [`model_preferences`] ports `renderer/shared/model-preferences.ts` and the save queue of
//!   `renderer/lib/model-preferences.ts`.
//! - [`model_display`] ports `renderer/lib/model-display.ts`.
//! - [`model_picker_data`] ports `renderer/lib/model-picker-data.ts` with the helpers it uses
//!   ([`helpers`]: provider deployment, model eligibility, catalog leaf).
//! - [`pi_provider_display`] ports `renderer/lib/pi-provider-display.ts`.
//! - [`catalog_revalidation`] ports `renderer/lib/provider-catalog-revalidation.ts`.
//! - [`model_selection`] ports `renderer/lib/use-model-selection.ts`.
//! - [`agent_slider_view`] ports `renderer/lib/agent-slider-view.ts` (D21).
//! - [`composer_thinking_levels`] ports `renderer/lib/composer-thinking-levels.ts`.
//! - [`types`] holds the renderer-facing `Provider`, `ProviderModelMetadata` and `ModelInfo`.

#![forbid(unsafe_code)]

pub mod agent_slider_view;
pub mod catalog_revalidation;
pub mod composer_thinking_levels;
pub mod custom_model_options;
mod error;
pub mod google_provider_migration;
pub mod helpers;
pub mod model_display;
pub mod model_picker_data;
pub mod model_preferences;
pub mod model_selection;
pub mod pi_provider_display;
pub mod thinking;
pub mod types;

pub use error::PrefsError;
