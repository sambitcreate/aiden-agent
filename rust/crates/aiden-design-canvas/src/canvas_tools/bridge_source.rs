//! Design page bridge JavaScript source (`main/services/design-canvas/bridge-source.ts`).
//!
//! Delegates to the canonical shipped `resources/design-bridge.js` bundle embedded in
//! `crate::canvas_store::protocol`.

pub use crate::canvas_store::protocol::DESIGN_BRIDGE_SOURCE;

/// The complete JavaScript bridge script injected into every `aiden-design:` HTML response
/// (`DESIGN_BRIDGE_SOURCE`).
pub fn design_bridge_source() -> &'static str {
    crate::canvas_store::protocol::design_bridge_source()
}
