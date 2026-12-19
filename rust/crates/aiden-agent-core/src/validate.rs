//! `validateToolArguments` (pi-ai `utils/validation.js`): coerce, then validate against the
//! tool's JSON Schema. Covers the schema keywords tool schemas use (`type`, `properties`,
//! `required`, `additionalProperties`, `items`, `enum`, `const`, `anyOf`/`oneOf`, length and
//! range bounds); unknown keywords pass.

use aiden_json::{Object, Value};

/// One validation error: a JSON Pointer and its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError {
    /// JSON Pointer (`""` is the root).
    pub path: String,
    /// Message.
    pub message: String,
}

/// `formatValidationPath`.
fn format_path(pointer: &str) -> String {
    if pointer.is_empty() {
        return "root".to_owned();
    }
    pointer[1..].split('/').map(|s| s.replace("~1", "/").replace("~0", "~")).collect::<Vec<_>>().join(".")
}

fn type_matches(ty: &str, value: &Value) -> bool {
    match ty {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => matches!(value, Value::String(_)),
        "boolean" => matches!(value, Value::Bool(_)),
        "null" => value.is_null(),
        "number" => matches!(value, Value::Number(n) if n.is_finite()),
        "integer" => matches!(value, Value::Number(n) if n.is_finite() && n.fract() == 0.0),
        _ => true,
    }
}

fn coerce_to(ty: &str, value: &Value) -> Option<Value> {
    match (ty, value) {
        ("number" | "integer", Value::String(s)) => {
            let n: f64 = s.as_str().trim().parse().ok()?;
            (ty == "number" || n.fract() == 0.0).then_some(Value::Number(n))
        }
        ("number" | "integer", Value::Bool(b)) => Some(Value::Number(if *b { 1.0 } else { 0.0 })),
        ("string", Value::Number(n)) => Some(Value::String(aiden_json::js_number_to_string(*n).into())),
        ("string", Value::Bool(b)) => Some(Value::String(b.to_string().into())),
        ("boolean", Value::String(s)) if s.as_str() == "true" => Some(Value::Bool(true)),
        ("boolean", Value::String(s)) if s.as_str() == "false" => Some(Value::Bool(false)),
        ("array", v) if !v.is_array() => Some(Value::Array(vec![v.clone()])),
        _ => None,
    }
}

fn types_of(schema: &Object) -> Vec<String> {
    match schema.get("type") {
        Some(Value::String(s)) => vec![s.as_str().to_owned()],
        Some(Value::Array(list)) => list.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    }
}

fn validate(schema: &Value, value: Value, path: &str, errors: &mut Vec<SchemaError>) -> Value {
    let Some(schema) = schema.as_object() else {
        if schema.as_bool() == Some(false) {
            errors.push(SchemaError { path: path.to_owned(), message: "must not be present".to_owned() });
        }
        return value;
    };
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(options)) = schema.get(key) {
            // `coerceWithUnionSchema`: a value one option takes as it is stays as it is, whatever
            // an earlier option could have turned it into.
            if options.iter().any(|option| {
                let mut local = Vec::new();
                validate(option, value.clone(), path, &mut local) == value && local.is_empty()
            }) {
                return value;
            }
            for option in options {
                let mut local = Vec::new();
                let coerced = validate(option, value.clone(), path, &mut local);
                if local.is_empty() {
                    return coerced;
                }
            }
            errors.push(SchemaError { path: path.to_owned(), message: format!("must match a schema in {key}") });
            return value;
        }
    }
    let mut value = value;
    let types = types_of(schema);
    if !types.is_empty() && !types.iter().any(|t| type_matches(t, &value)) {
        match types.iter().find_map(|t| coerce_to(t, &value)) {
            Some(coerced) => value = coerced,
            None => {
                errors.push(SchemaError { path: path.to_owned(), message: format!("must be {}", types.join(",")) });
                return value;
            }
        }
    }
    if let Some(Value::Array(options)) = schema.get("enum")
        && !options.contains(&value)
    {
        errors.push(SchemaError {
            path: path.to_owned(),
            message: "must be equal to one of the allowed values".to_owned(),
        });
    }
    if let Some(expected) = schema.get("const")
        && expected != &value
    {
        errors.push(SchemaError { path: path.to_owned(), message: "must be equal to constant".to_owned() });
    }
    match &mut value {
        Value::Object(object) => validate_object(schema, object, path, errors),
        Value::Array(items) => {
            if let Some(item_schema) = schema.get("items") {
                let taken = std::mem::take(items);
                *items = taken
                    .into_iter()
                    .enumerate()
                    .map(|(i, item)| validate(item_schema, item, &format!("{path}/{i}"), errors))
                    .collect();
            }
            bound(schema, "minItems", "maxItems", items.len() as f64, "items", path, errors);
        }
        Value::String(s) => {
            let len = s.utf16_len() as f64;
            bound(schema, "minLength", "maxLength", len, "characters", path, errors);
        }
        Value::Number(n) => {
            let n = *n;
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
                && n < min
            {
                errors.push(SchemaError { path: path.to_owned(), message: format!("must be >= {min}") });
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
                && n > max
            {
                errors.push(SchemaError { path: path.to_owned(), message: format!("must be <= {max}") });
            }
        }
        _ => {}
    }
    value
}

fn bound(
    schema: &Object,
    min_key: &str,
    max_key: &str,
    len: f64,
    unit: &str,
    path: &str,
    errors: &mut Vec<SchemaError>,
) {
    if let Some(min) = schema.get(min_key).and_then(Value::as_f64)
        && len < min
    {
        errors.push(SchemaError { path: path.to_owned(), message: format!("must NOT have fewer than {min} {unit}") });
    }
    if let Some(max) = schema.get(max_key).and_then(Value::as_f64)
        && len > max
    {
        errors.push(SchemaError { path: path.to_owned(), message: format!("must NOT have more than {max} {unit}") });
    }
}

fn validate_object(schema: &Object, object: &mut Object, path: &str, errors: &mut Vec<SchemaError>) {
    let properties = schema.get("properties").and_then(Value::as_object);
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    // `null` for an omitted optional property.
    object
        .retain(|key, v| !(v.is_null() && !required.contains(&key) && properties.is_some_and(|p| p.contains_key(key))));
    for key in &required {
        if !object.contains_key(key) {
            errors.push(SchemaError { path: path.to_owned(), message: format!("must have required property '{key}'") });
        }
    }
    let keys: Vec<String> = object.keys().cloned().collect();
    for key in keys {
        let child = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
        let sub = properties.and_then(|p| p.get(&key));
        match (sub, schema.get("additionalProperties")) {
            (Some(sub), _) | (None, Some(sub @ Value::Object(_))) => {
                if let Some(v) = object.remove(&key) {
                    let coerced = validate(sub, v, &child, errors);
                    object.insert(key, coerced);
                }
            }
            (None, Some(Value::Bool(false))) => {
                errors.push(SchemaError {
                    path: path.to_owned(),
                    message: format!("must NOT have additional property '{key}'"),
                });
            }
            _ => {}
        }
    }
}

/// Validate (and coerce) `arguments` against `schema`.
pub fn validate_against(schema: &Value, arguments: &Object) -> Result<Object, Vec<SchemaError>> {
    let mut errors = Vec::new();
    let value = validate(schema, Value::Object(arguments.clone()), "", &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    match value {
        Value::Object(object) => Ok(object),
        _ => Err(vec![SchemaError { path: String::new(), message: "must be object".to_owned() }]),
    }
}

/// `validateToolArguments(tool, toolCall)`: the coerced arguments or pi's error text.
pub fn validate_tool_arguments(
    tool_name: &str,
    schema: &Value,
    arguments: &Object,
    arguments_error: Option<&str>,
) -> Result<Object, String> {
    if let Some(error) = arguments_error {
        return Err(format!("Invalid arguments for tool \"{tool_name}\": {error}"));
    }
    validate_against(schema, arguments).map_err(|errors| {
        let lines = errors
            .iter()
            .map(|e| format!("  - {}: {}", format_path(&e.path), e.message))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "Validation failed for tool \"{tool_name}\":\n{lines}\n\nReceived arguments:\n{}",
            aiden_json::to_string_pretty(&Value::Object(arguments.clone()))
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::json;

    #[test]
    fn a_union_keeps_a_value_one_of_its_options_takes() {
        let schema = json!({
            "type": "object",
            "properties": { "value": { "anyOf": [{ "type": "string" }, { "type": "boolean" }] } },
        });
        let checked = |value: Value| {
            let mut arguments = Object::new();
            arguments.insert("value", value);
            validate_against(&schema, &arguments).map(|checked| checked.get("value").cloned())
        };
        assert_eq!(checked(Value::Bool(false)), Ok(Some(Value::Bool(false))));
        assert_eq!(checked(Value::from("false")), Ok(Some(Value::from("false"))));
        // Nothing takes a number as it is, so the first option that can read it does.
        assert_eq!(checked(Value::Number(3.0)), Ok(Some(Value::from("3"))));
    }
}
