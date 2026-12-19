//! Component card frames (`renderer/shared/design-canvas/component-frame.ts`).

use aiden_core::utf16_len;
use aiden_json::Value;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::app_frame::{
    AppResizeSide, AppViewport, AppViewportUpdate, DESIGN_FRAME_HEADER_PX, EdgeResizeBounds, EdgeResizeDrag,
    EdgeResizeFrame, EdgeResizeResult, app_frame_box, fit_app_scale, is_app_root, is_app_route, round_app_scale,
};
pub use crate::component_card_id::{is_component_canvas_file, is_component_export_name};
use crate::unicode_prefix::{encode_uri_component, js_round_i64};

/// Limits for component card frames.
pub struct ComponentFrameLimits;

impl ComponentFrameLimits {
    /// Maximum UTF-16 length of `componentFile`.
    pub const FILE_CHARS: usize = 256;
    /// Maximum UTF-16 length of `exportName`.
    pub const EXPORT_CHARS: usize = 64;
    /// Maximum UTF-16 length of a NUL-joined component card key.
    pub const CARD_KEY_CHARS: usize = 600;
    /// Minimum card viewport width in CSS px.
    pub const MIN_WIDTH: i64 = 120;
    /// Minimum card viewport height in CSS px.
    pub const MIN_HEIGHT: i64 = 80;
    /// Maximum card viewport side in CSS px.
    pub const MAX_VIEWPORT: i64 = 4000;
    /// Minimum card scale.
    pub const MIN_SCALE: f64 = 0.05;
    /// Maximum card scale.
    pub const MAX_SCALE: f64 = 2.0;
    /// Default card viewport width.
    pub const DEFAULT_WIDTH: i64 = 400;
    /// Default card viewport height.
    pub const DEFAULT_HEIGHT: i64 = 240;
    /// Default card scale.
    pub const DEFAULT_SCALE: f64 = 1.0;
    /// Max cards placed per tool call.
    pub const MAX_PLACE_PER_CALL: usize = 24;
}

/// Default component card viewport.
pub const COMPONENT_DEFAULT_VIEWPORT: AppViewport =
    AppViewport { width: ComponentFrameLimits::DEFAULT_WIDTH, height: ComponentFrameLimits::DEFAULT_HEIGHT };

/// Preset sizes for component cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentSizePreset {
    /// Preset identifier.
    pub id: &'static str,
    /// Preset display label.
    pub label: &'static str,
    /// Preset width in CSS px.
    pub width: i64,
    /// Preset height in CSS px.
    pub height: i64,
}

/// Built-in size presets for component cards.
pub const COMPONENT_SIZE_PRESETS: [ComponentSizePreset; 4] = [
    ComponentSizePreset { id: "compact", label: "Compact", width: 280, height: 160 },
    ComponentSizePreset { id: "card", label: "Card", width: 400, height: 240 },
    ComponentSizePreset { id: "wide", label: "Wide", width: 640, height: 320 },
    ComponentSizePreset { id: "mobile", label: "Mobile", width: 390, height: 600 },
];

const CARD_PATH_PREFIX: &str = "/__aiden/card?";

/// One component card key as `removedComponentCards` and `undoneCards` store it.
pub fn component_card_key(app_root: &str, component_file: &str, export_name: &str) -> String {
    format!("{app_root}\0{component_file}\0{export_name}")
}

/// An app root, canvas file, and export name joined by NUL, each valid, at most 600 characters.
pub fn is_component_card_key(value: &str) -> bool {
    if utf16_len(value) > ComponentFrameLimits::CARD_KEY_CHARS {
        return false;
    }
    let mut parts = value.split('\0');
    let Some(app_root) = parts.next() else {
        return false;
    };
    let Some(component_file) = parts.next() else {
        return false;
    };
    let Some(export_name) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    is_app_root(app_root) && is_component_canvas_file(component_file) && is_component_export_name(export_name)
}

/// The board server's per-card mount path: `/__aiden/card?file=<enc>&export=<enc>`.
pub fn component_card_path(component_file: &str, export_name: &str) -> String {
    format!(
        "{CARD_PATH_PREFIX}file={}&export={}",
        encode_uri_component(component_file),
        encode_uri_component(export_name)
    )
}

/// Validates a `/__aiden/card?file=...&export=...` path returned by main at mount time.
pub fn is_component_card_path(value: &str) -> bool {
    if !value.starts_with(CARD_PATH_PREFIX) || !is_app_route(value) {
        return false;
    }
    let Ok(parsed) = Url::parse("http://x.invalid").and_then(|base| base.join(value)) else {
        return false;
    };
    if parsed.path() != "/__aiden/card" {
        return false;
    }
    let pairs: Vec<(String, String)> = parsed.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    if pairs.len() != 2 {
        return false;
    }
    let file = pairs.iter().find(|(k, _)| k == "file").map(|(_, v)| v.as_str());
    let export = pairs.iter().find(|(k, _)| k == "export").map(|(_, v)| v.as_str());
    match (file, export) {
        (Some(f), Some(e)) => is_component_canvas_file(f) && is_component_export_name(e),
        _ => false,
    }
}

/// Validate component viewport width.
pub fn is_component_viewport_width(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_f64()?;
    if n.is_finite()
        && n.fract() == 0.0
        && n >= ComponentFrameLimits::MIN_WIDTH as f64
        && n <= ComponentFrameLimits::MAX_VIEWPORT as f64
    {
        Some(n as i64)
    } else {
        None
    }
}

/// Validate component viewport height.
pub fn is_component_viewport_height(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_f64()?;
    if n.is_finite()
        && n.fract() == 0.0
        && n >= ComponentFrameLimits::MIN_HEIGHT as f64
        && n <= ComponentFrameLimits::MAX_VIEWPORT as f64
    {
        Some(n as i64)
    } else {
        None
    }
}

/// The component card's canvas box: viewport × scale, rounded, plus the 36 px title row.
pub fn component_frame_box(viewport: AppViewport, scale: f64) -> (i64, i64) {
    app_frame_box(viewport, scale)
}

/// A component card's scale after a corner resize to `w` × `h`.
pub fn component_resize_scale(viewport: Option<AppViewport>, w: Option<f64>, h: Option<f64>, max_size: i64) -> f64 {
    let shown = viewport.unwrap_or(COMPONENT_DEFAULT_VIEWPORT);
    let raw = match w {
        Some(w) => w / shown.width as f64,
        None => (h.unwrap_or(0.0) - DESIGN_FRAME_HEADER_PX as f64) / shown.height as f64,
    };
    let scale = round_app_scale(raw).clamp(ComponentFrameLimits::MIN_SCALE, ComponentFrameLimits::MAX_SCALE);
    fit_app_scale(shown, scale, max_size)
}

fn largest_side(scale: f64, room: i64, min: i64, limit: i64) -> i64 {
    let mut side = limit.min((room as f64 / scale).floor() as i64);
    while side > min && js_round_i64(side as f64 * scale) > room {
        side -= 1;
    }
    side.max(min)
}

fn viewport_side(raw: f64, scale: f64, room: i64, min: i64) -> i64 {
    let rounded = if raw.is_finite() { js_round_i64(raw) } else { min };
    rounded.clamp(min, largest_side(scale, room, min, ComponentFrameLimits::MAX_VIEWPORT))
}

/// A component card after an edge drag: reflows viewport clamped to 120×80..4000×4000.
pub fn component_edge_resize(
    frame: EdgeResizeFrame,
    side: AppResizeSide,
    drag: EdgeResizeDrag,
    max_size: i64,
) -> EdgeResizeResult {
    let scale = frame.scale.unwrap_or(ComponentFrameLimits::DEFAULT_SCALE);
    let own = frame.viewport.unwrap_or(COMPONENT_DEFAULT_VIEWPORT);
    let viewport = match side {
        AppResizeSide::Left | AppResizeSide::Right => AppViewport {
            width: viewport_side(drag.w.unwrap_or(frame.w) / scale, scale, max_size, ComponentFrameLimits::MIN_WIDTH),
            height: own.height,
        },
        AppResizeSide::Top | AppResizeSide::Bottom => AppViewport {
            width: own.width,
            height: viewport_side(
                (drag.h.unwrap_or(frame.h) - DESIGN_FRAME_HEADER_PX as f64) / scale,
                scale,
                max_size - DESIGN_FRAME_HEADER_PX,
                ComponentFrameLimits::MIN_HEIGHT,
            ),
        },
    };
    let (w, h) = app_frame_box(viewport, scale);
    let (wf, hf) = (w as f64, h as f64);
    EdgeResizeResult {
        x: if side == AppResizeSide::Left { frame.x + frame.w - wf } else { frame.x },
        y: if side == AppResizeSide::Top { frame.y + frame.h - hf } else { frame.y },
        w: wf,
        h: hf,
        viewport,
    }
}

/// The xyflow edge resize bounds for a component card.
pub fn component_edge_bounds(scale: f64, min_size: i64, max_size: i64) -> EdgeResizeBounds {
    let min_w = js_round_i64(ComponentFrameLimits::MIN_WIDTH as f64 * scale);
    let min_h = js_round_i64(ComponentFrameLimits::MIN_HEIGHT as f64 * scale);
    let max = js_round_i64(ComponentFrameLimits::MAX_VIEWPORT as f64 * scale);
    EdgeResizeBounds {
        min_width: min_size.max(min_w),
        max_width: max_size.min(max),
        min_height: min_size.max(min_h + DESIGN_FRAME_HEADER_PX),
        max_height: max_size.min(max + DESIGN_FRAME_HEADER_PX),
    }
}

/// A component card switched to another viewport preset, keeping its scale if it fits `max_size`.
pub fn with_component_viewport(current_scale: Option<f64>, viewport: AppViewport, max_size: i64) -> AppViewportUpdate {
    let scale = fit_app_scale(viewport, current_scale.unwrap_or(ComponentFrameLimits::DEFAULT_SCALE), max_size);
    let (w, h) = app_frame_box(viewport, scale);
    AppViewportUpdate { viewport, scale, w, h }
}

/// Shared error codes for offscreen component card snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ComponentSnapshotError {
    /// Live mode is turned off.
    LiveOff,
    /// Board server is not running.
    AppNotRunning,
    /// Rendered snapshot exceeds size limit.
    TooLarge,
    /// Superseded by a newer snapshot request.
    Superseded,
    /// Canceled before completion.
    Canceled,
    /// Timed out waiting for render.
    Timeout,
    /// Snapshot capture failed.
    Failed,
    /// Snapshot capture is unavailable.
    Unavailable,
}

/// IPC result union for offscreen component card snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ComponentSnapshotResult {
    /// Successful snapshot capture.
    Ok {
        /// PNG data URL.
        #[serde(rename = "dataUrl")]
        data_url: String,
        /// Board origin.
        origin: String,
        /// Captured viewport.
        viewport: AppViewport,
        /// App colour scheme (`light` or `dark`).
        #[serde(rename = "appScheme")]
        app_scheme: String,
        /// Whether frame dark override was active.
        #[serde(rename = "frameDark")]
        frame_dark: bool,
        /// Image pixel width.
        width: i64,
        /// Image pixel height.
        height: i64,
        /// Encoded byte size.
        bytes: usize,
    },
    /// Failed snapshot capture.
    Err {
        /// Error code.
        error: ComponentSnapshotError,
    },
}
