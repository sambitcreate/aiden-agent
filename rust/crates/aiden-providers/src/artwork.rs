//! `renderer/shared/provider-artwork.ts`: custom provider artwork is a bounded, normalized PNG
//! payload, never a filesystem path or remote URL.

use aiden_json::{Object, Value};
use regex::Regex;
use std::sync::LazyLock;

/// `PROVIDER_ARTWORK_MAX_PNG_BYTES`.
pub const PROVIDER_ARTWORK_MAX_PNG_BYTES: usize = 32 * 1024;
/// Longest accepted base64 payload (with padding).
pub const PROVIDER_ARTWORK_MAX_BASE64_LENGTH: usize = PROVIDER_ARTWORK_MAX_PNG_BYTES.div_ceil(3) * 4 + 4;

/// `ProviderArtwork`.
pub const PROVIDER_ARTWORK_MIME: &str = "image/png";
const PNG_PREFIX: &str = "iVBORw0KGgo";
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

static BASE64: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/]+={0,2}$").ok());

/// `atob` (WHATWG forgiving-base64): `=` padding only on a multiple-of-four length, and a
/// remaining length of 4n+1 is invalid.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let unpadded = if text.len().is_multiple_of(4) { text.trim_end_matches('=') } else { text };
    if unpadded.contains('=') || unpadded.len() % 4 == 1 || text.len() - unpadded.len() > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

fn dimension(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

/// `normalizeProviderArtwork`: `{ mimeType: "image/png", dataBase64 }` or `None`.
pub fn normalize_provider_artwork(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    if record.get("mimeType").and_then(Value::as_str) != Some(PROVIDER_ARTWORK_MIME) {
        return None;
    }
    let data = record.get("dataBase64").and_then(Value::as_str)?;
    if data.is_empty()
        || data.len() > PROVIDER_ARTWORK_MAX_BASE64_LENGTH
        || !data.starts_with(PNG_PREFIX)
        || !BASE64.as_ref().is_some_and(|re| re.is_match(data))
    {
        return None;
    }
    let padding = if data.ends_with("==") {
        2
    } else if data.ends_with('=') {
        1
    } else {
        0
    };
    let decoded_bytes = data.len() * 3 / 4 - padding;
    if decoded_bytes == 0 || decoded_bytes > PROVIDER_ARTWORK_MAX_PNG_BYTES {
        return None;
    }
    let decoded = decode_base64(data)?;
    if decoded.len() < 24
        || decoded.get(0..8) != Some(PNG_SIGNATURE.as_slice())
        || decoded.get(12..16) != Some(b"IHDR".as_slice())
    {
        return None;
    }
    let width = dimension(&decoded, 16);
    let height = dimension(&decoded, 20);
    if width == 0 || height == 0 || width > 64 || height > 64 {
        return None;
    }
    let mut artwork = Object::new();
    artwork.insert("mimeType", Value::from(PROVIDER_ARTWORK_MIME));
    artwork.insert("dataBase64", Value::from(data));
    Some(Value::Object(artwork))
}

/// `providerArtworkDataUrl`.
pub fn provider_artwork_data_url(mime_type: &str, data_base64: &str) -> String {
    format!("data:{mime_type};base64,{data_base64}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::json;

    const ONE_PIXEL_PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn the_one_pixel_fixture_is_a_valid_png() {
        let artwork = normalize_provider_artwork(&json!({
            "mimeType": "image/png",
            "dataBase64": ONE_PIXEL_PNG,
        }))
        .unwrap();
        assert_eq!(artwork.get("mimeType").and_then(Value::as_str), Some("image/png"));
    }

    #[test]
    fn non_png_mime_and_bad_base64_are_refused() {
        assert!(
            normalize_provider_artwork(&json!({ "mimeType": "image/svg+xml", "dataBase64": "PHN2Zz4=" })).is_none()
        );
        assert!(normalize_provider_artwork(&json!({ "mimeType": "image/png", "dataBase64": "not base64" })).is_none());
    }

    #[test]
    fn base64_atob_rejects_is_refused() {
        // A stray trailing symbol (length 4n+1) and padding on a non-multiple-of-four length.
        for data in [
            ONE_PIXEL_PNG.trim_end_matches('=').to_owned() + "AA",
            ONE_PIXEL_PNG.trim_end_matches('=').to_owned() + "AA=",
        ] {
            assert!(normalize_provider_artwork(&json!({ "mimeType": "image/png", "dataBase64": data })).is_none());
        }
        // Unpadded base64 of a valid length is accepted, as `atob` accepts it.
        let unpadded = ONE_PIXEL_PNG.trim_end_matches('=');
        assert!(normalize_provider_artwork(&json!({ "mimeType": "image/png", "dataBase64": unpadded })).is_some());
    }
}
