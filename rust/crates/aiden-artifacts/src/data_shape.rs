//! One-line descriptions of a source's data for the model (`main/services/workspace-artifacts/data-shape.ts`).

use std::collections::HashSet;

use serde_json::{Map, Value};

use crate::markup_edits::utf16_len;

const MAX_SHAPE_CHARS: usize = 240;
const MAX_SAMPLE_CHARS: usize = 240;
const ITEMS_READ: usize = 25;
const MAX_FIELDS: usize = 12;
const MAX_DEPTH: usize = 3;
const MAX_ALTERNATIVES: usize = 3;

/// `escapeForModel(text)`: escapes U+0085, U+2028, U+2029, U+202A–U+202E, U+2066–U+2069 as `\uXXXX`.
pub fn escape_for_model(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let code = ch as u32;
        if code == 0x0085
            || code == 0x2028
            || code == 0x2029
            || (0x202a..=0x202e).contains(&code)
            || (0x2066..=0x2069).contains(&code)
        {
            out.push_str(&format!("\\u{code:04x}"));
        } else {
            out.push(ch);
        }
    }
    out
}

/// `quoteForModel(value)`.
pub fn quote_for_model(value: &Value) -> String {
    let serialized = serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned());
    escape_for_model(&serialized)
}

fn bounded(text: &str, max: usize) -> String {
    let escaped = escape_for_model(text);
    if utf16_len(&escaped) <= max {
        return escaped;
    }
    let mut kept = String::new();
    let mut units = 0usize;
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let written = escape_for_model(s);
        let wlen = utf16_len(&written);
        if units + wlen > max.saturating_sub(1) {
            break;
        }
        kept.push_str(&written);
        units += wlen;
    }
    kept.push('…');
    kept
}

fn is_plain_field_name(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn field_name(key: &str) -> String {
    if is_plain_field_name(key) {
        key.to_owned()
    } else {
        serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_owned())
    }
}

fn object_shape(objects: &[&Map<String, Value>], depth: usize) -> String {
    let mut keys: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for object in objects {
        for key in object.keys() {
            if seen.insert(key.as_str()) {
                keys.push(key.as_str());
            }
        }
    }
    if keys.is_empty() {
        return "{}".to_owned();
    }
    let mut fields: Vec<String> = keys
        .iter()
        .take(MAX_FIELDS)
        .map(|&key| {
            let present: Vec<&Value> = objects.iter().filter_map(|o| o.get(key)).collect();
            let optional = if present.len() < objects.len() { "?" } else { "" };
            format!("{}{optional}: {}", field_name(key), shape_of(&present, depth + 1))
        })
        .collect();
    if keys.len() > MAX_FIELDS {
        fields.push(format!("…{} more", keys.len() - MAX_FIELDS));
    }
    format!("{{{}}}", fields.join(", "))
}

fn shape_of(values: &[&Value], depth: usize) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut has_string = false;
    let mut has_number = false;
    let mut has_boolean = false;
    let mut has_null = false;
    let mut arrays: Vec<&Vec<Value>> = Vec::new();
    let mut objects: Vec<&Map<String, Value>> = Vec::new();
    for &value in values {
        match value {
            Value::Null => has_null = true,
            Value::Bool(_) => has_boolean = true,
            Value::Number(_) => has_number = true,
            Value::String(_) => has_string = true,
            Value::Array(arr) => arrays.push(arr),
            Value::Object(map) => objects.push(map),
        }
    }
    if has_string {
        parts.push("string".to_owned());
    }
    if has_number {
        parts.push("number".to_owned());
    }
    if has_boolean {
        parts.push("boolean".to_owned());
    }
    if !arrays.is_empty() {
        let mut items: Vec<&Value> = Vec::new();
        for arr in arrays {
            for item in arr.iter().take(ITEMS_READ) {
                items.push(item);
                if items.len() >= ITEMS_READ {
                    break;
                }
            }
            if items.len() >= ITEMS_READ {
                break;
            }
        }
        if items.is_empty() {
            parts.push("array".to_owned());
        } else {
            parts.push(format!("array of {}", shape_of(&items, depth)));
        }
    }
    if !objects.is_empty() {
        if depth >= MAX_DEPTH {
            parts.push("object".to_owned());
        } else {
            let sample: Vec<&Map<String, Value>> = objects.into_iter().take(ITEMS_READ).collect();
            parts.push(object_shape(&sample, depth));
        }
    }
    if has_null {
        parts.push("null".to_owned());
    }
    if parts.is_empty() {
        return "unknown".to_owned();
    }
    if parts.len() > MAX_ALTERNATIVES { "mixed".to_owned() } else { parts.join(" | ") }
}

/// `describeDataShape(value)`.
pub fn describe_data_shape(value: &Value) -> String {
    let shape = if let Value::Array(arr) = value {
        if arr.is_empty() {
            "array(0)".to_owned()
        } else {
            let sample: Vec<&Value> = arr.iter().take(ITEMS_READ).collect();
            format!("array({}) of {}", arr.len(), shape_of(&sample, 0))
        }
    } else {
        shape_of(&[value], 0)
    };
    bounded(&shape, MAX_SHAPE_CHARS)
}

/// `describeDataSample(value)`.
pub fn describe_data_sample(value: &Value) -> String {
    let sample_owned: Value;
    let target = match value {
        Value::Array(arr) if arr.len() > 2 => {
            let mut items = vec![arr[0].clone(), arr[1].clone()];
            items.push(Value::String(format!("…{} more", arr.len() - 2)));
            sample_owned = Value::Array(items);
            &sample_owned
        }
        other => other,
    };
    let serialized = serde_json::to_string(target).unwrap_or_else(|_| "null".to_owned());
    bounded(&serialized, MAX_SAMPLE_CHARS)
}

/// Shape and sample returned by [`describe_source_data`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceDataDescription {
    /// One-line shape description.
    pub shape: String,
    /// Short JSON sample.
    pub sample: String,
}

/// `describeSourceData(dataJson)`.
pub fn describe_source_data(data_json: Option<&str>) -> Option<SourceDataDescription> {
    let raw = data_json?;
    let value: Value = serde_json::from_str(raw).ok()?;
    Some(SourceDataDescription { shape: describe_data_shape(&value), sample: describe_data_sample(&value) })
}
