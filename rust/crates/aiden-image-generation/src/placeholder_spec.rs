//! Port of `renderer/shared/image-generation/placeholder-spec.ts`: the "Lens" placeholder shown
//! where a chat's generated image will appear while `generate_image` runs. The numbers are the
//! spec shared by every client.

use crate::aspect_ratio::{DEFAULT_IMAGE_ASPECT_RATIO, ImageAspectRatio};

/// `IMAGE_SCAN_SPEC`'s type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageScanSpec {
    /// Widest placeholder, in points.
    pub max_width: f64,
    /// Tallest placeholder, in points.
    pub max_height: f64,
    /// Card corner radius.
    pub corner_radius: f64,
    /// One scan pass, in milliseconds, during the first minute.
    pub period_ms: i64,
    /// After this long the scan slows down and the caption says "Still generating".
    pub long_period_after_ms: i64,
    /// One scan pass once the job has run past `long_period_after_ms`.
    pub long_period_ms: i64,
    /// Lens height as a fraction of the placeholder height.
    pub lens_height: f64,
    /// Fraction of each period spent travelling; the rest is a rest.
    pub travel_fraction: f64,
    /// Pass easing, as cubic-bezier control points.
    pub scan_easing: [f64; 4],
    /// Where the still (Reduce Motion) lens centre rests, as a fraction of the height.
    pub still_lens_position: f64,
    /// Dot grid pitch in points.
    pub dot_pitch: f64,
    /// Dim dot radius in points.
    pub dot_radius: f64,
    /// Lit dot radius in points.
    pub lit_dot_radius: f64,
    /// Leading-edge hairline thickness.
    pub edge_thickness: f64,
    /// Leading-edge glow blur.
    pub edge_glow: f64,
    /// Arrival cover slide.
    pub arrival_slide_ms: i64,
    /// Arrival easing, as cubic-bezier control points.
    pub arrival_easing: [f64; 4],
    /// Reduce Motion arrival fade.
    pub arrival_fade_ms: i64,
    /// Caption timer resolution.
    pub caption_tick_ms: i64,
}

/// `IMAGE_SCAN_SPEC`.
pub const IMAGE_SCAN_SPEC: ImageScanSpec = ImageScanSpec {
    max_width: 360.0,
    max_height: 320.0,
    corner_radius: 12.0,
    period_ms: 2_800,
    long_period_after_ms: 60_000,
    long_period_ms: 5_200,
    lens_height: 0.34,
    travel_fraction: 0.78,
    scan_easing: [0.55, 0.06, 0.3, 1.0],
    still_lens_position: 0.4,
    dot_pitch: 12.0,
    dot_radius: 1.0,
    lit_dot_radius: 1.1,
    edge_thickness: 1.0,
    edge_glow: 10.0,
    arrival_slide_ms: 720,
    arrival_easing: [0.65, 0.05, 0.25, 1.0],
    arrival_fade_ms: 260,
    caption_tick_ms: 1_000,
};

/// `placeholderAspectRatio`: the placeholder's shape for a call's `aspectRatio` argument (1:1
/// when absent or unknown).
pub fn placeholder_aspect_ratio(value: Option<&aiden_json::Value>) -> ImageAspectRatio {
    value.and_then(aiden_json::Value::as_str).and_then(ImageAspectRatio::parse).unwrap_or(DEFAULT_IMAGE_ASPECT_RATIO)
}

/// `isLongImageScan`: whether the scan has slowed to its long period.
pub const fn is_long_image_scan(elapsed_ms: i64) -> bool {
    elapsed_ms >= IMAGE_SCAN_SPEC.long_period_after_ms
}

/// `imageScanPeriodMs`: the scan period for a job that has been running `elapsed_ms`.
pub const fn image_scan_period_ms(elapsed_ms: i64) -> i64 {
    if is_long_image_scan(elapsed_ms) { IMAGE_SCAN_SPEC.long_period_ms } else { IMAGE_SCAN_SPEC.period_ms }
}

/// `imageScanElapsedLabel`: "Generating · 12s", then "Still generating · 1m 12s".
pub fn image_scan_elapsed_label(elapsed_ms: i64) -> String {
    let seconds = elapsed_ms.div_euclid(1000).max(0);
    if !is_long_image_scan(elapsed_ms) {
        return format!("Generating · {seconds}s");
    }
    format!("Still generating · {}m {:02}s", seconds / 60, seconds % 60)
}
