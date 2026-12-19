//! port-of: main/services/provider-artwork-core.test.ts

use aiden_json::{Value, json};
use aiden_providers::artwork::{
    ProviderArtworkSource, decode_provider_artwork_source, normalize_provider_artwork, persist_stored_provider_artwork,
};
use aiden_secrets::node_base64::encode;

const VALID_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn file(name: &str, data: &str) -> Value {
    json!({ "name": name, "dataBase64": data })
}

fn png(data: &str) -> Value {
    json!({ "mimeType": "image/png", "dataBase64": data })
}

/// Only a PNG's signature and header, stating this size.
fn png_header(width: u32, height: u32) -> String {
    let mut bytes = vec![137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 0];
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    encode(&bytes)
}

fn unused(_: &Value) -> Result<Value, &'static str> {
    panic!("must not re-encode")
}

/// ts: provider artwork accepts PNG and inert SVG sources
#[test]
fn provider_artwork_accepts_png_and_inert_svg_sources() {
    assert!(matches!(decode_provider_artwork_source(&file("icon.png", VALID_PNG)), Ok(ProviderArtworkSource::Png(_))));
    let svg = r#"<svg viewBox="0 0 10 10"><path d="M0 0h10v10z"/></svg>"#;
    assert_eq!(
        decode_provider_artwork_source(&file("icon.svg", &encode(svg.as_bytes()))),
        Ok(ProviderArtworkSource::Svg(svg.to_owned()))
    );
}

/// ts: provider artwork rejects active or externally-referenced SVG content
#[test]
fn provider_artwork_rejects_active_or_externally_referenced_svg_content() {
    for source in [
        "<svg><script>alert(1)</script></svg>",
        r#"<svg><image href="https://example.test/icon.png"/></svg>"#,
        r#"<svg><path onload="alert(1)"/></svg>"#,
    ] {
        let error = decode_provider_artwork_source(&file("icon.svg", &encode(source.as_bytes()))).unwrap_err();
        assert!(error.contains("cannot contain scripts or external resources"), "{source}: {error}");
    }
}

/// ts: provider artwork rejects malformed base64 and oversized PNG dimensions before decoding
#[test]
fn provider_artwork_rejects_malformed_base64_and_oversized_png_dimensions_before_decoding() {
    assert!(decode_provider_artwork_source(&file("icon.svg", "not base64!")).unwrap_err().contains("valid"));
    let error = decode_provider_artwork_source(&file("icon.png", &png_header(8_193, 64))).unwrap_err();
    assert!(error.contains("dimensions"), "{error}");
}

/// ts: already-normalized artwork persists without another decode
#[test]
fn already_normalized_artwork_persists_without_another_decode() {
    let artwork = persist_stored_provider_artwork(&png(VALID_PNG), unused);
    assert!(artwork.is_some());
    assert_eq!(artwork, normalize_provider_artwork(&png(VALID_PNG)));
}

/// ts: invalid artwork is dropped, and oversized PNG bytes are re-encoded
#[test]
fn invalid_artwork_is_dropped_and_oversized_png_bytes_are_re_encoded() {
    assert_eq!(persist_stored_provider_artwork(&Value::Null, unused), None);
    assert_eq!(persist_stored_provider_artwork(&json!({ "mimeType": "image/svg+xml" }), unused), None);

    let oversized = png_header(65, 65);
    assert_eq!(normalize_provider_artwork(&png(&oversized)), None);
    let recovered = persist_stored_provider_artwork(&png(&oversized), |input| {
        assert_eq!(input, &file("icon.png", &oversized));
        Ok::<_, &str>(png(VALID_PNG))
    });
    assert_eq!(recovered, Some(png(VALID_PNG)));

    assert_eq!(persist_stored_provider_artwork(&png("not-png"), |_| Err("decode failed")), None);
}
