//! Structured results for started chats (`main/services/chat-orchestration/result-schema.ts`).
//!
//! Validates lead-supplied JSON Schemas and started chats' `submit_result` payloads with
//! strict bounds on bytes, depth, local-only `$ref`, zero regex keywords, schema complexity
//! cost, result value count, and an LRU cache of compiled validators.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use aiden_json::{Object, Value};
use indexmap::IndexMap;
use jsonschema::Validator;
use jsonschema::error::{TypeKind, ValidationErrorKind};
use sha2::{Digest as _, Sha256};

pub const RESULT_SCHEMA_MAX_BYTES: usize = 16 * 1024;
/// The most a submitted result may weigh, as JSON.
pub const RESULT_MAX_BYTES: usize = 64 * 1024;
/// The most values (objects, arrays, strings, numbers…) a submitted result may hold.
pub const RESULT_MAX_VALUES: usize = 10_000;
/// The most levels a submitted result may nest.
pub const RESULT_MAX_DEPTH: usize = 64;
/// The most work one check may do: `schema_cost * result_size`.
pub const RESULT_CHECK_MAX_WORK: usize = 1_000_000;
/// The most work one check of a result may cost, in schema nodes tried.
pub const RESULT_SCHEMA_MAX_COST: usize = 10_000;
/// The most references one schema may contain.
pub const RESULT_SCHEMA_MAX_REFS: usize = 256;

const STRING_CHARS_PER_UNIT: usize = 64;
const DATA_BYTES_PER_UNIT: usize = 64;
const MAX_DEPTH: usize = 64;
const COMPILED_SCHEMAS_KEPT: usize = 32;
const TOO_DEEP: &str = "(nested too deeply)";

const REFERENCE_KEYWORDS: [&str; 3] = ["$ref", "$dynamicRef", "$recursiveRef"];
const REGEX_KEYS: [&str; 2] = ["pattern", "patternProperties"];
const ONE_SCHEMA: [&str; 10] = [
    "not",
    "if",
    "then",
    "else",
    "additionalItems",
    "additionalProperties",
    "contains",
    "propertyNames",
    "unevaluatedItems",
    "unevaluatedProperties",
];
const SCHEMA_LIST: [&str; 4] = ["anyOf", "oneOf", "allOf", "prefixItems"];
const SCHEMA_MAP: [&str; 4] = ["properties", "patternProperties", "dependentSchemas", "dependencies"];
const RESOURCE_KEYS: [&str; 5] = ["$id", "id", "$anchor", "$dynamicAnchor", "$recursiveAnchor"];
const SCALAR_TYPES: [&str; 5] = ["string", "number", "integer", "boolean", "null"];

#[derive(Clone)]
pub struct CompiledResultSchema {
    pub validate: Arc<Validator>,
    pub cost: usize,
}

impl std::fmt::Debug for CompiledResultSchema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledResultSchema").field("cost", &self.cost).finish()
    }
}

static COMPILED_SCHEMAS: LazyLock<Mutex<IndexMap<String, CompiledResultSchema>>> =
    LazyLock::new(|| Mutex::new(IndexMap::new()));

fn byte_length(value: &Value) -> usize {
    aiden_json::to_string(value).len()
}

fn is_local_reference(reference: &str) -> bool {
    if reference == "#" {
        return true;
    }
    let Some(rest) = reference.strip_prefix("#/") else {
        return false;
    };
    let Some((group, name)) = rest.split_once('/') else {
        return false;
    };
    if group != "$defs" && group != "definitions" {
        return false;
    }
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn disallowed_reference(value: &Value, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH {
        return Some(TOO_DEEP.to_owned());
    }
    match value {
        Value::Array(items) => {
            for item in items {
                if let Some(found) = disallowed_reference(item, depth + 1) {
                    return Some(found);
                }
            }
            None
        }
        Value::Object(map) => {
            for (key, child) in map.iter() {
                if REFERENCE_KEYWORDS.contains(&key.as_str()) {
                    match child.as_str() {
                        Some(s) if is_local_reference(s) => {}
                        Some(s) => return Some(s.chars().take(200).collect()),
                        None => return Some("(not a string)".to_owned()),
                    }
                }
                if let Some(found) = disallowed_reference(child, depth + 1) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn regex_keyword(value: &Value, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH {
        return Some(TOO_DEEP.to_owned());
    }
    match value {
        Value::Array(items) => {
            for item in items {
                if let Some(found) = regex_keyword(item, depth + 1) {
                    return Some(found);
                }
            }
            None
        }
        Value::Object(map) => {
            for (key, child) in map.iter() {
                if REGEX_KEYS.contains(&key.as_str()) {
                    return Some(key.clone());
                }
                if let Some(found) = regex_keyword(child, depth + 1) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn has_non_finite_number(value: &Value, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return true;
    }
    match value {
        Value::Number(n) => !n.is_finite(),
        Value::Array(items) => items.iter().any(|item| has_non_finite_number(item, depth + 1)),
        Value::Object(map) => map.values().any(|child| has_non_finite_number(child, depth + 1)),
        _ => false,
    }
}

fn data_cost(node: &Object) -> usize {
    let mut extra = 0usize;
    let data = |v: &Value| byte_length(v) / DATA_BYTES_PER_UNIT;
    if let Some(Value::Array(items)) = node.get("enum") {
        extra = extra.saturating_add(items.len()).saturating_add(data(&Value::Array(items.clone())));
    }
    if let Some(c) = node.get("const") {
        extra = extra.saturating_add(data(c));
    }
    if let Some(Value::Array(req)) = node.get("required") {
        extra = extra.saturating_add(req.len());
    }
    for key in ["dependentRequired", "dependencies"] {
        if let Some(Value::Object(map)) = node.get(key) {
            for names in map.values() {
                if let Value::Array(arr) = names {
                    extra = extra.saturating_add(arr.len());
                }
            }
        }
    }
    extra
}

fn schema_cost(root: &Value) -> Result<usize, String> {
    let Some(root_obj) = root.as_object() else {
        return Err("result_schema must be a JSON Schema object.".to_owned());
    };
    let mut memo: HashMap<usize, usize> = HashMap::new();
    let mut visiting: HashSet<usize> = HashSet::new();
    let mut references = 0usize;
    let mut problem: Option<String> = None;
    let over = RESULT_SCHEMA_MAX_COST + 1;

    fn resolve_target<'a>(root: &'a Value, root_obj: &'a Object, reference: &str) -> Option<&'a Value> {
        if reference == "#" {
            return Some(root);
        }
        let rest = reference.strip_prefix("#/")?;
        let (group, name) = rest.split_once('/')?;
        root_obj.get(group)?.as_object()?.get(name)
    }

    #[allow(clippy::too_many_arguments)]
    fn cost<'a>(
        node: &'a Value,
        top: bool,
        root: &'a Value,
        root_obj: &'a Object,
        memo: &mut HashMap<usize, usize>,
        visiting: &mut HashSet<usize>,
        references: &mut usize,
        problem: &mut Option<String>,
        over: usize,
    ) -> usize {
        if problem.is_some() {
            return over;
        }
        if matches!(node, Value::Bool(_)) {
            return 1;
        }
        let Some(map) = node.as_object() else {
            return 1;
        };
        let ptr = std::ptr::from_ref(node) as usize;
        if let Some(&known) = memo.get(&ptr) {
            return known;
        }
        if visiting.contains(&ptr) {
            *problem = Some("result_schema's references loop back on themselves; refs must not loop.".to_owned());
            return over;
        }
        visiting.insert(ptr);
        let mut total = 1usize.saturating_add(data_cost(map));

        for key in map.keys() {
            if !top && RESOURCE_KEYS.contains(&key.as_str()) {
                *problem = Some(format!("result_schema can't use \"{key}\" inside the schema."));
                return over;
            }
        }
        for key in REFERENCE_KEYWORDS {
            let Some(reference) = map.get(key).and_then(Value::as_str) else {
                continue;
            };
            *references += 1;
            if *references > RESULT_SCHEMA_MAX_REFS {
                *problem = Some(format!("result_schema has more than {RESULT_SCHEMA_MAX_REFS} references."));
                return over;
            }
            let Some(resolved) = resolve_target(root, root_obj, reference) else {
                let shown: String = reference.chars().take(200).collect();
                *problem = Some(format!("result_schema refers to {shown}, which it doesn't define."));
                return over;
            };
            let child_cost = cost(resolved, false, root, root_obj, memo, visiting, references, problem, over);
            total = over.min(total.saturating_add(child_cost));
        }
        for key in ONE_SCHEMA {
            if let Some(child) = map.get(key) {
                let child_cost = cost(child, false, root, root_obj, memo, visiting, references, problem, over);
                total = over.min(total.saturating_add(child_cost));
            }
        }
        for key in SCHEMA_LIST {
            if let Some(Value::Array(list)) = map.get(key) {
                for child in list {
                    let child_cost = cost(child, false, root, root_obj, memo, visiting, references, problem, over);
                    total = over.min(total.saturating_add(child_cost));
                }
            }
        }
        for key in SCHEMA_MAP {
            if let Some(Value::Object(submap)) = map.get(key) {
                for child in submap.values() {
                    if matches!(child, Value::Bool(_) | Value::Object(_)) {
                        let child_cost = cost(child, false, root, root_obj, memo, visiting, references, problem, over);
                        total = over.min(total.saturating_add(child_cost));
                    }
                }
            }
        }
        if let Some(items) = map.get("items") {
            if let Value::Array(list) = items {
                for child in list {
                    let child_cost = cost(child, false, root, root_obj, memo, visiting, references, problem, over);
                    total = over.min(total.saturating_add(child_cost));
                }
            } else {
                let child_cost = cost(items, false, root, root_obj, memo, visiting, references, problem, over);
                total = over.min(total.saturating_add(child_cost));
            }
        }
        if map.get("uniqueItems") == Some(&Value::Bool(true)) {
            let mut types: Vec<&Value> = Vec::new();
            if let Some(Value::Object(items_obj)) = map.get("items")
                && let Some(t) = items_obj.get("type")
            {
                match t {
                    Value::Array(arr) => types.extend(arr.iter()),
                    other => types.push(other),
                }
            }
            if types.is_empty() || !types.iter().all(|t| t.as_str().is_some_and(|s| SCALAR_TYPES.contains(&s))) {
                *problem = Some(
                    "result_schema's uniqueItems needs items with a plain type (string, number, integer, boolean or null)."
                        .to_owned(),
                );
                return over;
            }
        }
        visiting.remove(&ptr);
        memo.insert(ptr, total);
        total
    }

    let total = cost(root, true, root, root_obj, &mut memo, &mut visiting, &mut references, &mut problem, over);
    if let Some(err) = problem {
        return Err(err);
    }
    if total > RESULT_SCHEMA_MAX_COST {
        return Err(
            "result_schema could take too long to check: its anyOf, oneOf or allOf branches multiply through references, or its enum, const or required lists are too long for them. Use fewer branches, shorter lists or a flatter shape."
                .to_owned(),
        );
    }
    Ok(total)
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", inner.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let inner: Vec<String> = keys
                .into_iter()
                .filter_map(|k| {
                    let v = map.get(k)?;
                    let k_json = aiden_json::to_string(&Value::from(k.as_str()));
                    Some(format!("{k_json}:{}", canonical_json(v)))
                })
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        other => aiden_json::to_string(other),
    }
}

fn schema_key(schema: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(canonical_json(schema).as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn to_serde_value(value: &Value) -> Result<serde_json::Value, String> {
    let raw = aiden_json::to_string(value);
    serde_json::from_str(&raw).map_err(|e| e.to_string())
}

/// Compiles a lead's schema, or says in one sentence why it can't be used.
pub fn compile_result_schema(schema: &Value) -> Result<CompiledResultSchema, String> {
    if !schema.is_object() {
        return Err("result_schema must be a JSON Schema object.".to_owned());
    }
    if byte_length(schema) > RESULT_SCHEMA_MAX_BYTES {
        return Err(format!("result_schema is larger than {} KB.", RESULT_SCHEMA_MAX_BYTES / 1024));
    }
    if let Some(reference) = disallowed_reference(schema, 0) {
        if reference == TOO_DEEP {
            return Err(format!("result_schema is nested more than {MAX_DEPTH} levels deep."));
        }
        return Err(format!(
            "result_schema may only refer to \"#\", \"#/$defs/<name>\" or \"#/definitions/<name>\"; {reference} isn't one of those."
        ));
    }
    if let Some(regex) = regex_keyword(schema, 0) {
        if regex == TOO_DEEP {
            return Err(format!("result_schema is nested more than {MAX_DEPTH} levels deep."));
        }
        return Err(format!(
            "result_schema can't contain the key \"{regex}\" anywhere, even as a property name or inside enum, const, default or examples: Aiden doesn't check regular expressions. Use enum, const or plain types instead."
        ));
    }
    if has_non_finite_number(schema, 0) {
        return Err(
            "result_schema has a number too large to write as JSON (such as 1e400). Use a smaller one.".to_owned()
        );
    }
    let key = schema_key(schema);
    if let Ok(mut cache) = COMPILED_SCHEMAS.lock()
        && let Some(cached) = cache.shift_remove(&key)
    {
        cache.insert(key, cached.clone());
        return Ok(cached);
    }
    let cost = schema_cost(schema)?;
    let serde_schema = to_serde_value(schema).map_err(|reason| format!("result_schema doesn't compile: {reason}."))?;
    let validator = jsonschema::options().should_validate_formats(false).build(&serde_schema).map_err(|error| {
        let msg = error.to_string();
        let first_line = msg.lines().next().unwrap_or("it is not a valid JSON Schema");
        let reason: String = first_line.chars().take(200).collect();
        format!("result_schema doesn't compile: {reason}.")
    })?;
    let compiled = CompiledResultSchema { validate: Arc::new(validator), cost };
    if let Ok(mut cache) = COMPILED_SCHEMAS.lock() {
        cache.insert(key, compiled.clone());
        while cache.len() > COMPILED_SCHEMAS_KEPT {
            cache.shift_remove_index(0);
        }
    }
    Ok(compiled)
}

fn result_size(value: &Value) -> Result<usize, String> {
    let mut values = 0usize;
    let mut chars = 0usize;
    let mut stack: Vec<(&Value, usize)> = vec![(value, 0)];
    while let Some((next, depth)) = stack.pop() {
        values += 1;
        if values > RESULT_MAX_VALUES {
            return Err("The result holds more than 10,000 values; send a shorter one.".to_owned());
        }
        if depth > RESULT_MAX_DEPTH {
            return Err(format!("The result is nested more than {RESULT_MAX_DEPTH} levels deep."));
        }
        match next {
            Value::String(s) => chars += s.utf16_len(),
            Value::Array(items) => {
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            Value::Object(map) => {
                for (key, item) in map.iter() {
                    values += 1;
                    chars += key.encode_utf16().count();
                    stack.push((item, depth + 1));
                }
            }
            _ => {}
        }
    }
    Ok(values + chars / STRING_CHARS_PER_UNIT)
}

fn describe_error(error: &jsonschema::ValidationError<'_>) -> String {
    let instance_path = error.instance_path().as_str();
    let where_str = if instance_path.is_empty() { "the result" } else { instance_path };
    match error.kind() {
        ValidationErrorKind::Required { property } => {
            let prop = property.as_str().map(str::to_owned).unwrap_or_else(|| property.to_string());
            format!("{instance_path}/{prop} is required")
        }
        ValidationErrorKind::AdditionalProperties { unexpected } => {
            if let Some(first) = unexpected.first() {
                format!("{instance_path}/{first} is not allowed")
            } else {
                format!("{where_str} has additional properties")
            }
        }
        ValidationErrorKind::Type { kind } => match kind {
            TypeKind::Single(t) => format!("{where_str} must be {t}"),
            TypeKind::Multiple(ts) => {
                let names: Vec<String> = ts.iter().map(|t| t.to_string()).collect();
                format!("{where_str} must be {}", names.join(","))
            }
        },
        ValidationErrorKind::Enum { .. } => {
            format!("{where_str} must be equal to one of the allowed values")
        }
        _ => format!("{where_str} {error}"),
    }
}

/// Checks a submitted result against its schema, naming the fields that fail.
pub fn check_result(schema: &Value, value: Option<&Value>) -> Result<(), String> {
    let Some(value) = value else {
        return Err("submit_result needs a result.".to_owned());
    };
    let size = result_size(value)?;
    if byte_length(value) > RESULT_MAX_BYTES {
        return Err(format!("The result is larger than {} KB.", RESULT_MAX_BYTES / 1024));
    }
    let compiled = compile_result_schema(schema)?;
    if compiled.cost.saturating_mul(size) > RESULT_CHECK_MAX_WORK {
        return Err(
            "The result is too large to check against this schema, whose branches make every value costly to check. Send a shorter result (fewer items, shorter text)."
                .to_owned(),
        );
    }
    let serde_value = to_serde_value(value).map_err(|e| format!("The result doesn't match the schema: {e}."))?;
    let mut errors = compiled.validate.iter_errors(&serde_value);
    let reasons: Vec<String> = errors.by_ref().take(5).map(|e| describe_error(&e)).collect();
    if reasons.is_empty() {
        return Ok(());
    }
    Err(format!("The result doesn't match the schema: {}.", reasons.join("; ")))
}

/// Whether a stored schema is still usable, for the link parser.
pub fn is_storable_result_schema(value: &Value) -> bool {
    value.is_object()
        && byte_length(value) <= RESULT_SCHEMA_MAX_BYTES
        && disallowed_reference(value, 0).is_none()
        && regex_keyword(value, 0).is_none()
        && !has_non_finite_number(value, 0)
        && schema_cost(value).is_ok()
}

pub fn is_storable_result(value: Option<&Value>) -> bool {
    value.is_some_and(|v| byte_length(v) <= RESULT_MAX_BYTES)
}
