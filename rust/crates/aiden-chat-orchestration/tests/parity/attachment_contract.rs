//! port-of: main/services/attachment-contract.test.ts

use aiden_chat_orchestration::attachment_ingestion::MAX_IMAGE_BYTES;
use aiden_chat_orchestration::{ParsedAttachment, parse_attachments};
use aiden_chats::message_fields::safe_stored_attachments;
use aiden_json::{Value, json};
use aiden_shared::attachment_contract::MAX_ATTACHMENT_INLINE_BYTES;
use base64::Engine as _;

use super::attachments::{one_pixel_gif, one_pixel_png, padded_png};

fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// `Buffer.byteLength(data, "base64")`.
fn decoded_len(data: &str) -> usize {
    let padding = data.bytes().rev().take(2).take_while(|b| *b == b'=').count();
    (data.len() * 3 / 4).saturating_sub(padding)
}

fn image(data: &str, id: &str) -> Value {
    json!({
        "id": id,
        "name": format!("{id}.png"),
        "mimeType": "image/png",
        "kind": "image",
        "size": decoded_len(data),
        "data": data,
    })
}

fn parse(items: Vec<Value>) -> Result<Vec<ParsedAttachment>, String> {
    parse_attachments(Some(&Value::from(items))).map(Option::unwrap_or_default).map_err(|error| error.to_string())
}

#[track_caller]
fn rejects(items: Vec<Value>, part: &str) {
    let error = parse(items).expect_err("refused");
    assert!(error.contains(part), "{error}");
}

fn with(mut value: Value, key: &str, field: Value) -> Value {
    value.as_object_mut().expect("object").insert(key, field);
    value
}

fn svg() -> String {
    encode(br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#)
}

/// ts: attachment parsing accepts the exact image cap without recursive Base64 matching
#[test]
fn attachment_parsing_accepts_the_exact_image_cap_without_recursive_base64_matching() {
    let parsed = parse(vec![image(&encode(&padded_png(MAX_IMAGE_BYTES)), "image")]).expect("parsed");
    assert_eq!(parsed[0].size, MAX_IMAGE_BYTES as f64);
}

/// ts: attachment parsing rejects malformed and non-canonical Base64 padding
#[test]
fn attachment_parsing_rejects_malformed_and_non_canonical_base64_padding() {
    for data in ["AA=A", "A===", "AAAA=", "AB==", "AAB="] {
        rejects(vec![image(data, "image")], "Invalid image attachment data");
    }
}

/// ts: attachment parsing enforces one aggregate inline-data budget per message
#[test]
fn attachment_parsing_enforces_one_aggregate_inline_data_budget_per_message() {
    let half = encode(&padded_png(MAX_ATTACHMENT_INLINE_BYTES / 2));
    assert_eq!(parse(vec![image(&half, "one"), image(&half, "two")]).expect("both fit").len(), 2);
    rejects(
        vec![image(&half, "one"), image(&half, "two"), image(&encode(&one_pixel_png()), "extra")],
        "aggregate inline-data limit",
    );

    let one_mib = encode(&padded_png(1024 * 1024));
    rejects((0..20).map(|index| image(&one_mib, &format!("image-{index}"))).collect(), "aggregate inline-data limit");
}

/// ts: legacy-valid large attachment history survives sanitization for unrelated rewrites
#[test]
fn legacy_valid_large_attachment_history_survives_sanitization_for_unrelated_rewrites() {
    let data = encode(&padded_png(MAX_IMAGE_BYTES));
    let legacy = vec![image(&data, "one"), image(&data, "two"), image(&data, "three")];
    rejects(legacy.clone(), "aggregate inline-data limit");
    assert_eq!(safe_stored_attachments(Some(&Value::from(legacy))).expect("kept").len(), 3);
}

/// ts: new append parsing requires exact kind-specific fields
#[test]
fn new_append_parsing_requires_exact_kind_specific_fields() {
    let raster = image(&encode(&one_pixel_png()), "image");
    rejects(vec![with(raster, "text", json!("unexpected"))], "Invalid attachment fields");
    rejects(
        vec![json!({
            "id": "text",
            "name": "note.txt",
            "mimeType": "text/plain",
            "kind": "text",
            "size": 4,
            "text": "note",
            "data": "unexpected",
        })],
        "Invalid attachment fields",
    );
}

/// ts: new append parsing rejects SVG and raster MIME-byte mismatches
#[test]
fn new_append_parsing_rejects_svg_and_raster_mime_byte_mismatches() {
    let svg = with(image(&svg(), "svg"), "mimeType", json!("image/svg+xml"));
    rejects(vec![svg], "Invalid image attachment data");
    rejects(vec![image(&encode(&one_pixel_gif()), "mismatch")], "do not match the declared image type");
}

/// ts: stored attachment sanitization keeps the former image envelope compatibility separate
#[test]
fn stored_attachment_sanitization_keeps_the_former_image_envelope_compatibility_separate() {
    let legacy = with(image(&svg(), "legacy-svg"), "mimeType", json!("image/svg+xml"));
    let legacy = with(legacy, "formerOptionalMetadata", json!(true));
    rejects(vec![legacy.clone()], "Invalid attachment fields");
    let kept = safe_stored_attachments(Some(&Value::from(vec![legacy]))).expect("kept");
    assert_eq!(kept[0].get("mimeType"), Some(&json!("image/svg+xml")));
}
