//! Transcript image fetch (port of `main/services/transcript-image-fetch.ts`) and the raster
//! validation it needs (`studio-assets/image-validation-core.ts`, `display-image-limits.ts`).
//!
//! Consent is the caller's: this module is called only after the person chose to load the image.

use std::fmt;
use std::sync::Arc;

use base64::Engine as _;
use url::Url;

use crate::transport::{
    FetchError, MediaPolicy, WebFetchErrorKind, WebFetchOptions, fetch_public_bytes, normalize_web_fetch_url,
};

/// Image byte limit.
pub const TRANSCRIPT_IMAGE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// `MAX_DISPLAY_IMAGE_DIMENSION`.
pub const MAX_DISPLAY_IMAGE_DIMENSION: u64 = 16_384;
/// `MAX_DISPLAY_IMAGE_PIXELS`.
pub const MAX_DISPLAY_IMAGE_PIXELS: u64 = 20_000_000;

const IMAGE_TYPES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];

/// A loaded image (`TranscriptImage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptImage {
    /// Sniffed media type.
    pub mime_type: String,
    /// Width in pixels.
    pub width: u64,
    /// Height in pixels.
    pub height: u64,
    /// Base64 of the exact bytes.
    pub data: String,
}

/// An image error: the user-facing message, or the caller's abort reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFetchError {
    /// A user-facing message.
    Message(String),
    /// The caller stopped.
    Aborted(String),
}

impl fmt::Display for ImageFetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(m) | Self::Aborted(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ImageFetchError {}

fn message(text: &str) -> ImageFetchError {
    ImageFetchError::Message(text.to_owned())
}

/// `transcriptImageUrl`: strictly external URLs; `//` becomes https.
pub fn transcript_image_url(value: &str) -> Result<Url, ImageFetchError> {
    let lower = value.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("//")) {
        return Err(message("Only public HTTP and HTTPS image URLs can be loaded."));
    }
    let candidate = if value.starts_with("//") { format!("https:{value}") } else { value.to_owned() };
    normalize_web_fetch_url(&candidate).map_err(|e| ImageFetchError::Message(e.message()))
}

/// Fetch and validate raw transcript image bytes. No cookies, keys or referrer are sent.
pub fn fetch_transcript_image_bytes(
    value: &str,
    options: &WebFetchOptions,
) -> Result<(ValidatedImage, Vec<u8>), ImageFetchError> {
    let url = transcript_image_url(value)?;
    let mut options = options.clone();
    options.max_bytes = Some(options.max_bytes.unwrap_or(TRANSCRIPT_IMAGE_MAX_BYTES).min(TRANSCRIPT_IMAGE_MAX_BYTES));
    let policy = MediaPolicy {
        accept: "image/png,image/jpeg,image/webp".to_owned(),
        readable: Arc::new(|t: &str| IMAGE_TYPES.contains(&t)),
    };
    let result = fetch_public_bytes(&url, &policy, &options).map_err(|error| match error {
        FetchError::Aborted(reason) => ImageFetchError::Aborted(reason),
        FetchError::Web(e) => match e.kind {
            WebFetchErrorKind::BlockedAddress => {
                message("Images on this computer or a private network cannot be loaded.")
            }
            WebFetchErrorKind::UnsupportedContent => {
                message("Only PNG, JPEG and WebP images can be loaded. GIF, BMP and SVG are not supported here.")
            }
            _ => message(
                "This image could not be loaded. The site may be unavailable or redirecting to an unsupported address.",
            ),
        },
    })?;
    if result.truncated {
        return Err(message("This image is larger than the 8 MB limit."));
    }
    let image = validate_studio_image(&result.bytes, Some(&result.media_type), &StudioLimits::default())
        .map_err(|e| ImageFetchError::Message(e.message))?;
    Ok((image, result.bytes))
}

/// `fetchTranscriptImage`. No cookies, keys or referrer are sent.
pub fn fetch_transcript_image(value: &str, options: &WebFetchOptions) -> Result<TranscriptImage, ImageFetchError> {
    let (image, bytes) = fetch_transcript_image_bytes(value, options)?;
    Ok(TranscriptImage {
        mime_type: image.media_type.to_owned(),
        width: image.width,
        height: image.height,
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
    })
}

/// A studio image error (`StudioAssetError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudioImageError {
    /// `invalid_image` or `too_large`.
    pub code: &'static str,
    /// The message.
    pub message: String,
}

/// Limits that can only tighten the display limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioLimits {
    /// Longest edge.
    pub max_edge: u64,
    /// Pixel count.
    pub max_pixels: u64,
}

impl Default for StudioLimits {
    fn default() -> Self {
        Self { max_edge: MAX_DISPLAY_IMAGE_DIMENSION, max_pixels: MAX_DISPLAY_IMAGE_PIXELS }
    }
}

/// A validated image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedImage {
    /// Sniffed type.
    pub media_type: &'static str,
    /// Width.
    pub width: u64,
    /// Height.
    pub height: u64,
}

/// `sniffStudioImageType`: content decides the type.
pub fn sniff_studio_image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

fn u16_be(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from(u16::from_be_bytes([*b.get(o)?, *b.get(o + 1)?])))
}
fn u16_le(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from(u16::from_le_bytes([*b.get(o)?, *b.get(o + 1)?])))
}
fn u32_be(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from(u32::from_be_bytes([*b.get(o)?, *b.get(o + 1)?, *b.get(o + 2)?, *b.get(o + 3)?])))
}
fn u32_le(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from(u32::from_le_bytes([*b.get(o)?, *b.get(o + 1)?, *b.get(o + 2)?, *b.get(o + 3)?])))
}
fn u24_le(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from(*b.get(o)?) | (u64::from(*b.get(o + 1)?) << 8) | (u64::from(*b.get(o + 2)?) << 16))
}

fn jpeg_dimensions(b: &[u8]) -> Option<(u64, u64)> {
    if b.len() < 4 || b[0] != 0xff || b[1] != 0xd8 {
        return None;
    }
    let mut offset = 2;
    while offset + 3 < b.len() {
        if b[offset] != 0xff {
            offset += 1;
            continue;
        }
        while offset < b.len() && b[offset] == 0xff {
            offset += 1;
        }
        let marker = *b.get(offset)?;
        offset += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if offset + 1 >= b.len() {
            break;
        }
        let len = usize::try_from(u16_be(b, offset)?).ok()?;
        if len < 2 || offset + len > b.len() {
            break;
        }
        let sof = (0xc0..=0xcf).contains(&marker) && ![0xc4, 0xc8, 0xcc].contains(&marker);
        if sof && len >= 7 {
            return Some((u16_be(b, offset + 5)?, u16_be(b, offset + 3)?));
        }
        offset += len;
    }
    None
}

fn webp_chunk_dimensions(b: &[u8], kind: &[u8], payload: usize, length: usize) -> Option<(u64, u64)> {
    if kind == b"VP8L" && length >= 5 && b.get(payload) == Some(&0x2f) {
        let packed = u32_le(b, payload + 1)?;
        return Some(((packed & 0x3fff) + 1, ((packed >> 14) & 0x3fff) + 1));
    }
    if kind == b"VP8 "
        && length >= 10
        && b.get(payload + 3) == Some(&0x9d)
        && b.get(payload + 4) == Some(&0x01)
        && b.get(payload + 5) == Some(&0x2a)
    {
        return Some((u16_le(b, payload + 6)? & 0x3fff, u16_le(b, payload + 8)? & 0x3fff));
    }
    None
}

fn inspect_webp(b: &[u8]) -> Option<(u64, u64)> {
    if b.len() < 20 || &b[0..4] != b"RIFF" || &b[8..12] != b"WEBP" || u32_le(b, 4)? + 8 != b.len() as u64 {
        return None;
    }
    let mut offset = 12;
    let mut canvas = None;
    let mut image = None;
    while offset + 8 <= b.len() {
        let kind = &b[offset..offset + 4];
        let length = usize::try_from(u32_le(b, offset + 4)?).ok()?;
        let payload = offset + 8;
        let end = payload.checked_add(length)?;
        let padded = end + (length & 1);
        if end > b.len() || padded > b.len() {
            return None;
        }
        if kind == b"ANIM" || kind == b"ANMF" {
            return None;
        }
        if kind == b"VP8X" {
            if canvas.is_some() || length != 10 || (b[payload] & 0x02) != 0 {
                return None;
            }
            canvas = Some((u24_le(b, payload + 4)? + 1, u24_le(b, payload + 7)? + 1));
        }
        if kind == b"VP8 " || kind == b"VP8L" {
            if image.is_some() {
                return None;
            }
            image = Some(webp_chunk_dimensions(b, kind, payload, length)?);
        }
        offset = padded;
    }
    let image = image?;
    if offset != b.len() {
        return None;
    }
    if let Some(c) = canvas
        && c != image
    {
        return None;
    }
    Some(canvas.unwrap_or(image))
}

fn valid_png_structure(b: &[u8]) -> bool {
    let mut offset = 8;
    let mut saw_header = false;
    let mut saw_data = false;
    while offset + 12 <= b.len() {
        let Some(length) = u32_be(b, offset).and_then(|l| usize::try_from(l).ok()) else { return false };
        let Some(end) = (offset + 12).checked_add(length) else { return false };
        if end > b.len() {
            return false;
        }
        let kind = &b[offset + 4..offset + 8];
        if kind == b"acTL" || kind == b"fcTL" || kind == b"fdAT" {
            return false;
        }
        if !saw_header {
            if kind != b"IHDR" || length != 13 {
                return false;
            }
            saw_header = true;
        } else if kind == b"IHDR" {
            return false;
        }
        if kind == b"IDAT" {
            saw_data = true;
        }
        if kind == b"IEND" {
            return length == 0 && saw_data && end == b.len();
        }
        offset = end;
    }
    false
}

/// `displayImageDimensions` for the raster types this port accepts.
pub fn display_image_dimensions(bytes: &[u8], mime_type: &str) -> Option<(u64, u64)> {
    match mime_type {
        "image/png" if bytes.len() >= 24 => Some((u32_be(bytes, 16)?, u32_be(bytes, 20)?)),
        "image/jpeg" => jpeg_dimensions(bytes),
        "image/webp" if bytes.len() >= 20 => inspect_webp(bytes),
        _ => None,
    }
}

/// Whether `bytes` has a complete, single-frame raster structure for `mime_type` (`hasValidRasterStructure`).
pub fn valid_raster_structure(bytes: &[u8], mime_type: &str) -> bool {
    match mime_type {
        "image/png" => valid_png_structure(bytes),
        "image/jpeg" => bytes.len() >= 4 && bytes.ends_with(&[0xff, 0xd9]),
        "image/webp" => inspect_webp(bytes).is_some(),
        _ => false,
    }
}

/// `validateStudioImage`.
pub fn validate_studio_image(
    bytes: &[u8],
    declared: Option<&str>,
    limits: &StudioLimits,
) -> Result<ValidatedImage, StudioImageError> {
    let invalid = |m: &str| StudioImageError { code: "invalid_image", message: m.to_owned() };
    let Some(media_type) = sniff_studio_image_type(bytes) else {
        return Err(invalid("Only PNG, JPEG and WebP images are supported."));
    };
    if let Some(declared) = declared {
        let d = declared.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        if d != media_type && !(d == "image/jpg" && media_type == "image/jpeg") {
            return Err(invalid("The declared image type does not match its contents."));
        }
    }
    let Some((width, height)) = display_image_dimensions(bytes, media_type).filter(|(w, h)| *w >= 1 && *h >= 1) else {
        return Err(invalid("The image is malformed."));
    };
    if width > limits.max_edge || height > limits.max_edge || width * height > limits.max_pixels {
        return Err(StudioImageError {
            code: "too_large",
            message: "The image is too large to decode safely.".to_owned(),
        });
    }
    if !valid_raster_structure(bytes, media_type) {
        return Err(invalid("The image is malformed or has unsupported image data."));
    }
    if width > MAX_DISPLAY_IMAGE_DIMENSION
        || height > MAX_DISPLAY_IMAGE_DIMENSION
        || width * height > MAX_DISPLAY_IMAGE_PIXELS
    {
        return Err(invalid("The image is too large to decode safely (max 20,000,000 pixels)."));
    }
    Ok(ValidatedImage { media_type, width, height })
}
