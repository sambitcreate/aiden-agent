//! Canvas viewport zoom bounds and percentage formatting
//! (`renderer/canvas/canvas-viewport-core.ts`).

/// JavaScript `Math.round`: rounds halves toward positive infinity.
pub(crate) fn js_round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    (x + 0.5).floor()
}

/// Minimum allowed canvas zoom factor (`CANVAS_MIN_ZOOM`).
pub const CANVAS_MIN_ZOOM: f64 = 0.1;

/// Maximum allowed canvas zoom factor (`CANVAS_MAX_ZOOM`).
pub const CANVAS_MAX_ZOOM: f64 = 4.0;

/// Formats a canvas zoom factor as a rounded whole-number percentage (`formatZoomPercent`).
pub fn format_zoom_percent(zoom: f64) -> String {
    let pct = js_round(zoom * 100.0) as i64;
    format!("{pct}%")
}
