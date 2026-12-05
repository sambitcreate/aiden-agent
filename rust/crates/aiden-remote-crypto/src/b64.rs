//! Base64 helpers with Node's `Buffer` spellings: `base64url` is unpadded, `base64` is padded.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

/// `buffer.toString("base64url")`.
pub fn encode_base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// `buffer.toString("base64")`.
pub fn encode_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// `decodeBase64UrlExact`: strict canonical base64url of an exact byte length, or `None`.
pub fn decode_base64url_exact(value: &str, length: usize) -> Option<Vec<u8>> {
    if value.len() > 16_384 {
        return None;
    }
    if !value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return None;
    }
    let bytes = decode_base64url_canonical(value)?;
    (bytes.len() == length).then_some(bytes)
}

/// Decode unpadded base64url and require that re-encoding gives back `value`
/// (`Buffer.from(v, "base64url").toString("base64url") === v`).
pub(crate) fn decode_base64url_canonical(value: &str) -> Option<Vec<u8>> {
    let bytes = URL_SAFE_NO_PAD.decode(value).ok()?;
    (encode_base64url(&bytes) == value).then_some(bytes)
}

/// Decode padded standard base64 and require a canonical round trip.
pub(crate) fn decode_base64_canonical(value: &str) -> Option<Vec<u8>> {
    let bytes = STANDARD.decode(value).ok()?;
    (encode_base64(&bytes) == value).then_some(bytes)
}
