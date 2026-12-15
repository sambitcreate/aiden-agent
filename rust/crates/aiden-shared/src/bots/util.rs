//! Small shared helpers for the Bot shared-contract modules.

use aiden_json::{Object, Value};

use crate::js;

/// `hasWellFormedUtf16` for a JSON string: true when it holds no lone surrogate.
pub fn well_formed_js_string(value: &Value) -> Option<&str> {
    let text = value.as_js_string()?;
    (!text.has_lone_surrogates()).then(|| text.as_str())
}

/// `isBoundedBotText(value, maximumScalars, { allowEmpty })`.
pub fn is_bounded_bot_text_value(value: Option<&Value>, maximum_scalars: usize, allow_empty: bool) -> bool {
    let Some(text) = value.and_then(well_formed_js_string) else { return false };
    if !allow_empty && text.is_empty() {
        return false;
    }
    text.chars().count() <= maximum_scalars
}

/// `isBoundedBotText` for a Rust string (always well-formed UTF-16).
pub fn is_bounded_bot_text_str(text: &str, maximum_scalars: usize, allow_empty: bool) -> bool {
    (allow_empty || !text.is_empty()) && text.chars().count() <= maximum_scalars
}

/// `hasExactKeys(record, required, optional)`.
pub fn has_exact_keys(record: &Object, required: &[&str], optional: &[&str]) -> bool {
    required.iter().all(|key| record.contains_key(key))
        && record.keys().all(|key| required.contains(&key.as_str()) || optional.contains(&key.as_str()))
}

/// JavaScript truthiness of an optional JSON value.
pub fn truthy(value: Option<&Value>) -> bool {
    js::truthy(value)
}

/// `String.prototype.trim`, matching JavaScript whitespace.
pub fn js_trim(text: &str) -> &str {
    js::trim(text)
}

/// `String.prototype.trimEnd`, matching JavaScript whitespace.
pub fn trim_end_js(text: &str) -> &str {
    text.trim_end_matches(js::is_js_whitespace)
}

/// Collapse every run of JavaScript whitespace to one space and trim, as `text.replace(/\s+/gu, " ").trim()`.
pub fn collapse_js_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if js::is_js_whitespace(ch) {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    out
}

/// A non-negative, finite number as a JS number.
pub fn non_negative_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n >= 0.0 => Some(*n),
        _ => None,
    }
}

/// A safe integer number.
pub fn safe_integer(value: Option<&Value>) -> Option<f64> {
    js::safe_integer(value)
}
