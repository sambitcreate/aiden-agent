//! Live frame helpers for `aiden-feature-design-mode`:
//!
//! - [`app_frame_error_card`]: live app frame error card Rune view
//! - [`app_frame_feedback`]: per-frame error/signal/save feedback store
//! - [`app_frame_messages`]: live app frame interaction, comments, HMR re-anchoring, and v1/v2 isolation
//! - [`app_tokens`]: per-frame `DESIGN.md` + CSS variable + frequency token sets
//! - [`app_viewport_ruler`]: live viewport readout and CSS breakpoint ticks Rune view
//! - [`component_snapshots`]: offscreen component card snapshot scheduler and save-generation store
//! - [`frame_probe`]: live frame bridge probe registry and keyed request routing
//! - [`frame_search`]: cross-page frame search and display names
//! - [`frame_snapshots`]: LRU frame snapshot cache with count and byte budgets
//! - [`styles_frame_data`]: `DESIGN.md` read and folder watch controllers for Styles frames
//! - [`tweak_versions`]: Tweaks "Show all" layout and per-run thumbnail picture store
//! - [`use_app_save_feedback`]: app save feedback toasts, watch-off notices, and removed-frame cleanup

pub mod app_frame_error_card;
pub mod app_frame_feedback;
pub mod app_frame_messages;
pub mod app_tokens;
pub mod app_viewport_ruler;
pub mod component_snapshots;
pub mod frame_probe;
pub mod frame_search;
pub mod frame_snapshots;
pub mod styles_frame_data;
pub mod tweak_versions;
pub mod use_app_save_feedback;
