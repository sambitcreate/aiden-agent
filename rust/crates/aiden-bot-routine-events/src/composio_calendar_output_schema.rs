//! Curated Calendar OUTPUT schema normalization (`main/services/bot-routine-events/composio-calendar-output-schema.ts`).
//! Only acyclic, root-local definition pointers are supported; this is not a general resolver.

use std::collections::{HashMap, HashSet};

use aiden_json::{Object, Value};

use crate::util::{BoundedBounds, copy_bounded, json_bytes};

pub type ComposioCalendarReferenceFailure = &'static str;

/// `ComposioCalendarOutputSchemaError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposioCalendarOutputSchemaError {
    pub failure: String,
    pub keyword: String,
    pub nodes: usize,
    pub depth: usize,
}

impl std::fmt::Display for ComposioCalendarOutputSchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Calendar output schema has an unsupported local reference.")
    }
}

impl std::error::Error for ComposioCalendarOutputSchemaError {}

const BOUNDS: BoundedBounds = BoundedBounds::new(12_000, 18, 256 * 1024);
const ANNOTATIONS: [&str; 6] = ["title", "description", "default", "examples", "deprecated", "$comment"];

fn safe_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && !["__proto__", "prototype", "constructor"].contains(&name)
}

struct Normalizer {
    nodes: usize,
    depth: usize,
    remaining_expanded_bytes: i64,
    tables: HashMap<String, Object>,
    used: HashSet<String>,
}

impl Normalizer {
    fn fail(&self, failure: &str, keyword: &str) -> ComposioCalendarOutputSchemaError {
        ComposioCalendarOutputSchemaError {
            failure: failure.to_owned(),
            keyword: keyword.to_owned(),
            nodes: self.nodes.min(513),
            depth: self.depth.min(13),
        }
    }

    fn bounded(&mut self, value: &Value, expanded: bool) -> Result<Value, ComposioCalendarOutputSchemaError> {
        let bounds =
            if expanded { BoundedBounds { max_size: self.remaining_expanded_bytes, ..BOUNDS } } else { BOUNDS };
        let Some(copy) = copy_bounded(value, bounds) else {
            return Err(self.fail(if expanded { "expansion_limit" } else { "invalid_json" }, "other"));
        };
        let bytes = json_bytes(&copy);
        if bytes > BOUNDS.max_size || (expanded && bytes > self.remaining_expanded_bytes) {
            return Err(self.fail(if expanded { "expansion_limit" } else { "invalid_json" }, "other"));
        }
        if expanded {
            self.remaining_expanded_bytes -= bytes;
        }
        Ok(copy)
    }

    fn expand(
        &mut self,
        value: &Value,
        level: usize,
        active: &mut HashSet<String>,
        at_root: bool,
    ) -> Result<Value, ComposioCalendarOutputSchemaError> {
        self.nodes += 1;
        self.depth = self.depth.max(level);
        if self.nodes > 512 || level > 12 {
            return Err(self.fail("expansion_limit", "other"));
        }
        if matches!(value, Value::Bool(_)) {
            return Ok(value.clone());
        }
        let Some(object) = value.as_object() else {
            return Err(self.fail("invalid_definition", "other"));
        };
        if let Some(reference) = object.get("$ref") {
            if object.keys().any(|key| key != "$ref" && !ANNOTATIONS.contains(&key.as_str())) {
                return Err(self.fail("reference_siblings", "$ref"));
            }
            let Some(reference) = reference.as_str() else {
                return Err(self.fail("unsupported_reference", "$ref"));
            };
            let rest = reference.strip_prefix("#/");
            let parts: Vec<&str> = rest.map(|rest| rest.split('/').collect()).unwrap_or_default();
            if parts.len() != 2 || !["$defs", "definitions"].contains(&parts[0]) || !safe_name(parts[1]) {
                return Err(self.fail("unsupported_reference", "$ref"));
            }
            let container = parts[0].to_owned();
            let name = parts[1].to_owned();
            let target = self
                .tables
                .get(&container)
                .and_then(|table| table.get(&name))
                .cloned()
                .ok_or_else(|| self.fail("missing_target", "$ref"))?;
            let key = format!("{container}/{name}");
            if active.contains(&key) {
                return Err(self.fail("cycle", "$ref"));
            }
            self.used.insert(key.clone());
            active.insert(key.clone());
            let expanded = self.expand(&target, level, active, false);
            active.remove(&key);
            return expanded;
        }
        let mut result = Object::new();
        for (key, entry) in object.iter() {
            if key == "$defs" || key == "definitions" {
                if !at_root {
                    return Err(self.fail("nested_definitions", key));
                }
                continue;
            }
            match key.as_str() {
                "properties" => {
                    let Some(properties) = entry.as_object() else {
                        return Err(self.fail("invalid_definition", "properties"));
                    };
                    let mut expanded_properties = Object::new();
                    for (name, child) in properties.iter() {
                        let expanded = self.expand(child, level + 1, active, false)?;
                        expanded_properties.insert(name.clone(), expanded);
                    }
                    result.insert("properties", Value::Object(expanded_properties));
                }
                "items" | "additionalProperties" => {
                    let expanded = self.expand(entry, level + 1, active, false)?;
                    result.insert(key.clone(), expanded);
                }
                "anyOf" | "oneOf" | "allOf" => {
                    let Some(branches) = entry.as_array() else {
                        return Err(self.fail("invalid_definition", key));
                    };
                    if branches.len() > 8 {
                        return Err(self.fail("invalid_definition", key));
                    }
                    let mut expanded_branches = Vec::with_capacity(branches.len());
                    for child in branches {
                        expanded_branches.push(self.expand(child, level + 1, active, false)?);
                    }
                    result.insert(key.clone(), Value::Array(expanded_branches));
                }
                _ => {
                    result.insert(key.clone(), entry.clone());
                }
            }
        }
        Ok(Value::Object(result))
    }
}

/// Result of normalizing one output schema.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedComposioCalendarOutputSchema {
    pub schema: Value,
    pub audit: Option<Value>,
}

/// `normalizeComposioCalendarOutputSchema`.
pub fn normalize_composio_calendar_output_schema(
    value: &Value,
) -> Result<NormalizedComposioCalendarOutputSchema, ComposioCalendarOutputSchemaError> {
    let mut normalizer = Normalizer {
        nodes: 0,
        depth: 0,
        remaining_expanded_bytes: BOUNDS.max_size,
        tables: HashMap::new(),
        used: HashSet::new(),
    };
    let root = normalizer.bounded(value, false)?;
    let Some(root_object) = root.as_object() else {
        return Err(normalizer.fail("invalid_json", "other"));
    };
    let mut table_order: Vec<String> = Vec::new();
    for key in ["$defs", "definitions"] {
        if let Some(table_value) = root_object.get(key) {
            let Some(table) = table_value.as_object() else {
                return Err(normalizer.fail("invalid_definition", key));
            };
            for name in table.keys() {
                if !safe_name(name) {
                    return Err(normalizer.fail("invalid_definition", key));
                }
            }
            table_order.push(key.to_owned());
            normalizer.tables.insert(key.to_owned(), table.clone());
        }
    }
    let schema_value = normalizer.expand(&root, 0, &mut HashSet::new(), true)?;
    let schema = normalizer.bounded(&schema_value, true)?;
    let mut audit_properties = Object::new();
    let mut audits = 0usize;
    // Deterministic order: `$defs` first then `definitions`, each in insertion order.
    for container in ["$defs", "definitions"] {
        if !table_order.iter().any(|key| key == container) {
            continue;
        }
        let Some(table) = normalizer.tables.get(container).cloned() else { continue };
        for (name, target) in table.iter() {
            let key = format!("{container}/{name}");
            if normalizer.used.contains(&key) {
                continue;
            }
            normalizer.used.insert(key.clone());
            let mut active = HashSet::new();
            active.insert(key);
            let expanded = normalizer.expand(target, 1, &mut active, false)?;
            audit_properties.insert(format!("definition_{audits}"), expanded);
            audits += 1;
        }
    }
    let audit = if audits > 0 {
        let mut object = Object::new();
        object.insert("type", Value::from("object"));
        object.insert("properties", Value::Object(audit_properties));
        object.insert("additionalProperties", Value::Bool(false));
        Some(normalizer.bounded(&Value::Object(object), true)?)
    } else {
        None
    };
    Ok(NormalizedComposioCalendarOutputSchema { schema, audit })
}
