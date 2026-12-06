//! `main/services/mcp-tool-schema.ts`: provider-safe normalization for MCP tool input schemas.
//!
//! Rust MCP servers built with `schemars` annotate numeric fields with formats such as `uint32`,
//! `int8`, `uint`, or `double`. Those are not JSON Schema formats, and some providers reject tool
//! definitions that carry them. This removes those formats and, where a width is meaningful and
//! representable as an exact JSON number, re-expresses it as `minimum` / `maximum`.
//!
//! The normalizer is pure: it never mutates its input, and it leaves every other keyword,
//! including standard formats (`date-time`, `uri`, ...), untouched. Every schema object, and every
//! name map such as `properties`, comes out with its keys in sorted order. Arrays and literal
//! values (`enum`, `default`, `required`, ...) keep their order.

use std::cmp::Ordering;

use aiden_json::{Object, Value};

/// Non-standard numeric formats emitted by schemars (and OpenAPI-flavoured generators).
/// 64/128-bit and pointer-width bounds are omitted where they exceed exact JSON numbers.
pub fn numeric_format_range(format: &str) -> Option<(Option<f64>, Option<f64>)> {
    let range = match format {
        "int8" => (Some(-128.0), Some(127.0)),
        "int16" => (Some(-32_768.0), Some(32_767.0)),
        "int32" => (Some(-2_147_483_648.0), Some(2_147_483_647.0)),
        "int64" | "int128" | "int" | "float" | "double" | "float32" | "float64" => (None, None),
        "uint8" => (Some(0.0), Some(255.0)),
        "uint16" => (Some(0.0), Some(65_535.0)),
        "uint32" => (Some(0.0), Some(4_294_967_295.0)),
        "uint64" | "uint128" | "uint" => (Some(0.0), None),
        _ => return None,
    };
    Some(range)
}

fn is_subschema_keyword(key: &str) -> bool {
    matches!(
        key,
        "additionalProperties"
            | "additionalItems"
            | "unevaluatedProperties"
            | "unevaluatedItems"
            | "contains"
            | "propertyNames"
            | "not"
            | "if"
            | "then"
            | "else"
            | "items"
    )
}

fn is_subschema_array_keyword(key: &str) -> bool {
    matches!(key, "allOf" | "anyOf" | "oneOf" | "prefixItems" | "items")
}

fn is_subschema_map_keyword(key: &str) -> bool {
    matches!(key, "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" | "dependencies")
}

fn allows_numbers(value: Option<&Value>) -> bool {
    match value {
        None => true,
        Some(Value::Array(types)) => types.iter().any(|entry| matches!(entry.as_str(), Some("integer" | "number"))),
        Some(entry) => matches!(entry.as_str(), Some("integer" | "number")),
    }
}

fn tighten(object: &mut Object, key: &str, bound: Option<f64>) {
    let Some(bound) = bound else { return };
    let current = object.get(key).and_then(Value::as_f64).filter(|value| value.is_finite());
    let next = match current {
        None => bound,
        Some(current) if key == "minimum" => current.max(bound),
        Some(current) => current.min(bound),
    };
    object.insert(key.to_owned(), Value::Number(next));
}

/// Code-unit order, the same on every host and locale (`a < b` in JavaScript).
fn by_key(left: &str, right: &str) -> Ordering {
    let mut left = left.encode_utf16();
    let mut right = right.encode_utf16();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(a), Some(b)) => match a.cmp(&b) {
                Ordering::Equal => continue,
                other => return other,
            },
        }
    }
}

fn sort_object(object: &Object) -> Object {
    let mut entries: Vec<(String, Value)> = object.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    entries.sort_by(|(left, _), (right, _)| by_key(left.as_str(), right.as_str()));
    let mut sorted = Object::new();
    for (key, value) in entries {
        sorted.insert(key, value);
    }
    sorted
}

fn normalize_value(value: &Value) -> Value {
    let Value::Object(source) = value else {
        return match value {
            Value::Array(items) => Value::Array(items.iter().map(normalize_value).collect()),
            other => other.clone(),
        };
    };
    let mut target = Object::new();
    for (key, entry) in source.iter() {
        let normalized = if is_subschema_map_keyword(key) {
            match entry {
                Value::Object(map) => {
                    let mut sorted: Vec<(&String, &Value)> = map.iter().collect();
                    sorted.sort_by(|(left, _), (right, _)| by_key(left.as_str(), right.as_str()));
                    let mut out = Object::new();
                    for (name, schema) in sorted {
                        out.insert(name.clone(), normalize_value(schema));
                    }
                    Value::Object(out)
                }
                other => other.clone(),
            }
        } else if is_subschema_array_keyword(key) {
            match entry {
                Value::Array(items) => Value::Array(items.iter().map(normalize_value).collect()),
                other => other.clone(),
            }
        } else if is_subschema_keyword(key) {
            match entry {
                Value::Object(_) => normalize_value(entry),
                other => other.clone(),
            }
        } else {
            entry.clone()
        };
        target.insert(key.clone(), normalized);
    }
    let format = target.get("format").and_then(Value::as_str).map(str::to_lowercase);
    if let Some(range) = format.as_deref().and_then(numeric_format_range) {
        target.remove("format");
        if allows_numbers(target.get("type")) {
            tighten(&mut target, "minimum", range.0);
            tighten(&mut target, "maximum", range.1);
        }
    }
    Value::Object(sort_object(&target))
}

/// `normalizeMcpToolInputSchema`: a copy with non-standard numeric formats replaced by portable
/// range constraints. Non-object input is returned unchanged.
pub fn normalize_mcp_tool_input_schema(schema: &Value) -> Value {
    normalize_value(schema)
}
