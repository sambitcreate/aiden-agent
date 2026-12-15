//! Fixed private page-shape facts (`main/services/bot-routine-events/composio-calendar-page-diagnostics.ts`).

use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

use crate::util::{BoundedBounds, copy_bounded, json_bytes};

const PATHS: [(&str, &[&str]); 5] = [
    ("root", &[]),
    ("data", &["data"]),
    ("response", &["response"]),
    ("data_response", &["data", "response"]),
    ("response_data", &["response", "data"]),
];
const COLLECTIONS: [&str; 5] = ["items", "calendars", "calendarList", "calendar_list", "events"];
const RECORD_FIELDS: [&str; 12] = [
    "id",
    "accessRole",
    "access_role",
    "summary",
    "name",
    "calendar_id",
    "calendarId",
    "status",
    "start",
    "end",
    "recurringEventId",
    "originalStartTime",
];
const CURSORS: [&str; 2] = ["nextPageToken", "next_page_token"];
const FIELD_KEYS: [&str; 9] =
    ["type", "minLength", "maxLength", "title", "description", "default", "examples", "deprecated", "$comment"];

/// `ComposioCalendarPageShapeFacts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarPageShapeFacts {
    pub bounded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locations: Option<Value>,
}

fn bounded(value: &Value) -> Option<Value> {
    let copy = copy_bounded(value, BoundedBounds::new(12_000, 18, 256 * 1024))?;
    if json_bytes(&copy) > 256 * 1024 {
        return None;
    }
    Some(copy)
}

fn value_type(value: Option<&Value>) -> &'static str {
    match value {
        None => "missing",
        Some(Value::Null) => "null",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
        Some(Value::String(_)) => "string",
        Some(Value::Number(_)) => "number",
        Some(Value::Bool(_)) => "boolean",
    }
}

fn outcome(value: Option<&Value>) -> &'static str {
    match value {
        None => "missing",
        Some(Value::Bool(true)) => "true",
        Some(Value::Bool(false)) => "false",
        Some(_) => "other",
    }
}

fn schema_context(schema: Option<&Value>) -> &'static str {
    let Some(node) = schema.and_then(Value::as_object) else {
        return if schema.is_none() { "missing" } else { "other" };
    };
    if ["anyOf", "oneOf", "allOf"].iter().any(|key| node.contains_key(key)) {
        return "composition";
    }
    if node.contains_key("minProperties") || node.contains_key("maxProperties") {
        return "property_count";
    }
    if node.contains_key("enum") || node.contains_key("const") {
        return "enum_const";
    }
    if node.get("type").and_then(Value::as_str) != Some("object") {
        return "non_object";
    }
    if !node.get("properties").is_some_and(Value::is_object) {
        return "missing_properties";
    }
    match node.get("required") {
        None => "simple",
        Some(Value::Array(_)) => "simple",
        _ => "other",
    }
}

fn declared_type(value: Option<&Value>, target: &str) -> &'static str {
    match value {
        None => "missing",
        Some(Value::String(text)) if text.as_str() == target => "exact",
        Some(Value::Array(items)) => {
            if items.iter().any(|item| item.as_str() == Some(target)) {
                if items.len() == 1 { "singleton_array" } else { "union" }
            } else {
                "other"
            }
        }
        Some(_) => "other",
    }
}

/// `composioCalendarPageShapeFacts`.
pub fn composio_calendar_page_shape_facts(compiled_schema: &Value, response: &Value) -> ComposioCalendarPageShapeFacts {
    let Some(schema) = bounded(compiled_schema) else {
        return ComposioCalendarPageShapeFacts { bounded: false, locations: None };
    };
    let Some(copy) = bounded(response) else {
        return ComposioCalendarPageShapeFacts { bounded: false, locations: None };
    };
    let mut locations = Object::new();
    for (name, path) in PATHS {
        let mut value: Option<&Value> = Some(&copy);
        let mut definition: Option<&Value> = Some(&schema);
        let mut ancestor_restricted = false;
        for key in path {
            ancestor_restricted = ancestor_restricted || schema_context(definition) != "simple";
            value = value.and_then(Value::as_object).and_then(|object| object.get(key));
            definition = definition
                .and_then(Value::as_object)
                .and_then(|object| object.get("properties"))
                .and_then(Value::as_object)
                .and_then(|properties| properties.get(key));
        }
        let record = value.and_then(Value::as_object);
        let node = definition.and_then(Value::as_object);
        let properties = node.and_then(|node| node.get("properties")).and_then(Value::as_object);
        let uncertain = ancestor_restricted || schema_context(definition) != "simple";
        let mut cursors = Object::new();
        for key in CURSORS {
            let field = properties.and_then(|properties| properties.get(key)).and_then(Value::as_object);
            let field_type = field.and_then(|field| field.get("type"));
            let required = if uncertain {
                Value::from("unknown")
            } else {
                Value::Bool(
                    node.and_then(|node| node.get("required"))
                        .and_then(Value::as_array)
                        .is_some_and(|required| required.iter().any(|entry| entry.as_str() == Some(key))),
                )
            };
            let default = match field {
                None => "unknown",
                Some(field) if !field.contains_key("default") => "missing",
                Some(field) if field.get("default") == Some(&Value::Null) => "null",
                Some(_) => "other",
            };
            let plain_string = if uncertain {
                Value::from("unknown")
            } else {
                Value::Bool(field.is_some_and(|field| {
                    field.get("type").and_then(Value::as_str) == Some("string")
                        && field.keys().all(|keyword| FIELD_KEYS.contains(&keyword.as_str()))
                        && (!field.contains_key("default") || field.get("default") == Some(&Value::Null))
                }))
            };
            cursors.insert(
                key,
                Value::Object({
                    let mut entry = Object::new();
                    entry.insert("value", Value::from(value_type(record.and_then(|record| record.get(key)))));
                    entry.insert("declaredType", Value::from(declared_type(field_type, "string")));
                    entry.insert("required", required);
                    entry.insert("default", Value::from(default));
                    entry.insert("plainString", plain_string);
                    entry
                }),
            );
        }
        let mut collections = Object::new();
        for key in COLLECTIONS {
            let array = record.and_then(|record| record.get(key));
            let first = array.and_then(Value::as_array).and_then(|items| items.first());
            let first_object = first.and_then(Value::as_object);
            let field = properties.and_then(|properties| properties.get(key)).and_then(Value::as_object);
            let mut fields = Object::new();
            for name in RECORD_FIELDS {
                fields.insert(name, Value::from(value_type(first_object.and_then(|object| object.get(name)))));
            }
            let item = field.and_then(|field| field.get("items")).and_then(Value::as_object);
            let mut collection = Object::new();
            collection.insert("value", Value::from(value_type(array)));
            collection.insert(
                "declaredArray",
                if uncertain {
                    Value::from("unknown")
                } else {
                    Value::Bool(field.is_some_and(|field| {
                        field.get("type").and_then(Value::as_str) == Some("array")
                            || field
                                .get("type")
                                .and_then(Value::as_array)
                                .is_some_and(|types| types.iter().any(|entry| entry.as_str() == Some("array")))
                    }))
                },
            );
            if let Some(items) = array.and_then(Value::as_array) {
                collection.insert("count", Value::from((items.len() as i64).min(501)));
            }
            let mut first_entry = Object::new();
            first_entry.insert("value", Value::from(value_type(first)));
            first_entry.insert("fields", Value::Object(fields));
            collection.insert("first", Value::Object(first_entry));
            if let Some(item_schema) = field.and_then(|field| field.get("items")) {
                let mut facts = Object::new();
                facts.insert("context", Value::from(schema_context(Some(item_schema))));
                facts
                    .insert("objectType", Value::from(declared_type(item.and_then(|item| item.get("type")), "object")));
                facts.insert(
                    "arrayComposition",
                    Value::Bool(field.is_some_and(|field| {
                        ["anyOf", "oneOf", "allOf"].iter().any(|keyword| field.contains_key(keyword))
                    })),
                );
                facts.insert(
                    "arrayValueConstraint",
                    Value::Bool(field.is_some_and(|field| {
                        field.contains_key("enum") || field.contains_key("const") || field.contains_key("uniqueItems")
                    })),
                );
                facts.insert(
                    "arrayDefault",
                    Value::from(match field {
                        None => "missing",
                        Some(field) if !field.contains_key("default") => "missing",
                        Some(field) if field.get("default") == Some(&Value::Null) => "null",
                        Some(_) => "other",
                    }),
                );
                facts.insert(
                    "recordDefault",
                    Value::from(match item {
                        None => "missing",
                        Some(item) if !item.contains_key("default") => "missing",
                        Some(item) if item.get("default") == Some(&Value::Null) => "null",
                        Some(_) => "other",
                    }),
                );
                collection.insert("itemSchema", Value::Object(facts));
            }
            collections.insert(key, Value::Object(collection));
        }
        let mut location = Object::new();
        location.insert("value", Value::from(value_type(value)));
        let mut successful = Object::new();
        successful.insert("type", Value::from(value_type(record.and_then(|record| record.get("successful")))));
        successful.insert("outcome", Value::from(outcome(record.and_then(|record| record.get("successful")))));
        location.insert("successful", Value::Object(successful));
        let mut successfull = Object::new();
        successfull.insert("type", Value::from(value_type(record.and_then(|record| record.get("successfull")))));
        successfull.insert("outcome", Value::from(outcome(record.and_then(|record| record.get("successfull")))));
        location.insert("successfull", Value::Object(successfull));
        location.insert("error", Value::from(value_type(record.and_then(|record| record.get("error")))));
        location.insert("data", Value::from(value_type(record.and_then(|record| record.get("data")))));
        location.insert("response", Value::from(value_type(record.and_then(|record| record.get("response")))));
        location.insert(
            "itemsArray",
            Value::Bool(record.and_then(|record| record.get("items")).is_some_and(Value::is_array)),
        );
        let mut schema_facts = Object::new();
        schema_facts.insert("context", Value::from(schema_context(definition)));
        schema_facts.insert("objectType", Value::from(declared_type(node.and_then(|node| node.get("type")), "object")));
        schema_facts.insert("ancestorRestricted", Value::Bool(ancestor_restricted));
        location.insert("schema", Value::Object(schema_facts));
        location.insert("cursors", Value::Object(cursors));
        location.insert("collections", Value::Object(collections));
        locations.insert(name, Value::Object(location));
    }
    ComposioCalendarPageShapeFacts { bounded: true, locations: Some(Value::Object(locations)) }
}
