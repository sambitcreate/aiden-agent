//! port-of: renderer/lib/model-picker-data.test.ts
//!
//! The custom provider artwork half; the rest of the picker data is
//! `aiden-provider-prefs/tests/parity/model_picker_data.rs`.

use std::collections::HashMap;

use aiden_json::Value;
use aiden_json::json;
use aiden_provider_prefs::model_picker_data::{InfoByValue, create_model_entries};
use aiden_provider_prefs::types::Provider;
use aiden_providers::artwork::normalize_provider_artwork;

const ONE_PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn artwork() -> Value {
    normalize_provider_artwork(&json!({
        "mimeType": "image/png",
        "dataBase64": ONE_PIXEL_PNG,
    }))
    .expect("the fixture is a normalized PNG")
}

fn provider(artwork: Option<Value>) -> Provider {
    Provider {
        id: "custom:connection-abc".into(),
        kind: "openai".into(),
        label: "Home Lab".into(),
        artwork,
        base_url: "http://127.0.0.1:1234/v1".into(),
        models: vec!["local-chat".into()],
        needs_key: false,
        has_key: true,
        ..Provider::default()
    }
}

fn no_info() -> InfoByValue {
    HashMap::new()
}

/// ts: picker entries carry custom provider artwork into the model list
#[test]
fn picker_entries_carry_custom_provider_artwork_into_the_model_list() {
    let artwork = artwork();
    let entries = create_model_entries(&[provider(Some(artwork.clone()))], &no_info());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].provider_artwork.as_ref(), Some(&artwork));
}

/// ts: provider artwork accepts only bounded normalized PNG payloads
#[test]
fn provider_artwork_accepts_only_bounded_normalized_png_payloads() {
    assert_eq!(artwork().get("mimeType").and_then(Value::as_str), Some("image/png"));
    assert!(normalize_provider_artwork(&json!({ "mimeType": "image/svg+xml", "dataBase64": "PHN2Zz4=" })).is_none());
    assert!(normalize_provider_artwork(&json!({ "mimeType": "image/png", "dataBase64": "not base64" })).is_none());
}
