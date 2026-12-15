//! The bounded JSON Schema subset compiler and validator used by Composio calendar/probe
//! acceptance (`connector-watch-composio-probe.ts`, `composio-calendar-contract.ts`).

use aiden_json::{Object, Value};

use crate::util::obj;

pub const SCHEMA_KEYS: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "const",
    "anyOf",
    "oneOf",
    "allOf",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minProperties",
    "maxProperties",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "title",
    "description",
    "default",
    "examples",
    "deprecated",
    "$comment",
];

pub const ROOT_DRAFT_07_SCHEMAS: [&str; 4] = [
    "http://json-schema.org/draft-07/schema",
    "http://json-schema.org/draft-07/schema#",
    "https://json-schema.org/draft-07/schema",
    "https://json-schema.org/draft-07/schema#",
];

pub const NODE_LIMIT: usize = 512;
pub const DEPTH_LIMIT: usize = 12;

pub fn diagnostic_keyword(value: &str) -> String {
    const KNOWN: &[&str] = &[
        "$schema",
        "$id",
        "$ref",
        "$defs",
        "definitions",
        "pattern",
        "patternProperties",
        "format",
        "dependencies",
        "dependentRequired",
        "if",
        "then",
        "else",
        "not",
        "contains",
        "prefixItems",
        "propertyNames",
        "additionalItems",
        "nullable",
        "properties",
        "items",
        "additionalProperties",
        "anyOf",
        "oneOf",
        "allOf",
        "required",
        "enum",
        "type",
        "const",
        "minItems",
        "maxItems",
        "minLength",
        "maxLength",
        "minimum",
        "maximum",
    ];
    if KNOWN.contains(&value) { value.to_owned() } else { "other".to_owned() }
}

pub fn diagnostic_dialect(value: Option<&Value>) -> String {
    let Some(value) = value.and_then(Value::as_str) else { return "missing".to_owned() };
    for (dialect, suffix) in [
        ("draft-07", "draft-07/schema"),
        ("draft-2019-09", "draft/2019-09/schema"),
        ("draft-2020-12", "draft/2020-12/schema"),
    ] {
        for prefix in ["http://json-schema.org/", "https://json-schema.org/"] {
            if value == format!("{prefix}{suffix}") || value == format!("{prefix}{suffix}#") {
                return dialect.to_owned();
            }
        }
    }
    "other".to_owned()
}

fn escape_pointer(part: &str) -> String {
    part.replace('~', "~0").replace('/', "~1")
}

#[derive(Debug, Clone)]
pub struct SchemaIssue {
    pub reason: String,
    pub keyword: Option<String>,
    pub work: SchemaWork,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SchemaWork {
    pub nodes: usize,
    pub depth: usize,
}

fn issue<T>(reason: &str, keyword: Option<&str>, nodes: usize, depth: usize) -> Result<T, SchemaIssue> {
    Err(SchemaIssue {
        reason: reason.to_owned(),
        keyword: keyword.map(str::to_owned),
        work: SchemaWork { nodes: nodes.min(513), depth: depth.min(13) },
    })
}

/// Inspect the bounded, loader-free schema subset. `on_visit` receives `(nodes, depth)` after each
/// visited schema node; a failure stops at the first refusal and reports the work done so far.
pub fn inspect_restricted_schema(schema: &Value, on_visit: &mut dyn FnMut(usize, usize)) -> Result<(), SchemaIssue> {
    let mut nodes = 0usize;
    let mut max_depth = 0usize;
    fn inspect(
        value: &Value,
        depth: usize,
        nodes: &mut usize,
        max_depth: &mut usize,
        on_visit: &mut dyn FnMut(usize, usize),
    ) -> Result<(), SchemaIssue> {
        *nodes += 1;
        if depth > *max_depth {
            *max_depth = depth;
        }
        on_visit(*nodes, depth);
        if *nodes > NODE_LIMIT || depth > DEPTH_LIMIT {
            return issue("schema_limit", None, *nodes, *max_depth);
        }
        if matches!(value, Value::Bool(_)) {
            return Ok(());
        }
        let Some(object) = value.as_object() else {
            return issue("schema_structure", None, *nodes, *max_depth);
        };
        let root_draft_07 = depth == 0
            && object.get("$schema").and_then(Value::as_str).is_some_and(|uri| ROOT_DRAFT_07_SCHEMAS.contains(&uri));
        if let Some(key) = object
            .keys()
            .find(|key| !SCHEMA_KEYS.contains(&key.as_str()) && !(key.as_str() == "$schema" && root_draft_07))
        {
            return issue("unsupported_keyword", Some(key), *nodes, *max_depth);
        }
        if let Some(properties) = object.get("properties") {
            let Some(properties) = properties.as_object() else {
                return issue("schema_structure", Some("properties"), *nodes, *max_depth);
            };
            for child in properties.values() {
                inspect(child, depth + 1, nodes, max_depth, on_visit)?;
            }
        }
        for key in ["items", "additionalProperties"] {
            if let Some(child) = object.get(key) {
                inspect(child, depth + 1, nodes, max_depth, on_visit)?;
            }
        }
        for key in ["anyOf", "oneOf", "allOf"] {
            if let Some(child) = object.get(key) {
                let Some(array) = child.as_array() else {
                    return issue("schema_structure", Some(key), *nodes, *max_depth);
                };
                if array.len() > 8 {
                    return issue("schema_structure", Some(key), *nodes, *max_depth);
                }
                for entry in array {
                    inspect(entry, depth + 1, nodes, max_depth, on_visit)?;
                }
            }
        }
        Ok(())
    }
    inspect(schema, 0, &mut nodes, &mut max_depth, on_visit)
}

/// What Ajv refuses in an already inspected schema: the draft-07 metaschema, then an empty `enum`.
/// The keyword is Ajv's first error when there is one.
fn check_draft_07(schema: &Value) -> Result<(), Option<String>> {
    let mut document = crate::util::to_serde_json(schema).map_err(|_| None)?;
    // Only the validated root annotation is normalized. No loader or remote dialect is used.
    if let Some(root) = document.as_object_mut()
        && root.contains_key("$schema")
    {
        root.insert("$schema".to_owned(), "http://json-schema.org/draft-07/schema#".into());
    }
    if let Err(error) = jsonschema::draft7::meta::validate(&document) {
        // Ajv reports the first branch of the metaschema's `type`, its `enum` of simple types.
        let keyword = error.kind().keyword();
        return Err(Some(if keyword == "anyOf" { "enum" } else { keyword }.to_owned()));
    }
    if has_empty_enum(schema) { Err(None) } else { Ok(()) }
}

fn has_empty_enum(schema: &Value) -> bool {
    let Some(schema) = schema.as_object() else { return false };
    let empty = schema.get("enum").and_then(Value::as_array).is_some_and(Vec::is_empty);
    let properties = schema.get("properties").and_then(Value::as_object);
    let branches = ["anyOf", "oneOf", "allOf"].into_iter().filter_map(|key| schema.get(key)?.as_array()).flatten();
    let nested = ["items", "additionalProperties"].into_iter().filter_map(|key| schema.get(key));
    empty || properties.into_iter().flat_map(|all| all.values()).chain(nested).chain(branches).any(has_empty_enum)
}

#[derive(Debug, Clone)]
pub struct SchemaError {
    pub keyword: String,
    pub instance_path: String,
    pub schema_path: String,
    pub params: Value,
}

#[derive(Debug, Clone)]
pub struct CompiledSchema {
    pub schema: Value,
}

impl CompiledSchema {
    /// Compiles a schema that already passed the restricted inspection.
    fn compile(schema: &Value) -> Result<Self, Option<String>> {
        check_draft_07(schema)?;
        Ok(Self { schema: schema.clone() })
    }

    pub fn validate(&self, value: &Value) -> bool {
        self.first_error(value).is_none()
    }

    /// Ajv's `errors[0]`.
    pub fn first_error(&self, value: &Value) -> Option<SchemaError> {
        validate_node(&self.schema, value, "", "#").err().map(|error| *error)
    }
}

fn matches_type(value: &Value, expected: &str) -> bool {
    match expected {
        "null" => matches!(value, Value::Null),
        "boolean" => matches!(value, Value::Bool(_)),
        "string" => matches!(value, Value::String(_)),
        "array" => matches!(value, Value::Array(_)),
        "object" => matches!(value, Value::Object(_)),
        "number" => matches!(value, Value::Number(_)),
        "integer" => matches!(value, Value::Number(n) if n.is_finite() && n.fract() == 0.0),
        _ => false,
    }
}

fn deep_equal(left: &Value, right: &Value) -> bool {
    crate::util::canonical_json(left) == crate::util::canonical_json(right)
}

type Checked = Result<(), Box<SchemaError>>;

/// One schema node at one place in the instance.
struct Place<'a> {
    schema: &'a Object,
    instance_path: &'a str,
    schema_path: &'a str,
}

impl Place<'_> {
    fn fail(&self, keyword: &str, params: Value) -> Checked {
        Err(Box::new(SchemaError {
            keyword: keyword.to_owned(),
            instance_path: self.instance_path.to_owned(),
            schema_path: format!("{}/{keyword}", self.schema_path),
            params,
        }))
    }

    fn limit(&self, keyword: &str, holds: impl Fn(f64) -> bool) -> Checked {
        match self.schema.get(keyword).and_then(Value::as_f64) {
            Some(limit) if !holds(limit) => self.fail(keyword, obj([("limit", Value::from(limit))])),
            _ => Ok(()),
        }
    }

    fn child(&self, schema: &Value, value: &Value, instance: &str, keyword: &str) -> Checked {
        let instance_path = format!("{}/{}", self.instance_path, escape_pointer(instance));
        validate_node(schema, value, &instance_path, &format!("{}/{keyword}", self.schema_path))
    }

    /// The branches of a composition keyword with their paths.
    fn branches(&self, keyword: &str) -> Option<impl Iterator<Item = (&Value, String)>> {
        let branches = self.schema.get(keyword)?.as_array()?;
        let path = format!("{}/{keyword}", self.schema_path);
        Some(branches.iter().enumerate().map(move |(index, branch)| (branch, format!("{path}/{index}"))))
    }
}

fn validate_node(schema: &Value, value: &Value, instance_path: &str, schema_path: &str) -> Checked {
    match schema {
        Value::Bool(false) => {
            let schema = &Object::new();
            Place { schema, instance_path, schema_path }.fail("false schema", Value::Null)
        }
        Value::Object(schema) => validate_object(&Place { schema, instance_path, schema_path }, value),
        _ => Ok(()),
    }
}

/// Every rule in Ajv's order: the number, string, untyped, array and object groups. The first error
/// is what the diagnostics record.
fn validate_object(place: &Place<'_>, value: &Value) -> Checked {
    // A single array or object type is checked with its own group, when the schema has one.
    let group: &[&str] = match place.schema.get("type").and_then(Value::as_str) {
        Some("array") => &["maxItems", "minItems", "items", "uniqueItems"],
        Some("object") => &["maxProperties", "minProperties", "required", "additionalProperties", "properties"],
        _ => &[],
    };
    let grouped = group.iter().any(|keyword| place.schema.contains_key(keyword));
    if !grouped {
        check_type(place, value)?;
    }
    match value {
        Value::Number(number) => check_number(place, *number)?,
        Value::String(text) => {
            // JSON Schema counts code points.
            let length = text.as_str().chars().count() as f64;
            place.limit("maxLength", |limit| length <= limit)?;
            place.limit("minLength", |limit| length >= limit)?;
        }
        _ => {}
    }
    check_any(place, value)?;
    check_type(place, value)?;
    match value {
        Value::Array(items) => check_array(place, items),
        Value::Object(object) => check_object(place, object),
        _ => Ok(()),
    }
}

fn check_type(place: &Place<'_>, value: &Value) -> Checked {
    let Some(expected) = place.schema.get("type") else { return Ok(()) };
    let matches = match expected {
        Value::Array(types) => types.iter().filter_map(Value::as_str).any(|expected| matches_type(value, expected)),
        _ => expected.as_str().is_some_and(|expected| matches_type(value, expected)),
    };
    if matches { Ok(()) } else { place.fail("type", obj([("type", expected.clone())])) }
}

fn check_number(place: &Place<'_>, number: f64) -> Checked {
    place.limit("maximum", |limit| number <= limit)?;
    place.limit("minimum", |limit| number >= limit)?;
    place.limit("exclusiveMaximum", |limit| number < limit)?;
    place.limit("exclusiveMinimum", |limit| number > limit)?;
    match place.schema.get("multipleOf").and_then(Value::as_f64) {
        // Ajv compares the quotient with its own `parseInt`, which reads no exponent.
        Some(factor) if (number / factor).fract() != 0.0 || (number / factor).abs() >= 1e21 => {
            place.fail("multipleOf", obj([("multipleOf", Value::from(factor))]))
        }
        _ => Ok(()),
    }
}

fn check_any(place: &Place<'_>, value: &Value) -> Checked {
    if let Some(allowed) = place.schema.get("const")
        && !deep_equal(allowed, value)
    {
        return place.fail("const", obj([("allowedValue", allowed.clone())]));
    }
    if let Some(allowed) = place.schema.get("enum")
        && !allowed.as_array().is_some_and(|items| items.iter().any(|item| deep_equal(item, value)))
    {
        return place.fail("enum", obj([("allowedValues", allowed.clone())]));
    }
    if let Some(branches) = place.branches("anyOf") {
        let mut first_error = None;
        let mut passed = false;
        for (branch, path) in branches {
            match validate_node(branch, value, place.instance_path, &path) {
                Ok(()) => {
                    passed = true;
                    break;
                }
                Err(error) => first_error = first_error.or(Some(error)),
            }
        }
        if !passed {
            return first_error.map_or_else(|| place.fail("anyOf", Value::Null), Err);
        }
    }
    if let Some(branches) = place.branches("oneOf") {
        let mut first_error = None;
        let mut passed = 0;
        for (branch, path) in branches {
            match validate_node(branch, value, place.instance_path, &path) {
                Ok(()) => passed += 1,
                Err(error) => first_error = first_error.or(Some(error)),
            }
            if passed > 1 {
                break;
            }
        }
        if passed != 1 {
            return first_error.map_or_else(|| place.fail("oneOf", Value::Null), Err);
        }
    }
    for (branch, path) in place.branches("allOf").into_iter().flatten() {
        validate_node(branch, value, place.instance_path, &path)?;
    }
    Ok(())
}

fn check_array(place: &Place<'_>, items: &[Value]) -> Checked {
    let length = items.len() as f64;
    place.limit("maxItems", |limit| length <= limit)?;
    place.limit("minItems", |limit| length >= limit)?;
    if let Some(schema) = place.schema.get("items") {
        for (index, item) in items.iter().enumerate() {
            place.child(schema, item, &index.to_string(), "items")?;
        }
    }
    let unique = place.schema.get("uniqueItems") == Some(&Value::Bool(true));
    if unique && items.iter().enumerate().any(|(index, item)| items[..index].iter().any(|seen| deep_equal(seen, item)))
    {
        return place.fail("uniqueItems", Value::Null);
    }
    Ok(())
}

fn check_object(place: &Place<'_>, object: &Object) -> Checked {
    let length = object.len() as f64;
    place.limit("maxProperties", |limit| length <= limit)?;
    place.limit("minProperties", |limit| length >= limit)?;
    let required = place.schema.get("required").and_then(Value::as_array);
    let missing = |name: &&str| !object.contains_key(name);
    if let Some(name) = required.into_iter().flatten().filter_map(Value::as_str).find(missing) {
        return place.fail("required", obj([("missingProperty", Value::from(name))]));
    }
    let properties = place.schema.get("properties").and_then(Value::as_object);
    if let Some(additional) = place.schema.get("additionalProperties") {
        let declared = |name: &str| properties.is_some_and(|properties| properties.contains_key(name));
        for (name, value) in object.iter().filter(|(name, _)| !declared(name)) {
            if additional == &Value::Bool(false) {
                let params = obj([("additionalProperty", Value::from(name.as_str()))]);
                return place.fail("additionalProperties", params);
            }
            place.child(additional, value, name, "additionalProperties")?;
        }
    }
    for (name, schema) in properties.into_iter().flatten() {
        if let Some(value) = object.get(name) {
            place.child(schema, value, name, &format!("properties/{}", escape_pointer(name)))?;
        }
    }
    Ok(())
}

/// Compiles an already inspected schema. A refusal is `schema_compile`.
pub fn compile_compiled_schema(schema: &Value, work: SchemaWork) -> Result<CompiledSchema, SchemaIssue> {
    CompiledSchema::compile(schema).map_err(|keyword| SchemaIssue {
        reason: "schema_compile".to_owned(),
        keyword,
        work,
    })
}
