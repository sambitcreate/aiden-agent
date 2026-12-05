//! JavaScript string helpers the composer needs (`renderer/shared/unicode-prefix.ts`, `\s`).

use aiden_shared::js::is_js_whitespace;

/// UTF-16 length, like `string.length`.
pub fn len16(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The byte offset of UTF-16 unit `units` (clamped; never splits a character).
fn byte_at_units(text: &str, units: usize) -> usize {
    let mut count = 0;
    for (byte, ch) in text.char_indices() {
        if count >= units {
            return byte;
        }
        count += ch.len_utf16();
    }
    text.len()
}

/// `boundedUnicodePrefix`: at most `max` UTF-16 units, extended to keep a surrogate pair whole.
pub fn bounded_unicode_prefix(value: &str, max: usize) -> &str {
    // A Rust `char` is never half a pair, so rounding up to the char boundary is the same rule.
    let mut count = 0;
    for (byte, ch) in value.char_indices() {
        if count >= max {
            return &value[..byte];
        }
        count += ch.len_utf16();
    }
    value
}

/// `clippedUnicode`: at most `max` UTF-16 units with an ellipsis, never splitting a pair.
pub fn clipped_unicode(value: &str, max: usize) -> String {
    clipped_unicode_with(value, max, "…")
}

/// `clippedUnicode` with a custom ellipsis.
pub fn clipped_unicode_with(value: &str, max: usize, ellipsis: &str) -> String {
    if len16(value) <= max {
        return value.to_owned();
    }
    let end = max.saturating_sub(len16(ellipsis));
    // Round down to a char boundary: a pair cut in half drops its high surrogate.
    let mut count = 0;
    let mut cut = 0;
    for (byte, ch) in value.char_indices() {
        if count + ch.len_utf16() > end {
            break;
        }
        count += ch.len_utf16();
        cut = byte + ch.len_utf8();
    }
    format!("{}{ellipsis}", &value[..cut])
}

/// `text.slice(0, units)` by UTF-16 units (char boundary).
pub fn slice16(text: &str, units: usize) -> &str {
    &text[..byte_at_units(text, units)]
}

/// `text.replace(/\s+/gu, " ")`.
pub fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if is_js_whitespace(ch) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    out
}

/// `text.trim()`.
pub fn trim(text: &str) -> &str {
    aiden_shared::js::trim(text)
}

/// `text.trim().length === 0`.
pub fn is_blank(text: &str) -> bool {
    trim(text).is_empty()
}
