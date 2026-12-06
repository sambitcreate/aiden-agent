//! port-of: tests/e2e/provider-artwork.spec.ts

use std::io::Cursor;

use aiden_desktop::providers::save_with_key;
use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, Options};
use aiden_json::Value;
use aiden_provider_prefs::types::Provider;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::{GenericImageView, ImageFormat, Rgba, RgbaImage};

const PROVIDER_ID: &str = "custom:e2e-retina-artwork";

fn color_png(width: u32, height: u32) -> Vec<u8> {
    let mut img = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let r = if x < width / 2 { 232 } else { 20 };
            let g = if y < height / 2 { 70 } else { 170 };
            let b = if x < width / 2 { 45 } else { 235 };
            img.put_pixel(x, y, Rgba([r, g, b, 255]));
        }
    }
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png).expect("encode PNG");
    out
}

fn png_dimensions(data_base64: &str) -> (u32, u32, usize) {
    let png = BASE64.decode(data_base64).expect("valid base64 PNG");
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    (width, height, png.len())
}

/// ts: oversized provider artwork survives save-time recovery and relaunch
#[test]
fn oversized_provider_artwork_survives_save_time_recovery_and_relaunch() {
    install_memory_keyring_for_test();
    let app = AppHarness::launch(Options::default().empty());

    let source = BASE64.encode(color_png(128, 128));
    let draft = Provider {
        id: PROVIDER_ID.to_owned(),
        kind: "openai".to_owned(),
        label: "Oversized artwork test".to_owned(),
        artwork: Some(aiden_json::json!({
            "mimeType": "image/png",
            "dataBase64": source,
        })),
        base_url: "http://127.0.0.1:1234/v1".to_owned(),
        models: vec!["e2e-artwork-model".to_owned()],
        needs_key: false,
        ..Provider::default()
    };

    let saved = save_with_key(&app.state().services.provider_services, draft, None).expect("providers:save succeeds");
    let artwork = saved.artwork.as_ref().expect("saved.artwork is defined");
    assert_eq!(artwork.get("mimeType").and_then(Value::as_str), Some("image/png"));
    let data_base64 = artwork.get("dataBase64").and_then(Value::as_str).expect("dataBase64 string");
    let (width, height, bytes) = png_dimensions(data_base64);
    assert_eq!(width, 64);
    assert_eq!(height, 64);
    assert!(bytes <= 32 * 1024, "normalized PNG fits 32 KB limit: {bytes}");

    // Decode the normalized PNG bytes as a real image to confirm natural dimensions (64x64).
    let decoded_bytes = BASE64.decode(data_base64).expect("decode base64");
    let decoded = image::load_from_memory_with_format(&decoded_bytes, ImageFormat::Png).expect("valid PNG image");
    assert_eq!(decoded.dimensions(), (64, 64));

    let relaunched = app.relaunch();
    let listed = relaunched
        .state()
        .providers
        .list
        .iter()
        .find(|p| p.id == PROVIDER_ID)
        .expect("saved provider present after relaunch");
    assert_eq!(listed.artwork, saved.artwork);
}
