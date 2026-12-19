//! UTF-16 bounded prefix and clipping helpers (`renderer/shared/unicode-prefix.ts`)
//! plus shared JS math/string utilities.

use aiden_core::{Utf16Index, utf16_len};

/// JavaScript `Math.round(x)` semantics (ties toward +infinity, `-0.0` normalized to `0.0`).
pub(crate) fn js_round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let r = aiden_json::js_round(x);
    if r == 0.0 { 0.0 } else { r }
}

/// `js_round` returning `i64` for finite values inside `i64` range.
pub(crate) fn js_round_i64(x: f64) -> i64 {
    js_round(x) as i64
}

/// Slice a `&str` to at most `max_code_units` UTF-16 code units, stopping before any character
/// that would be split across a surrogate pair.
pub(crate) fn slice_utf16_floor(value: &str, max_code_units: usize) -> &str {
    if value.is_ascii() {
        return &value[..max_code_units.min(value.len())];
    }
    let index = Utf16Index::new(value);
    if index.utf16_len() <= max_code_units {
        return value;
    }
    &value[..index.floor_byte(max_code_units)]
}

/// Bounded UTF-16 prefix that never separates a valid surrogate pair (includes the full pair if
/// the cut falls in the middle, matching `boundedUnicodePrefix`).
pub fn bounded_unicode_prefix(value: &str, max_code_units: usize) -> &str {
    if value.is_ascii() {
        return &value[..max_code_units.min(value.len())];
    }
    let mut u16_count = 0usize;
    for (byte_idx, ch) in value.char_indices() {
        if u16_count >= max_code_units {
            return &value[..byte_idx];
        }
        u16_count += ch.len_utf16();
    }
    value
}

/// `value` itself when it fits in `max_code_units`, otherwise cut and ended with `ellipsis` so
/// the whole is at most `max_code_units` UTF-16 code units long. Never separates a surrogate pair.
pub fn clipped_unicode(value: &str, max_code_units: usize, ellipsis: &str) -> String {
    if utf16_len(value) <= max_code_units {
        return value.to_owned();
    }
    let ell_len = utf16_len(ellipsis);
    let end = max_code_units.saturating_sub(ell_len);
    let prefix = slice_utf16_floor(value, end);
    format!("{prefix}{ellipsis}")
}

/// `encodeURIComponent` per ECMA-262.
pub(crate) fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if matches!(
            *byte,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'!'
                | b'~'
                | b'*'
                | b'\''
                | b'('
                | b')'
        ) {
            out.push(*byte as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

/// `decodeURIComponent` per ECMA-262: decodes `%XX` sequences into valid UTF-8, or `None` on
/// malformed percent escapes or invalid UTF-8.
pub(crate) fn decode_uri_component(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_round_handles_infinities_and_nan() {
        assert_eq!(js_round(f64::INFINITY), f64::INFINITY);
        assert_eq!(js_round(f64::NEG_INFINITY), f64::NEG_INFINITY);
        assert!(js_round(f64::NAN).is_nan());
        assert_eq!(js_round(-0.5), 0.0);
        assert!(!js_round(-0.5).is_sign_negative());
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
    }
}
