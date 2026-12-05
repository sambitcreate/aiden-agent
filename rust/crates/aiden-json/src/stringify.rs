//! `JSON.stringify`.

use crate::{JsString, Value, js_number_to_string};

/// `JSON.stringify(value)`.
pub fn to_string(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, None, 0);
    out
}

/// `JSON.stringify(value, null, 2)`.
pub fn to_string_pretty(value: &Value) -> String {
    to_string_indent(value, "  ")
}

/// `JSON.stringify(value, null, indent)` with a string indent (JavaScript truncates it to 10
/// characters; so does this).
pub fn to_string_indent(value: &Value, indent: &str) -> String {
    let indent: String = indent.chars().take(10).collect();
    let mut out = String::new();
    write_value(&mut out, value, if indent.is_empty() { None } else { Some(&indent) }, 0);
    out
}

fn newline(out: &mut String, indent: Option<&str>, depth: usize) {
    if let Some(indent) = indent {
        out.push('\n');
        for _ in 0..depth {
            out.push_str(indent);
        }
    }
}

fn write_value(out: &mut String, value: &Value, indent: Option<&str>, depth: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => {
            if n.is_finite() {
                out.push_str(&js_number_to_string(*n));
            } else {
                out.push_str("null");
            }
        }
        Value::String(s) => write_js_string(out, s),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, indent, depth + 1);
                write_value(out, item, indent, depth + 1);
            }
            newline(out, indent, depth);
            out.push(']');
        }
        Value::Object(object) => {
            if object.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (key, item)) in object.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, indent, depth + 1);
                write_str(out, key);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                write_value(out, item, indent, depth + 1);
            }
            newline(out, indent, depth);
            out.push('}');
        }
    }
}

fn write_js_string(out: &mut String, s: &JsString) {
    match s.units() {
        None => write_str(out, s.as_str()),
        Some(units) => {
            out.push('"');
            for c in char::decode_utf16(units.iter().copied()) {
                match c {
                    Ok(c) => escape_char(out, c),
                    Err(e) => out.push_str(&format!("\\u{:04x}", e.unpaired_surrogate())),
                }
            }
            out.push('"');
        }
    }
}

/// Quote `s` as `JSON.stringify` does.
pub(crate) fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        escape_char(out, c);
    }
    out.push('"');
}

fn escape_char(out: &mut String, c: char) {
    match c {
        '"' => out.push_str("\\\""),
        '\\' => out.push_str("\\\\"),
        '\u{8}' => out.push_str("\\b"),
        '\u{c}' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
        c => out.push(c),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;

    #[test]
    fn pretty_matches_two_space_stringify() {
        let v = parse(r#"{"a":[1,{"b":[]},{}],"c":"x"}"#).unwrap();
        assert_eq!(
            to_string_pretty(&v),
            "{\n  \"a\": [\n    1,\n    {\n      \"b\": []\n    },\n    {}\n  ],\n  \"c\": \"x\"\n}"
        );
        assert_eq!(to_string(&v), r#"{"a":[1,{"b":[]},{}],"c":"x"}"#);
    }

    #[test]
    fn escapes_like_javascript() {
        let v = parse(r#"["\u0001\u001f\b\f\n\r\t\"\\\/\u2028é","\ud800x"]"#).unwrap();
        assert_eq!(to_string(&v), "[\"\\u0001\\u001f\\b\\f\\n\\r\\t\\\"\\\\/\u{2028}é\",\"\\ud800x\"]");
    }

    #[test]
    fn non_finite_numbers_are_null_and_negative_zero_is_zero() {
        let v = Value::Array(vec![Value::Number(f64::NAN), Value::Number(f64::INFINITY), Value::Number(-0.0)]);
        assert_eq!(to_string(&v), "[null,null,0]");
    }
}
