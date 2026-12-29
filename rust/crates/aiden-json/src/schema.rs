//! Pieces of JSON Schema as TypeBox writes them, for tool declarations that must equal main's.

use crate::{Value, json};

/// `Type.Union(values.map((value) => Type.Literal(value)))`.
pub fn literals(values: &[&str]) -> Value {
    let options: Vec<Value> = values.iter().map(|value| json!({ "type": "string", "const": *value })).collect();
    json!({ "anyOf": options })
}

/// `schema` with the `description` option its TypeBox builder was given.
pub fn described(mut schema: Value, description: &str) -> Value {
    if let Some(object) = schema.as_object_mut() {
        object.insert("description", Value::from(description));
    }
    schema
}
