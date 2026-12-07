//! Port of `renderer/shared/provider-artwork.ts` and `main/services/provider-artwork-core.ts`:
//! validates persisted provider artwork against the 64×64 / 32 KB PNG display contract and recovers
//! oversized PNG inputs at save time by downscaling and re-encoding locally.

use std::io::Cursor;

use aiden_json::{Object, Value};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::imageops::FilterType;
use image::{GenericImageView, ImageFormat};

/// Maximum encoded PNG byte length persisted for provider artwork (`PROVIDER_ARTWORK_MAX_PNG_BYTES`).
pub const PROVIDER_ARTWORK_MAX_PNG_BYTES: usize = 32 * 1024;
/// Maximum accepted source byte length (`PROVIDER_ARTWORK_MAX_SOURCE_BYTES`).
pub const PROVIDER_ARTWORK_MAX_SOURCE_BYTES: usize = 512 * 1024;
const TARGET_EDGE: u32 = 64;
const MAX_SOURCE_EDGE: u32 = 8_192;
const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

thread_local! {
    /// Decoded artwork by its base64 text: a view asks for it every frame, a provider has one.
    static DECODED: std::cell::RefCell<std::collections::HashMap<String, Option<rune::Pixels>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// `ProviderIcon`'s `<img src={providerArtworkDataUrl(artwork)}>`: the artwork's pixels when it
/// satisfies the display contract ([`normalize_provider_artwork`]) and decodes; cached per payload.
pub fn provider_artwork_pixels(value: &Value) -> Option<rune::Pixels> {
    let valid = normalize_provider_artwork(value)?;
    let data = valid.get("dataBase64").and_then(Value::as_str)?.to_owned();
    DECODED.with(|cache| {
        if let Some(hit) = cache.borrow().get(&data) {
            return hit.clone();
        }
        let decoded = BASE64
            .decode(&data)
            .ok()
            .and_then(|bytes| image::load_from_memory_with_format(&bytes, ImageFormat::Png).ok())
            .map(|img| {
                let rgba = img.to_rgba8();
                let pixels = rune::Pixels::new();
                pixels.set(rgba.width(), rgba.height(), rgba.into_raw());
                pixels
            });
        let mut cache = cache.borrow_mut();
        // Artwork is per provider and bounded; drop everything if stale payloads pile up.
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(data, decoded.clone());
        decoded
    })
}

fn make_artwork_value(data_base64: String) -> Value {
    let mut obj = Object::new();
    obj.insert("mimeType", Value::from("image/png"));
    obj.insert("dataBase64", Value::from(data_base64));
    Value::Object(obj)
}

/// `normalizeProviderArtwork`: returns `Some` only when `value` already satisfies the 64×64,
/// `<= 32 KB` PNG display contract.
pub fn normalize_provider_artwork(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    if obj.get("mimeType").and_then(Value::as_str) != Some("image/png") {
        return None;
    }
    let data_base64 = obj.get("dataBase64").and_then(Value::as_str)?;
    if data_base64.is_empty()
        || data_base64.len() > PROVIDER_ARTWORK_MAX_PNG_BYTES.div_ceil(3) * 4 + 4
        || !data_base64.starts_with("iVBORw0KGgo")
    {
        return None;
    }
    let bytes = BASE64.decode(data_base64).ok()?;
    if bytes.is_empty() || bytes.len() > PROVIDER_ARTWORK_MAX_PNG_BYTES {
        return None;
    }
    if bytes.len() < 24 || bytes[..8] != PNG_SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 || width > TARGET_EDGE || height > TARGET_EDGE {
        return None;
    }
    Some(make_artwork_value(data_base64.to_owned()))
}

/// `persistableProviderArtwork`: keeps artwork that already matches the display contract, or
/// downscales and re-encodes an oversized PNG (up to 512 KB, up to 8192×8192) into a bounded
/// `<= 64×64`, `<= 32 KB` PNG.
pub fn persistable_provider_artwork(value: &Value) -> Option<Value> {
    if let Some(valid) = normalize_provider_artwork(value) {
        return Some(valid);
    }
    let obj = value.as_object()?;
    let data_base64 = obj.get("dataBase64").and_then(Value::as_str)?;
    if data_base64.is_empty() || data_base64.len() > PROVIDER_ARTWORK_MAX_SOURCE_BYTES.div_ceil(3) * 4 + 4 {
        return None;
    }
    let bytes = BASE64.decode(data_base64).ok()?;
    if bytes.is_empty() || bytes.len() > PROVIDER_ARTWORK_MAX_SOURCE_BYTES {
        return None;
    }
    if bytes.len() < 24 || bytes[..8] != PNG_SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let hdr_w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let hdr_h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if hdr_w == 0 || hdr_h == 0 || hdr_w > MAX_SOURCE_EDGE || hdr_h > MAX_SOURCE_EDGE {
        return None;
    }
    let img = image::load_from_memory_with_format(&bytes, ImageFormat::Png).ok()?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || w > MAX_SOURCE_EDGE || h > MAX_SOURCE_EDGE {
        return None;
    }
    let max_dim = w.max(h);
    let normalized = if max_dim > TARGET_EDGE {
        let scale = f64::from(TARGET_EDGE) / f64::from(max_dim);
        let new_w = ((f64::from(w) * scale).round() as u32).max(1);
        let new_h = ((f64::from(h) * scale).round() as u32).max(1);
        img.resize_exact(new_w, new_h, FilterType::Lanczos3)
    } else {
        img
    };
    let mut out = Vec::new();
    normalized.write_to(&mut Cursor::new(&mut out), ImageFormat::Png).ok()?;
    if out.is_empty() || out.len() > PROVIDER_ARTWORK_MAX_PNG_BYTES {
        return None;
    }
    let encoded = BASE64.encode(&out);
    normalize_provider_artwork(&make_artwork_value(encoded))
}
