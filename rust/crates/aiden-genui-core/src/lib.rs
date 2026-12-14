//! Generative UI core: native `render_ui` catalog, AUM parser/compiler/validator/evaluator/
//! fallback text, HTML artifact admission/wrapping/drafts/previews/placements, guest bridge,
//! theme snapshot, host libraries, vendoring, and visual snapshot core.

#![forbid(unsafe_code)]

pub mod aiden_ui;
pub mod bridge;
pub mod draft;
pub mod generative_ui;
pub mod guide;
pub mod host_libraries;
pub mod html;
pub mod html_scan;
pub mod kit;
pub mod placements;
pub mod preview_store;
pub mod script_check;
pub mod snapshot_core;
pub mod theme;
pub mod ui_draft;
pub mod vendor;
pub mod visual_routing;
pub mod visual_snapshots;
