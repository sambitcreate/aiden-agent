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

/// `PROVIDER_ARTWORK_MAX_SOURCE_BYTES`: the largest uploaded icon.
pub const PROVIDER_ARTWORK_MAX_SOURCE_BYTES: usize = 512 * 1024;
const MAX_SOURCE_EDGE: u32 = 8_192;
const TARGET_EDGE: u32 = 64;
const TOO_COMPLEX: &str = "The normalized provider icon is too complex. Choose a simpler image.";
const BAD_DIMENSIONS: &str = "Provider artwork dimensions are invalid.";

static SVG_ELEMENT: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)<svg(?:\s|>)").ok());
static ACTIVE_SVG: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)<!DOCTYPE|<!ENTITY|<\?xml-stylesheet|<script|<foreignObject|<iframe|<object|<embed|<image|<use",
        r"|\bon[a-z]+\s*=|\b(?:href|xlink:href)\s*=|\burl\s*\(|@import\b"
    ))
    .ok()
});

/// A validated upload (`decodeProviderArtworkSource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderArtworkSource {
    /// A PNG whose header states a usable size.
    Png(Vec<u8>),
    /// An SVG without scripts or external references.
    Svg(String),
}

/// `decodeProviderArtworkSource({ name, dataBase64 })`.
///
/// # Errors
/// The sentence the person sees when the file is not a safe, small PNG or SVG.
pub fn decode_provider_artwork_source(value: &Value) -> Result<ProviderArtworkSource, &'static str> {
    let record = value.as_object().ok_or("Choose a PNG or SVG provider icon.")?;
    let name = record.get("name").and_then(Value::as_str).unwrap_or_default().to_lowercase();
    let data = record.get("dataBase64").and_then(Value::as_str).unwrap_or_default();
    if data.is_empty() || data.len() > PROVIDER_ARTWORK_MAX_SOURCE_BYTES.div_ceil(3) * 4 + 4 {
        return Err("Provider artwork must be 512 KB or smaller.");
    }
    let not_a_file = "Choose a valid .png or .svg file.";
    if !data.len().is_multiple_of(4) || !BASE64.as_ref().is_some_and(|re| re.is_match(data)) {
        return Err(not_a_file);
    }
    let bytes = decode_base64(data).ok_or(not_a_file)?;
    if bytes.is_empty() || bytes.len() > PROVIDER_ARTWORK_MAX_SOURCE_BYTES {
        return Err("Provider artwork must be 512 KB or smaller.");
    }
    if name.ends_with(".png") && bytes.starts_with(&PNG_SIGNATURE) {
        if bytes.len() < 24 || bytes.get(12..16) != Some(b"IHDR".as_slice()) {
            return Err("The PNG file is invalid.");
        }
        let usable = |edge: u32| (1..=MAX_SOURCE_EDGE).contains(&edge);
        if !usable(dimension(&bytes, 16)) || !usable(dimension(&bytes, 20)) {
            return Err(BAD_DIMENSIONS);
        }
        return Ok(ProviderArtworkSource::Png(bytes));
    }
    if !name.ends_with(".svg") {
        return Err(not_a_file);
    }
    let source = String::from_utf8_lossy(&bytes);
    let source = source.trim();
    if source.contains('\u{fffd}') || !SVG_ELEMENT.as_ref().is_some_and(|re| re.is_match(source)) {
        return Err("The SVG file is invalid.");
    }
    if ACTIVE_SVG.as_ref().is_none_or(|re| re.is_match(source)) {
        return Err("SVG provider icons cannot contain scripts or external resources.");
    }
    Ok(ProviderArtworkSource::Svg(source.to_owned()))
}

/// The image library artwork is decoded, scaled and encoded with (`ProviderArtworkImageCodec`).
pub trait ProviderArtworkCodec {
    /// A decoded image.
    type Image;
    /// Decodes a PNG; `None` when it can't.
    fn decode_png(&self, bytes: &[u8]) -> Option<Self::Image>;
    /// Rasterizes an already validated SVG; `None` when it can't.
    fn rasterize_svg(&self, source: &str) -> Option<Self::Image>;
    /// Width and height in pixels.
    fn size(&self, image: &Self::Image) -> (u32, u32);
    /// Scales to exactly this size at the best quality.
    fn resize(&self, image: Self::Image, width: u32, height: u32) -> Self::Image;
    /// Encodes as PNG; `None` when it can't.
    fn to_png(&self, image: &Self::Image) -> Option<Vec<u8>>;
}

/// `createProviderArtworkNormalizer(codec)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProviderArtworkNormalizer<C>(pub C);

impl<C: ProviderArtworkCodec> ProviderArtworkNormalizer<C> {
    /// `normalizeInput`: validates, rasterizes and downscales an uploaded PNG or SVG into artwork
    /// that meets the display contract.
    ///
    /// # Errors
    /// The sentence the person sees when the file can't be used.
    pub fn normalize_input(&self, value: &Value) -> Result<Value, &'static str> {
        let codec = &self.0;
        let image = match decode_provider_artwork_source(value)? {
            ProviderArtworkSource::Png(bytes) => codec.decode_png(&bytes),
            ProviderArtworkSource::Svg(source) => codec.rasterize_svg(&source),
        };
        let unreadable = "Aiden could not decode that provider icon.";
        let image = image.ok_or(unreadable)?;
        let (width, height) = codec.size(&image);
        if width == 0 || height == 0 {
            return Err(unreadable);
        }
        if width > MAX_SOURCE_EDGE || height > MAX_SOURCE_EDGE {
            return Err(BAD_DIMENSIONS);
        }
        let longest = width.max(height);
        let image = if longest > TARGET_EDGE {
            let scale = f64::from(TARGET_EDGE) / f64::from(longest);
            let scaled = |edge: u32| ((f64::from(edge) * scale).round() as u32).max(1);
            codec.resize(image, scaled(width), scaled(height))
        } else {
            image
        };
        let png = codec.to_png(&image).filter(|png| png.len() <= PROVIDER_ARTWORK_MAX_PNG_BYTES).ok_or(TOO_COMPLEX)?;
        let mut artwork = Object::new();
        artwork.insert("mimeType", Value::from(PROVIDER_ARTWORK_MIME));
        artwork.insert("dataBase64", Value::from(aiden_secrets::node_base64::encode(&png)));
        normalize_provider_artwork(&Value::Object(artwork)).ok_or(TOO_COMPLEX)
    }

    /// `persistable`: keeps artwork that already meets the display contract, or re-encodes it.
    pub fn persistable(&self, value: &Value) -> Option<Value> {
        persist_stored_provider_artwork(value, |input| self.normalize_input(input))
    }
}

/// `persistStoredProviderArtwork`: stored artwork that meets the display contract as it is, or its
/// PNG bytes through `reencode`; `None` when neither can be used.
pub fn persist_stored_provider_artwork<E>(
    value: &Value,
    reencode: impl FnOnce(&Value) -> Result<Value, E>,
) -> Option<Value> {
    if let Some(valid) = normalize_provider_artwork(value) {
        return Some(valid);
    }
    let data = value.as_object()?.get("dataBase64").and_then(Value::as_str).filter(|data| !data.is_empty())?;
    let mut input = Object::new();
    input.insert("name", Value::from("icon.png"));
    input.insert("dataBase64", Value::from(data));
    reencode(&Value::Object(input)).ok()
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
