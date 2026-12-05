//! Port of `main/services/bounded-json.ts`: copy untrusted JSON-shaped values under node, depth
//! and size budgets.
//!
//! The TS version also rejects JavaScript-only shapes (cycles, accessors, sparse arrays, class
//! instances, `undefined`, functions, symbols, bigints). A Rust [`Value`] cannot hold any of those;
//! the one it can (a non-finite number) is rejected the same way.

use crate::{JsString, Object, Value};

/// Work and size limits for copying untrusted JSON-shaped values.
#[derive(Clone, Copy)]
pub struct JsonCopyBounds {
    /// Maximum number of values visited, containers included.
    pub max_nodes: usize,
    /// Maximum nesting depth; the root is depth 0.
    pub max_depth: usize,
    /// Size budget charged per value; strings and keys cost `measure(text)` plus their JSON
    /// punctuation.
    pub max_size: i64,
    /// Size of a string or key, before quoting.
    pub measure: fn(&JsString) -> i64,
}

impl std::fmt::Debug for JsonCopyBounds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsonCopyBounds")
            .field("max_nodes", &self.max_nodes)
            .field("max_depth", &self.max_depth)
            .field("max_size", &self.max_size)
            .finish_non_exhaustive()
    }
}

/// Exact UTF-8 size, for budgets stated in bytes (`Buffer.byteLength(text, "utf8")`; a lone
/// surrogate counts 3 bytes, as Node encodes it to U+FFFD).
pub fn utf8_size(text: &JsString) -> i64 {
    text.as_str().len() as i64
}

/// Upper bound of JSON-escaped length (every UTF-16 unit as `\uXXXX`).
pub fn worst_case_json_size(text: &JsString) -> i64 {
    text.utf16_len() as i64 * 6
}

struct Limit;

/// Copy `value` or return `None` as soon as a bound is exceeded.
pub fn copy_bounded_json(value: &Value, bounds: &JsonCopyBounds) -> Option<Value> {
    let mut nodes = 0usize;
    let mut remaining = bounds.max_size;
    copy(value, 0, bounds, &mut nodes, &mut remaining).ok()
}

fn copy(
    entry: &Value,
    depth: usize,
    bounds: &JsonCopyBounds,
    nodes: &mut usize,
    remaining: &mut i64,
) -> Result<Value, Limit> {
    *nodes += 1;
    if *nodes > bounds.max_nodes || depth > bounds.max_depth || *remaining <= 0 {
        return Err(Limit);
    }
    match entry {
        Value::Null | Value::Bool(_) => {
            *remaining -= 5;
            Ok(entry.clone())
        }
        Value::Number(n) if n.is_finite() => {
            *remaining -= 32;
            Ok(entry.clone())
        }
        Value::Number(_) => Err(Limit),
        Value::String(s) => {
            *remaining -= (bounds.measure)(s) + 2;
            if *remaining < 0 {
                return Err(Limit);
            }
            Ok(entry.clone())
        }
        Value::Array(items) => {
            *remaining -= 2;
            let mut out = Vec::with_capacity(items.len().min(bounds.max_nodes));
            for (index, item) in items.iter().enumerate() {
                *remaining -= (bounds.measure)(&JsString::from(index.to_string())) + 4;
                out.push(copy(item, depth + 1, bounds, nodes, remaining)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(object) => {
            *remaining -= 2;
            let mut out = Object::new();
            for (key, item) in object {
                *remaining -= (bounds.measure)(&JsString::from(key.as_str())) + 4;
                let next = copy(item, depth + 1, bounds, nodes, remaining)?;
                out.insert(key.clone(), next);
            }
            Ok(Value::Object(out))
        }
    }
}
