//! Pixel dimensions read from the header of a base64 raster image (`renderer/shared/
//! image-dimensions.ts`), so a transcript can reserve an image's box before it decodes. Only a
//! bounded prefix is decoded, and nothing here says the image itself is valid.

use base64::Engine as _;

/// JPEG metadata can precede the frame header; scan at most this many bytes.
const MAX_JPEG_HEADER_BYTES: usize = 64 * 1024;
const HEADER_BYTES: usize = 64;
const MAX_SIDE: u32 = 65_535;

/// Reads `(width, height)` from an image's first bytes.
type HeaderReader = fn(&[u8]) -> Option<(u32, u32)>;

/// `imagePixelSize`: `None` when the header is unreadable or implausible, or the type has no
/// reader here.
pub fn image_pixel_size(mime_type: &str, base64: &str) -> Option<(u32, u32)> {
    let (reader, limit): (HeaderReader, usize) = match mime_type {
        "image/png" => (png, HEADER_BYTES),
        "image/gif" => (gif, HEADER_BYTES),
        "image/webp" => (webp, HEADER_BYTES),
        "image/bmp" => (bmp, HEADER_BYTES),
        "image/jpeg" => (jpeg, MAX_JPEG_HEADER_BYTES),
        _ => return None,
    };
    let chars = base64.len().min(limit.div_ceil(3) * 4);
    let prefix = base64.as_bytes().get(..chars - chars % 4)?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(prefix).ok()?;
    reader(&bytes).filter(|(width, height)| (1..=MAX_SIDE).contains(width) && (1..=MAX_SIDE).contains(height))
}

fn take<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at + N)?.try_into().ok()
}

fn u16_be(bytes: &[u8], at: usize) -> Option<u32> {
    take(bytes, at).map(u16::from_be_bytes).map(u32::from)
}

fn u16_le(bytes: &[u8], at: usize) -> Option<u32> {
    take(bytes, at).map(u16::from_le_bytes).map(u32::from)
}

fn u24_le(bytes: &[u8], at: usize) -> Option<u32> {
    take(bytes, at).map(|[a, b, c]: [u8; 3]| u32::from_le_bytes([a, b, c, 0]))
}

fn png(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 24 || !b.starts_with(&[0x89, 0x50]) || b[12] != 0x49 || b[15] != 0x52 {
        return None;
    }
    Some((take(b, 16).map(u32::from_be_bytes)?, take(b, 20).map(u32::from_be_bytes)?))
}

fn gif(b: &[u8]) -> Option<(u32, u32)> {
    b.starts_with(b"GIF").then(|| Some((u16_le(b, 6)?, u16_le(b, 8)?))).flatten()
}

fn bmp(b: &[u8]) -> Option<(u32, u32)> {
    if !b.starts_with(b"BM") {
        return None;
    }
    // A negative height means top-down rows.
    Some((take(b, 18).map(i32::from_le_bytes)?.unsigned_abs(), take(b, 22).map(i32::from_le_bytes)?.unsigned_abs()))
}

fn webp(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 30 || !b.starts_with(b"RIFF") || &b[8..12] != b"WEBP" {
        return None;
    }
    match &b[12..16] {
        b"VP8 " => Some((u16_le(b, 26)? & 0x3fff, u16_le(b, 28)? & 0x3fff)),
        b"VP8L" => {
            let bits = take(b, 21).map(u32::from_le_bytes)?;
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" => Some((u24_le(b, 24)? + 1, u24_le(b, 27)? + 1)),
        _ => None,
    }
}

fn jpeg(b: &[u8]) -> Option<(u32, u32)> {
    if !b.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    while at + 9 < b.len() {
        if b[at] != 0xff {
            return None;
        }
        let marker = b[at + 1];
        if marker == 0xff {
            at += 1;
            continue;
        }
        // SOF0-SOF15 except DHT (C4), JPG (C8) and DAC (CC).
        if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            return Some((u16_be(b, at + 7)?, u16_be(b, at + 5)?));
        }
        let length = u16_be(b, at + 2)?;
        if length < 2 {
            return None;
        }
        at += 2 + usize::try_from(length).ok()?;
    }
    None
}
