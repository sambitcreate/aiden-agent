//! port-of: renderer/shared/image-generation/placeholder-spec.test.ts

use aiden_image_generation::aspect_ratio::ImageAspectRatio;
use aiden_image_generation::placeholder_spec::{
    image_scan_elapsed_label, image_scan_period_ms, placeholder_aspect_ratio,
};
use aiden_json::json;
use pretty_assertions::assert_eq;

/// ts: the scan slows and the caption changes once a job passes a minute
#[test]
fn the_scan_slows_once_a_job_passes_a_minute() {
    assert_eq!(image_scan_period_ms(0), 2_800);
    assert_eq!(image_scan_period_ms(59_999), 2_800);
    assert_eq!(image_scan_period_ms(60_000), 5_200);
    assert_eq!(image_scan_elapsed_label(0), "Generating · 0s");
    assert_eq!(image_scan_elapsed_label(59_999), "Generating · 59s");
    assert_eq!(image_scan_elapsed_label(60_000), "Still generating · 1m 00s");
    assert_eq!(image_scan_elapsed_label(72_400), "Still generating · 1m 12s");
    assert_eq!(image_scan_elapsed_label(-5), "Generating · 0s", "clock skew never shows a negative time");
}

/// ts: the placeholder shape is the call's ratio, or square
#[test]
fn the_placeholder_shape_is_the_calls_ratio_or_square() {
    let ratio = |value| placeholder_aspect_ratio(Some(&value)).as_str().to_owned();
    assert_eq!(ratio(json!("9:16")), "9:16");
    for value in [json!(""), json!("21:9"), json!("16x9"), json!(1.5), json!(null)] {
        assert_eq!(ratio(value), "1:1");
    }
    assert_eq!(placeholder_aspect_ratio(None), ImageAspectRatio::parse("1:1").unwrap());
}
