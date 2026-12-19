//! port-of: main/services/provider-artwork.test.ts

use std::cell::RefCell;

use aiden_json::{Value, json};
use aiden_provider_prefs::types::Provider;
use aiden_providers::artwork::{ProviderArtworkCodec, ProviderArtworkNormalizer, normalize_provider_artwork};
use aiden_providers::provider_payload::parse_provider_payload;
use aiden_secrets::node_base64::{decode, encode};
use regex::Regex;

/// A PNG stating these dimensions whose body is `body` bytes long.
fn encode_png_with(width: u32, height: u32, body: usize) -> Vec<u8> {
    let mut bytes = vec![137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13];
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.resize(bytes.len() + 5 + body, 0);
    bytes
}

fn encode_png(width: u32, height: u32) -> Vec<u8> {
    encode_png_with(width, height, 16)
}

fn header_size(bytes: &[u8]) -> (u32, u32) {
    let edge = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    (edge(16), edge(20))
}

fn png_size(artwork: &Value) -> (u32, u32) {
    header_size(&decode(artwork.get("dataBase64").and_then(Value::as_str).unwrap()))
}

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Png,
    Svg(String),
}

/// Stands in for the image library: reads PNG headers and the SVG width/height it is handed.
struct FakeCodec {
    calls: RefCell<Vec<Call>>,
    encode: fn(u32, u32) -> Vec<u8>,
}

impl ProviderArtworkCodec for &FakeCodec {
    type Image = (u32, u32);
    fn decode_png(&self, bytes: &[u8]) -> Option<Self::Image> {
        self.calls.borrow_mut().push(Call::Png);
        Some(header_size(bytes))
    }
    fn rasterize_svg(&self, source: &str) -> Option<Self::Image> {
        self.calls.borrow_mut().push(Call::Svg(source.to_owned()));
        let edge = |name: &str| {
            let found = Regex::new(&format!(r#"\b{name}="(\d+)""#)).unwrap().captures(source)?;
            found[1].parse().ok()
        };
        Some((edge("width").unwrap_or(0), edge("height").unwrap_or(0)))
    }
    fn size(&self, image: &Self::Image) -> (u32, u32) {
        *image
    }
    fn resize(&self, _: Self::Image, width: u32, height: u32) -> Self::Image {
        (width, height)
    }
    fn to_png(&self, image: &Self::Image) -> Option<Vec<u8>> {
        Some((self.encode)(image.0, image.1))
    }
}

fn fake_codec(encode: fn(u32, u32) -> Vec<u8>) -> FakeCodec {
    FakeCodec { calls: RefCell::default(), encode }
}

fn svg_upload(svg: &str) -> Value {
    json!({ "name": "Logo.SVG", "dataBase64": encode(svg.as_bytes()) })
}

fn stored_png(bytes: &[u8]) -> Value {
    json!({ "mimeType": "image/png", "dataBase64": encode(bytes) })
}

/// ts: an uploaded SVG is rasterized from its validated source into a 64px display PNG
#[test]
fn an_uploaded_svg_is_rasterized_from_its_validated_source_into_a_64px_display_png() {
    let codec = fake_codec(encode_png);
    let svg =
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="256" height="128"><rect width="256" height="128"/></svg>"#;
    let artwork = ProviderArtworkNormalizer(&codec).normalize_input(&svg_upload(&format!("\n  {svg}\n"))).unwrap();
    assert_eq!(*codec.calls.borrow(), [Call::Svg(svg.to_owned())]);
    assert_eq!(artwork.get("mimeType"), Some(&json!("image/png")));
    assert_eq!(normalize_provider_artwork(&artwork).as_ref(), Some(&artwork));
    assert_eq!(png_size(&artwork), (64, 32));
}

/// ts: unsafe or malformed uploads are rejected before reaching the image decoder
#[test]
fn unsafe_or_malformed_uploads_are_rejected_before_reaching_the_image_decoder() {
    let codec = fake_codec(encode_png);
    let normalizer = ProviderArtworkNormalizer(&codec);
    for input in [
        svg_upload(r#"<svg width="10" height="10"><script>alert(1)</script></svg>"#),
        svg_upload(r#"<svg width="10" height="10"><image href="https://example.test/a.png"/></svg>"#),
        svg_upload(r#"<svg width="10" height="10" style="fill:url(https://example.test/x)"/>"#),
        svg_upload("<html>not an icon</html>"),
        json!({ "name": "icon.gif", "dataBase64": encode(&encode_png(8, 8)) }),
        json!({ "name": "icon.png", "dataBase64": "not base64!" }),
        Value::Null,
        json!("icon.png"),
    ] {
        assert!(normalizer.normalize_input(&input).is_err(), "{input:?}");
    }
    // Stored artwork is only ever re-encoded as PNG, so stored SVG or junk is dropped.
    for stored in [
        json!({ "mimeType": "image/svg+xml", "dataBase64": encode(br#"<svg width="9" height="9"/>"#) }),
        json!({ "mimeType": "image/png", "dataBase64": "" }),
        json!({ "mimeType": "image/png" }),
        json!([]),
    ] {
        assert_eq!(normalizer.persistable(&stored), None, "{stored:?}");
    }
    assert!(codec.calls.borrow().is_empty());
}

/// ts: artwork the decoder cannot read or that stays too large after resizing is rejected
#[test]
fn artwork_the_decoder_cannot_read_or_that_stays_too_large_after_resizing_is_rejected() {
    let empty = fake_codec(encode_png);
    let error = ProviderArtworkNormalizer(&empty)
        .normalize_input(&svg_upload(r#"<svg viewBox="0 0 10 10"><path d="M0 0h10"/></svg>"#))
        .unwrap_err();
    assert!(error.contains("could not decode"), "{error}");

    let noisy = fake_codec(|width, height| encode_png_with(width * 4, height * 4, 64 * 1024));
    let error = ProviderArtworkNormalizer(&noisy)
        .normalize_input(&json!({ "name": "icon.png", "dataBase64": encode(&encode_png(512, 512)) }))
        .unwrap_err();
    assert!(error.contains("too complex"), "{error}");
}

/// ts: stored artwork that already meets the display contract is kept without re-encoding
#[test]
fn stored_artwork_that_already_meets_the_display_contract_is_kept_without_re_encoding() {
    let codec = fake_codec(encode_png);
    let stored = stored_png(&encode_png(32, 32));
    assert_eq!(ProviderArtworkNormalizer(&codec).persistable(&stored), Some(stored));
    assert!(codec.calls.borrow().is_empty());
}

/// ts: oversize stored artwork is re-encoded to the display contract instead of dropped
#[test]
fn oversize_stored_artwork_is_re_encoded_to_the_display_contract_instead_of_dropped() {
    let codec = fake_codec(encode_png);
    let stored = stored_png(&encode_png(512, 256));
    assert_eq!(normalize_provider_artwork(&stored), None, "fixture must violate the display contract");
    let recovered = ProviderArtworkNormalizer(&codec).persistable(&stored).unwrap();
    assert_eq!(normalize_provider_artwork(&recovered).as_ref(), Some(&recovered));
    assert_eq!(png_size(&recovered), (64, 32));
}

/// ts: a provider save payload persists recovered artwork and drops only unusable artwork
#[test]
fn a_provider_save_payload_persists_recovered_artwork_and_drops_only_unusable_artwork() {
    let codec = fake_codec(encode_png);
    let save = |artwork: Option<Value>| {
        let provider = Provider {
            id: "custom:acme".to_owned(),
            label: "Acme".to_owned(),
            kind: "openai".to_owned(),
            base_url: "https://api.acme.example/v1".to_owned(),
            models: vec!["acme-1".to_owned()],
            needs_key: true,
            artwork,
            ..Provider::default()
        };
        parse_provider_payload(provider, |value| ProviderArtworkNormalizer(&codec).persistable(value)).unwrap()
    };
    let saved = save(Some(stored_png(&encode_png(200, 200))));
    assert_eq!(png_size(&saved.artwork.expect("oversize artwork must not be dropped on save")), (64, 64));

    let unusable = save(Some(json!({ "mimeType": "image/svg+xml", "dataBase64": "PHN2Zz48L3N2Zz4=" })));
    assert_eq!(unusable.artwork, None);
    assert_eq!(unusable.label, "Acme", "unusable artwork does not reject the provider itself");
    assert_eq!(save(None).artwork, None);
}
