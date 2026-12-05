//! Length bounds as the TS parsers count them: `characterLength` (Unicode scalars, `for…of`)
//! for public text ceilings and `.length` (UTF-16 units) for timeline offsets.

pub use aiden_core::{Utf16Index, utf16_len};

use crate::error::{ProtoError, fail};

/// `characterLength`: Unicode scalar values.
pub fn scalar_len(value: &str) -> usize {
    value.chars().count()
}

/// `boundedText`: a string of 1 (or 0 with `allow_empty`) through `maximum` Unicode scalars.
/// `&str` cannot hold a lone surrogate, so `isValidJsonString` holds by construction; a
/// [`aiden_json::JsString`] is checked by [`bounded_js_text`].
pub fn bounded_text<'a>(value: &'a str, label: &str, maximum: usize, allow_empty: bool) -> Result<&'a str, ProtoError> {
    if (!allow_empty && value.is_empty()) || scalar_len(value) > maximum {
        return fail(bounded_message(label, maximum, allow_empty));
    }
    Ok(value)
}

/// `boundedText` over a JSON value: rejects non-strings and lone surrogates too.
pub fn bounded_js_text<'a>(
    value: Option<&'a aiden_json::Value>,
    label: &str,
    maximum: usize,
    allow_empty: bool,
) -> Result<&'a str, ProtoError> {
    match value {
        Some(aiden_json::Value::String(text)) if !text.has_lone_surrogates() => {
            bounded_text(text.as_str(), label, maximum, allow_empty)
        }
        _ => fail(bounded_message(label, maximum, allow_empty)),
    }
}

fn bounded_message(label: &str, maximum: usize, allow_empty: bool) -> String {
    format!("{label} must be {} {maximum} characters.", if allow_empty { "at most" } else { "1–" })
}
