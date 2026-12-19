//! Live app frames (`renderer/shared/design-canvas/app-frame.ts`).

use std::sync::LazyLock;

use aiden_core::utf16_len;
use aiden_json::Value;
use regex::Regex;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::design_app::consent_display_text;
use crate::schema::is_design_relative_path;
use crate::unicode_prefix::{decode_uri_component, js_round, js_round_i64};

/// Height of a frame's title bar; a page or app frame's content box is the rest.
pub const DESIGN_FRAME_HEADER_PX: i64 = 36;

/// The iframe's sandbox (S10): no modals, popups, downloads or top navigation.
pub const APP_FRAME_SANDBOX: &str = "allow-scripts allow-same-origin allow-forms";

/// Permissions-Policy features denied to app frames.
pub const APP_FRAME_DENIED_FEATURES: [&str; 28] = [
    "camera",
    "microphone",
    "geolocation",
    "display-capture",
    "clipboard-read",
    "clipboard-write",
    "payment",
    "usb",
    "serial",
    "hid",
    "bluetooth",
    "midi",
    "publickey-credentials-get",
    "publickey-credentials-create",
    "screen-wake-lock",
    "xr-spatial-tracking",
    "picture-in-picture",
    "fullscreen",
    "window-management",
    "local-fonts",
    "idle-detection",
    "storage-access",
    "web-share",
    "otp-credentials",
    "identity-credentials-get",
    "direct-sockets",
    "autoplay",
    "focus-without-user-activation",
];

/// The iframe's Permissions Policy: every listed feature off.
pub fn app_frame_allow() -> String {
    APP_FRAME_DENIED_FEATURES.iter().map(|f| format!("{f} 'none'")).collect::<Vec<_>>().join("; ")
}

/// Limits for live app frames.
pub struct AppFrameLimits;

impl AppFrameLimits {
    /// Maximum UTF-16 length of a route.
    pub const ROUTE_CHARS: usize = 2048;
    /// Minimum viewport side in CSS px.
    pub const MIN_VIEWPORT: i64 = 200;
    /// Maximum viewport side in CSS px.
    pub const MAX_VIEWPORT: i64 = 4000;
    /// Minimum canvas scale.
    pub const MIN_SCALE: f64 = 0.05;
    /// Maximum canvas scale.
    pub const MAX_SCALE: f64 = 2.0;
    /// Maximum label UTF-16 length.
    pub const LABEL_CHARS: usize = 60;
    /// Maximum page-reported source path UTF-16 length.
    pub const SOURCE_PATH_CHARS: usize = 512;
}

/// Viewport dimensions in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppViewport {
    /// Width in CSS pixels.
    pub width: i64,
    /// Height in CSS pixels.
    pub height: i64,
}

/// The viewport an app frame is drawn at when it names none.
pub const APP_DEFAULT_VIEWPORT: AppViewport = AppViewport { width: 1280, height: 800 };

/// The scale an app frame draws at when it names none.
pub const APP_DEFAULT_SCALE: f64 = 0.5;

/// A side of an app frame an edge drag moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppResizeSide {
    /// Left edge.
    Left,
    /// Right edge.
    Right,
    /// Top edge.
    Top,
    /// Bottom edge.
    Bottom,
}

/// What a resize of an app frame changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppResizeMode {
    /// Corner resize (keeps viewport, changes scale).
    Corner,
    /// Left edge drag.
    Left,
    /// Right edge drag.
    Right,
    /// Top edge drag.
    Top,
    /// Bottom edge drag.
    Bottom,
}

const NAME_PREFIX: &str = "aiden-app:";

static FRAME_ID_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,128}$").ok());
static MOUNT_TOKEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{16,64}$").ok());

/// A route of the app: `/`-rooted, same-origin, no fragment, no hidden characters, at most 2048 characters.
pub fn is_app_route(value: &str) -> bool {
    let len = utf16_len(value);
    if len == 0 || len > AppFrameLimits::ROUTE_CHARS {
        return false;
    }
    if !value.starts_with('/') || value.starts_with("//") || value.contains('\\') || value.contains('#') {
        return false;
    }
    if value.chars().any(|c| (c as u32) <= 0x1f || (c as u32) == 0x7f) {
        return false;
    }
    if consent_display_text(value) != value {
        return false;
    }
    Url::parse("http://x.invalid")
        .and_then(|base| base.join(value))
        .is_ok_and(|u| u.origin().ascii_serialization() == "http://x.invalid")
}

/// A stored route with its fragment dropped, or `None` when it isn't a route.
pub fn app_route_from(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    app_route_from_str(s)
}

/// String variant of `app_route_from`.
pub fn app_route_from_str(value: &str) -> Option<String> {
    let route = match value.find('#') {
        Some(hash) => &value[..hash],
        None => value,
    };
    is_app_route(route).then(|| route.to_owned())
}

/// The workspace folder (`.`) or a plain relative folder.
pub fn is_app_root(value: &str) -> bool {
    value == "." || is_design_relative_path(value)
}

/// Round scale to 4 decimal places.
pub fn round_app_scale(scale: f64) -> f64 {
    js_round(scale * 10_000.0) / 10_000.0
}

/// True if `value` is an integer in `[MIN_VIEWPORT, MAX_VIEWPORT]`.
pub fn is_app_viewport_side(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_f64()?;
    if n.is_finite()
        && n.fract() == 0.0
        && n >= AppFrameLimits::MIN_VIEWPORT as f64
        && n <= AppFrameLimits::MAX_VIEWPORT as f64
    {
        Some(n as i64)
    } else {
        None
    }
}

/// True if `value` is a finite number in `[MIN_SCALE, MAX_SCALE]`.
pub fn is_app_scale(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    (n.is_finite() && (AppFrameLimits::MIN_SCALE..=AppFrameLimits::MAX_SCALE).contains(&n)).then_some(n)
}

/// The frame's box on the canvas: the viewport times the scale, rounded, plus the title row (S62).
pub fn app_frame_box(viewport: AppViewport, scale: f64) -> (i64, i64) {
    (js_round_i64(viewport.width as f64 * scale), js_round_i64(viewport.height as f64 * scale) + DESIGN_FRAME_HEADER_PX)
}

/// The largest 4-decimal scale at or below `scale` whose box fits `max_size`.
pub fn fit_app_scale(viewport: AppViewport, scale: f64, max_size: i64) -> f64 {
    let mut fitted = round_app_scale(scale);
    let (w, h) = app_frame_box(viewport, fitted);
    if w <= max_size && h <= max_size {
        return fitted;
    }
    let max_w = ((max_size as f64 / viewport.width as f64) * 10_000.0).floor() / 10_000.0;
    let max_h = (((max_size - DESIGN_FRAME_HEADER_PX) as f64 / viewport.height as f64) * 10_000.0).floor() / 10_000.0;
    fitted = fitted.min(max_w).min(max_h);
    while fitted > AppFrameLimits::MIN_SCALE {
        let (nw, nh) = app_frame_box(viewport, fitted);
        if nw <= max_size && nh <= max_size {
            break;
        }
        fitted = round_app_scale(fitted - 0.0001);
    }
    fitted
}

/// An app frame's scale after a corner resize to `w` × `h`.
pub fn app_resize_scale(viewport: Option<AppViewport>, w: Option<f64>, h: Option<f64>, max_size: i64) -> f64 {
    let shown = viewport.unwrap_or(APP_DEFAULT_VIEWPORT);
    let raw = match w {
        Some(w) => w / shown.width as f64,
        None => (h.unwrap_or(0.0) - DESIGN_FRAME_HEADER_PX as f64) / shown.height as f64,
    };
    let scale = round_app_scale(raw).clamp(AppFrameLimits::MIN_SCALE, AppFrameLimits::MAX_SCALE);
    fit_app_scale(shown, scale, max_size)
}

fn largest_side(scale: f64, room: i64, limit: i64) -> i64 {
    let mut side = limit.min((room as f64 / scale).floor() as i64);
    while side > AppFrameLimits::MIN_VIEWPORT && js_round_i64(side as f64 * scale) > room {
        side -= 1;
    }
    side.max(AppFrameLimits::MIN_VIEWPORT)
}

fn viewport_side(raw: f64, scale: f64, room: i64) -> i64 {
    let rounded = if raw.is_finite() { js_round_i64(raw) } else { AppFrameLimits::MIN_VIEWPORT };
    rounded.clamp(AppFrameLimits::MIN_VIEWPORT, largest_side(scale, room, AppFrameLimits::MAX_VIEWPORT))
}

/// Input box and viewport for edge resize calculations.
#[derive(Debug, Clone, Copy)]
pub struct EdgeResizeFrame {
    /// Current X coordinate.
    pub x: f64,
    /// Current Y coordinate.
    pub y: f64,
    /// Current width.
    pub w: f64,
    /// Current height.
    pub h: f64,
    /// Current viewport.
    pub viewport: Option<AppViewport>,
    /// Current scale.
    pub scale: Option<f64>,
}

/// Drag delta/target reported during an edge resize.
#[derive(Debug, Clone, Copy, Default)]
pub struct EdgeResizeDrag {
    /// Target X.
    pub x: Option<f64>,
    /// Target Y.
    pub y: Option<f64>,
    /// Target width.
    pub w: Option<f64>,
    /// Target height.
    pub h: Option<f64>,
}

/// Resulting frame geometry after an edge resize.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeResizeResult {
    /// New X.
    pub x: f64,
    /// New Y.
    pub y: f64,
    /// New width.
    pub w: f64,
    /// New height.
    pub h: f64,
    /// New viewport.
    pub viewport: AppViewport,
}

/// An app frame after an edge drag.
pub fn app_edge_resize(
    frame: EdgeResizeFrame,
    side: AppResizeSide,
    drag: EdgeResizeDrag,
    max_size: i64,
) -> EdgeResizeResult {
    let scale = frame.scale.unwrap_or(APP_DEFAULT_SCALE);
    let own = frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT);
    let viewport = match side {
        AppResizeSide::Left | AppResizeSide::Right => {
            AppViewport { width: viewport_side(drag.w.unwrap_or(frame.w) / scale, scale, max_size), height: own.height }
        }
        AppResizeSide::Top | AppResizeSide::Bottom => AppViewport {
            width: own.width,
            height: viewport_side(
                (drag.h.unwrap_or(frame.h) - DESIGN_FRAME_HEADER_PX as f64) / scale,
                scale,
                max_size - DESIGN_FRAME_HEADER_PX,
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

/// Box bounds for edge resize controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeResizeBounds {
    /// Minimum box width.
    pub min_width: i64,
    /// Maximum box width.
    pub max_width: i64,
    /// Minimum box height.
    pub min_height: i64,
    /// Maximum box height.
    pub max_height: i64,
}

/// The box bounds an edge control gives xyflow, so its own values never pass the viewport's limits.
pub fn app_edge_bounds(scale: f64, min_size: i64, max_size: i64) -> EdgeResizeBounds {
    let min = js_round_i64(AppFrameLimits::MIN_VIEWPORT as f64 * scale);
    let max = js_round_i64(AppFrameLimits::MAX_VIEWPORT as f64 * scale);
    EdgeResizeBounds {
        min_width: min_size.max(min),
        max_width: max_size.min(max),
        min_height: min_size.max(min + DESIGN_FRAME_HEADER_PX),
        max_height: max_size.min(max + DESIGN_FRAME_HEADER_PX),
    }
}

/// Result of switching an app/component frame to a new viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppViewportUpdate {
    /// New viewport.
    pub viewport: AppViewport,
    /// Fitted scale.
    pub scale: f64,
    /// Recomputed box width.
    pub w: i64,
    /// Recomputed box height.
    pub h: i64,
}

/// An app frame shown at another viewport: keeps its scale, lowered only as far as needed to fit `max_size`.
pub fn with_app_viewport(current_scale: Option<f64>, viewport: AppViewport, max_size: i64) -> AppViewportUpdate {
    let scale = fit_app_scale(viewport, current_scale.unwrap_or(APP_DEFAULT_SCALE), max_size);
    let (w, h) = app_frame_box(viewport, scale);
    AppViewportUpdate { viewport, scale, w, h }
}

/// Error returned when `app_frame_name` receives an invalid frame id or mount token.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppFrameNameError {
    /// Frame ID does not match allowed pattern.
    #[error("This frame id can't name a live app frame.")]
    InvalidFrameId,
    /// Mount token does not match allowed pattern.
    #[error("The mount token isn't valid.")]
    InvalidMountToken,
}

/// The iframe's `name`: the frame id and a one-use mount token (D2).
pub fn app_frame_name(frame_id: &str, mount_token: &str) -> Result<String, AppFrameNameError> {
    if !is_app_frame_id(frame_id) {
        return Err(AppFrameNameError::InvalidFrameId);
    }
    if !MOUNT_TOKEN_RE.as_ref().is_some_and(|r| r.is_match(mount_token)) {
        return Err(AppFrameNameError::InvalidMountToken);
    }
    Ok(format!("{NAME_PREFIX}{frame_id}:{mount_token}"))
}

/// Parse an `aiden-app:<frameId>:<mountToken>` iframe name.
pub fn parse_app_frame_name(name: &str) -> Option<(String, String)> {
    let rest = name.strip_prefix(NAME_PREFIX)?;
    let mut parts = rest.split(':');
    let frame_id = parts.next()?;
    let mount_token = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if is_app_frame_id(frame_id) && MOUNT_TOKEN_RE.as_ref().is_some_and(|r| r.is_match(mount_token)) {
        Some((frame_id.to_owned(), mount_token.to_owned()))
    } else {
        None
    }
}

/// Whether a frame id can name a live app frame's iframe.
pub fn is_app_frame_id(frame_id: &str) -> bool {
    FRAME_ID_RE.as_ref().is_some_and(|r| r.is_match(frame_id))
}

/// A path the page reported (D12): relative POSIX, no `..`, `.` or hidden segment, not under `@fs/` or `@id/`,
/// no `node_modules` segment anywhere, no colon, query or fragment, at most 512 characters.
pub fn is_app_source_path(value: &str) -> bool {
    let len = utf16_len(value);
    if len == 0 || len > AppFrameLimits::SOURCE_PATH_CHARS {
        return false;
    }
    if value.contains('?') || value.contains('#') || value.contains(':') {
        return false;
    }
    if value == "@fs" || value.starts_with("@fs/") || value == "@id" || value.starts_with("@id/") {
        return false;
    }
    if value.split('/').any(|seg| seg.eq_ignore_ascii_case("node_modules")) {
        return false;
    }
    is_design_relative_path(value)
}

/// The same-origin module path a bridge reported, relative to the origin, or `None`.
pub fn app_source_path(origin: &str, url: &str) -> Option<String> {
    let prefix = format!("{origin}/");
    if !url.starts_with(&prefix) {
        return None;
    }
    let mut rest = &url[origin.len()..];
    if let Some(cut) = rest.find(['?', '#']) {
        rest = &rest[..cut];
    }
    let decoded = decode_uri_component(rest)?;
    let segments: Vec<&str> = decoded.split('/').skip(1).collect();
    if segments.iter().any(|s| *s == ".." || *s == ".") {
        return None;
    }
    let path = segments.join("/");
    is_app_source_path(&path).then_some(path)
}
