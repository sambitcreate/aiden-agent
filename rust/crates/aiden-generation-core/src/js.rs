//! Small JavaScript-semantics helpers shared by the ported modules (UTF-16 lengths, `\s`
//! collapsing, `record()` reads over untyped values).

use aiden_json::{JsString, Object, Value};
use aiden_shared::js::{is_js_whitespace, is_safe_integer};

/// `value.length` of a Rust string: UTF-16 code units.
pub(crate) fn len16(value: &str) -> usize {
    value.encode_utf16().count()
}

/// `value.slice(0, n)` in UTF-16 units; may split a surrogate pair, as JavaScript does.
pub(crate) fn slice16(value: &str, n: usize) -> JsString {
    let units: Vec<u16> = value.encode_utf16().collect();
    if units.len() <= n { JsString::from(value) } else { JsString::from_utf16(&units[..n]) }
}

/// `value.replace(/\s+/gu, " ")`.
pub(crate) fn collapse_whitespace(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_space = false;
    for character in value.chars() {
        if is_js_whitespace(character) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(character);
            in_space = false;
        }
    }
    out
}

/// `value.trim()` over a [`JsString`] (a trailing lone surrogate is not whitespace and stays).
pub(crate) fn trim_js(value: &JsString) -> JsString {
    let units = value.to_utf16();
    let is_space = |unit: &u16| char::from_u32(u32::from(*unit)).is_some_and(is_js_whitespace);
    let start = units.iter().position(|unit| !is_space(unit)).unwrap_or(units.len());
    let end = units.iter().rposition(|unit| !is_space(unit)).map_or(start, |index| index + 1);
    JsString::from_utf16(&units[start..end.max(start)])
}

/// `record(value)[key]`: a key of a plain object, `None` (undefined) for anything else.
pub(crate) fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|object| object.get(key))
}

/// The number at `key` when it is a number.
pub(crate) fn number_at(object: &Object, key: &str) -> Option<f64> {
    object.get(key).and_then(Value::as_f64)
}

/// The string at `key` when it is a string.
pub(crate) fn str_at<'a>(object: &'a Object, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

/// `Number.isSafeInteger(value)` for an optional value.
pub(crate) fn safe_int(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|number| is_safe_integer(*number))
}

/// A JavaScript number as a [`Value`].
pub(crate) fn num(value: f64) -> Value {
    Value::Number(value)
}

/// JavaScript truthiness of an optional value (`undefined` is falsy).
pub(crate) fn truthy(value: Option<&Value>) -> bool {
    aiden_shared::js::truthy(value)
}
