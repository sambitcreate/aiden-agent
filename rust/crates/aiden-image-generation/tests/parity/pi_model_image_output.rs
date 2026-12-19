//! port-of: main/services/pi-model-image-output.test.ts

use aiden_image_generation::image_output::{
    ImageOverflow, ImageSize, ParsedGeneratedImages, parse_generated_images_value,
};
use aiden_json::{Value, json};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::support::{png, png_base64};

fn image(seed: u8) -> Value {
    json!({ "type": "image", "mimeType": "image/png", "data": png_base64(seed) })
}

fn malformed() -> Value {
    json!({ "type": "image", "mimeType": "image/png", "data": "AAAA" })
}

fn parse(output: Value, overflow: ImageOverflow) -> Result<ParsedGeneratedImages, String> {
    parse_generated_images_value(&output, "Generated image", overflow)
}

/// ts: reject mode keeps the chat tool's 4-image limit and reports sizes once
#[test]
fn reject_mode_keeps_the_four_image_limit_and_reports_sizes() {
    let mut bytes = png(1);
    bytes[16..20].copy_from_slice(&10_u32.to_be_bytes());
    bytes[20..24].copy_from_slice(&20_u32.to_be_bytes());
    let tall = json!({ "type": "image", "mimeType": "image/png", "data": STANDARD.encode(&bytes) });
    let parsed = parse(json!([{ "type": "text", "text": "Here you go" }, tall]), ImageOverflow::Reject).unwrap();
    assert_eq!(parsed.images.len(), 1);
    assert_eq!(parsed.sizes, [ImageSize { bytes: bytes.len(), width: 10, height: 20 }]);
    assert_eq!(parsed.sizes[0].pixels(), 200);
    assert_eq!(parsed.description, "Here you go");
    assert!(!parsed.truncated);

    let five = Value::Array((1..=5).map(image).collect());
    assert!(parse(five, ImageOverflow::Reject).unwrap_err().contains("4-image or 8 MiB"));
}

/// ts: truncate mode keeps the first four valid images of a paid result and flags the rest
#[test]
fn truncate_mode_keeps_the_first_four_valid_images() {
    let output = json!([image(1), malformed(), image(2), image(3), image(4), image(5)]);
    let parsed = parse(output, ImageOverflow::Truncate).unwrap();
    assert!(parsed.truncated);
    let kept: Vec<_> = parsed.images.iter().map(|image| image.data.clone()).collect();
    assert_eq!(kept, [1, 2, 3, 4].map(png_base64));
}

/// ts: both modes refuse output with no usable image
#[test]
fn both_modes_refuse_output_without_an_image() {
    for overflow in [ImageOverflow::Reject, ImageOverflow::Truncate] {
        let caption = json!([{ "type": "text", "text": "Sorry" }]);
        assert!(parse(caption, overflow).unwrap_err().contains("no generated images"));
        assert!(parse(Value::from("nope"), overflow).unwrap_err().contains("Invalid image-generation output"));
    }
}

/// ts: truncate mode never fails a paid result over an unusable caption or stray entry
#[test]
fn truncate_mode_survives_an_unusable_caption_or_stray_entry() {
    let long = "x".repeat(40_000);
    let output = json!([{ "type": "text", "text": long }, null, { "type": "text", "text": "A caption" }, image(1)]);
    let parsed = parse(output.clone(), ImageOverflow::Truncate).unwrap();
    assert_eq!((parsed.images.len(), parsed.description.as_str()), (1, "A caption"));
    // The first problem is named, as when the items are read one by one.
    assert!(parse(output, ImageOverflow::Reject).unwrap_err().contains("Invalid image description"));
    assert!(parse(json!([null]), ImageOverflow::Reject).unwrap_err().contains("Invalid image-generation content"));
}

/// ts: truncate mode flags a dropped malformed image even when fewer than four arrive
#[test]
fn truncate_mode_flags_a_dropped_malformed_image() {
    let parsed = parse(json!([image(1), malformed()]), ImageOverflow::Truncate).unwrap();
    assert_eq!((parsed.images.len(), parsed.truncated), (1, true));
    assert!(!parse(json!([image(1)]), ImageOverflow::Truncate).unwrap().truncated);
}
