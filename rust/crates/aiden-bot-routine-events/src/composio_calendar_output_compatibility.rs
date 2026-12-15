//! Calendar OUTPUT validation compatibility (`main/services/bot-routine-events/composio-calendar-output-compatibility.ts`).
//! Semantic readers always receive the original response; this copy is only for validation.

use std::collections::HashSet;
use std::sync::LazyLock;

use aiden_json::{Object, Value};

use crate::util::{BoundedBounds, copy_bounded, json_bytes};

/// `CALENDAR_OUTPUT_COMPATIBILITY_VERSION`.
pub const CALENDAR_OUTPUT_COMPATIBILITY_VERSION: &str = "optional-null-page-records-v4";

const BOUNDS: BoundedBounds = BoundedBounds::new(12_000, 18, 256 * 1024);

static PROTECTED: LazyLock<HashSet<String>> = LazyLock::new(|| {
    [
        "id",
        "accountId",
        "calendarId",
        "eventId",
        "accessRole",
        "status",
        "deleted",
        "summary",
        "title",
        "description",
        "location",
        "start",
        "end",
        "date",
        "dateTime",
        "timeZone",
        "recurringEventId",
        "originalStartTime",
        "recurrence",
        "successful",
        "error",
        "data",
        "items",
        "results",
        "response",
        "tool_slug",
        "index",
        "total_count",
        "success_count",
        "error_count",
        "content",
        "structuredContent",
        "isError",
        "session",
        "session_id",
        "log_id",
        "toolkit",
        "accounts",
        "has_active_connection",
        "user_info",
        "remote_file_info",
        "remoteFileInfo",
        "truncated",
        "has_more",
        "hasMore",
        "nextCursor",
        "next_cursor",
        "nextPageToken",
        "next_page_token",
        "nextSyncToken",
        "next_sync_token",
        "correlation",
        "correlations",
        "correlation_id",
        "correlation_ids",
        "correlation_key",
        "correlation_keys",
        "correlation_token",
        "correlation_tokens",
        "correlation_index",
        "correlation_indices",
        "constructor",
        "prototype",
        "__proto__",
    ]
    .into_iter()
    .map(normalize_flat)
    .collect()
});

static PROTECTED_WORDS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    [
        "id",
        "ids",
        "uid",
        "uuid",
        "identifier",
        "identifiers",
        "account",
        "calendar",
        "event",
        "slug",
        "session",
        "cursor",
        "token",
        "page",
        "pagination",
        "continuation",
        "next",
        "sync",
        "partial",
        "truncated",
        "offload",
        "remote",
        "count",
        "error",
        "success",
        "status",
        "start",
        "starts",
        "end",
        "ends",
        "date",
        "time",
        "timestamp",
        "summary",
        "title",
        "description",
        "location",
        "access",
        "role",
        "recurrence",
        "recurring",
        "original",
        "permission",
        "auth",
        "credential",
        "scope",
        "grant",
        "default",
        "cancelled",
        "canceled",
        "signature",
        "baseline",
        "history",
        "accounts",
        "calendars",
        "events",
        "slugs",
        "sessions",
        "cursors",
        "tokens",
        "pages",
        "continuations",
        "partials",
        "offloads",
        "counts",
        "errors",
        "successes",
        "statuses",
        "dates",
        "times",
        "timestamps",
        "summaries",
        "titles",
        "descriptions",
        "locations",
        "accesses",
        "roles",
        "recurrences",
        "originals",
        "permissions",
        "credentials",
        "scopes",
        "grants",
        "defaults",
        "signatures",
        "baselines",
        "histories",
        "item",
        "items",
        "response",
        "responses",
        "result",
        "results",
        "index",
        "indexes",
        "indices",
        "tool",
        "tools",
        "toolkit",
        "toolkits",
        "correlation",
        "correlations",
        "correlated",
        "correlator",
        "correlators",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
});

static PROTECTED_LITERALS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut out: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for term in PROTECTED.iter().chain(PROTECTED_WORDS.iter()) {
        if seen.insert(term.clone()) {
            out.push(term.clone());
        }
    }
    out
});

static FIELD_KEYS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    ["type", "minLength", "maxLength", "title", "description", "default", "examples", "deprecated", "$comment"]
        .into_iter()
        .collect()
});
static ARRAY_KEYS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    ["type", "items", "minItems", "maxItems", "title", "description", "default", "examples", "deprecated", "$comment"]
        .into_iter()
        .collect()
});

fn normalize_flat(key: &str) -> String {
    key.replace('_', "").to_lowercase()
}

fn eligible_name(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    if !bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_') {
        return false;
    }
    let lower = key.to_lowercase();
    let flat = lower.replace('_', "");
    if PROTECTED.contains(&flat)
        || PROTECTED_WORDS.contains(&flat)
        || lower.split('_').any(|word| PROTECTED.contains(word) || PROTECTED_WORDS.contains(word))
    {
        return false;
    }
    !PROTECTED_LITERALS.iter().any(|term| flat.contains(term))
}

fn simple_object_schema(schema: &Value) -> Option<Object> {
    let value = schema.as_object()?;
    if value.get("type").and_then(Value::as_str) != Some("object")
        || !value.get("properties").is_some_and(Value::is_object)
    {
        return None;
    }
    if ["anyOf", "oneOf", "allOf", "enum", "const", "minProperties", "maxProperties"]
        .into_iter()
        .any(|key| value.contains_key(key))
    {
        return None;
    }
    if let Some(required) = value.get("required")
        && !required.is_array()
    {
        return None;
    }
    Some(value.clone())
}

fn optional_plain_string(schema: &Object, key: &str) -> bool {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else { return false };
    if !properties.contains_key(key) {
        return false;
    }
    if schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| required.iter().any(|item| item.as_str() == Some(key)))
    {
        return false;
    }
    let Some(field) = properties.get(key).and_then(Value::as_object) else { return false };
    if field.get("type").and_then(Value::as_str) != Some("string") {
        return false;
    }
    if field.keys().any(|keyword| !FIELD_KEYS.contains(keyword.as_str())) {
        return false;
    }
    !field.contains_key("default") || field.get("default") == Some(&Value::Null)
}

fn omit_inert_nulls(value: &mut Object, schema: &Object) {
    let keys: Vec<String> = value.keys().cloned().collect();
    for key in keys {
        if value.get(&key) == Some(&Value::Null) && optional_plain_string(schema, &key) && eligible_name(&key) {
            value.remove(&key);
        }
    }
}

const COLLECTIONS: [&str; 5] = ["items", "calendars", "calendarList", "calendar_list", "events"];

fn page_context(root: &Object, schema: &Object) -> Option<(Object, Object)> {
    if !root.contains_key("successful") && !root.contains_key("error") && !root.contains_key("data") {
        return Some((root.clone(), schema.clone()));
    }
    let data = root.get("data").and_then(Value::as_object);
    let data_schema = schema
        .get("properties")
        .and_then(Value::as_object)
        .and_then(|properties| properties.get("data"))
        .and_then(simple_object_schema);
    let success = root.get("successful") == Some(&Value::Bool(true));
    let error_ok = root.get("error").is_none_or(|error| error == &Value::Null || error.as_str() == Some(""));
    if success
        && error_ok
        && !root.contains_key("id")
        && !COLLECTIONS.iter().any(|key| root.contains_key(key))
        && let (Some(data), Some(data_schema)) = (data, data_schema)
    {
        return Some((data.clone(), data_schema));
    }
    None
}

fn declared_calendars(value: &Object, schema: &Object) -> bool {
    let collections: Vec<&str> = COLLECTIONS.into_iter().filter(|key| value.contains_key(key)).collect();
    collections.len() == 1
        && collections[0] == "calendars"
        && value.get("calendars").is_some_and(Value::is_array)
        && schema
            .get("properties")
            .and_then(Value::as_object)
            .and_then(|properties| properties.get("calendars"))
            .and_then(Value::as_object)
            .and_then(|calendars| calendars.get("type"))
            .and_then(Value::as_str)
            == Some("array")
}

fn omit_null_page_end(value: &mut Object, schema: &Object, operation: &str) {
    let collections: Vec<&str> = COLLECTIONS.into_iter().filter(|key| value.contains_key(key)).collect();
    let items_case =
        collections.len() == 1 && collections[0] == "items" && value.get("items").is_some_and(Value::is_array);
    let calendars_case = operation == "listCalendars" && declared_calendars(value, schema);
    if !(items_case || calendars_case) {
        return;
    }
    for key in ["nextPageToken", "next_page_token"] {
        if value.get(key) == Some(&Value::Null) && optional_plain_string(schema, key) {
            value.remove(key);
        }
    }
}

fn omit_page_record_nulls(value: &mut Object, schema: &Object, operation: &str) {
    let collections: Vec<&str> = COLLECTIONS.into_iter().filter(|key| value.contains_key(key)).collect();
    if collections.len() != 1 {
        return;
    }
    let key = collections[0];
    if key != "items" && !(operation == "listCalendars" && key == "calendars" && declared_calendars(value, schema)) {
        return;
    }
    let array = schema
        .get("properties")
        .and_then(Value::as_object)
        .and_then(|properties| properties.get(key))
        .and_then(Value::as_object);
    let Some(array) = array else { return };
    if array.get("type").and_then(Value::as_str) != Some("array")
        || array.keys().any(|keyword| !ARRAY_KEYS.contains(keyword.as_str()))
        || (array.contains_key("default") && array.get("default") != Some(&Value::Null))
    {
        return;
    }
    let item_schema = array.get("items").and_then(simple_object_schema);
    let Some(item_schema) = item_schema else { return };
    if item_schema.contains_key("default") && item_schema.get("default") != Some(&Value::Null) {
        return;
    }
    if let Some(Value::Array(records)) = value.get_mut(key) {
        for entry in records.iter_mut() {
            if let Value::Object(record) = entry {
                omit_inert_nulls(record, &item_schema);
            }
        }
    }
}

fn bounded(value: &Value) -> Result<Value, String> {
    let copy = copy_bounded(value, BOUNDS).ok_or_else(|| "Calendar output exceeded validation bounds.".to_owned())?;
    if json_bytes(&copy) > 256 * 1024 {
        return Err("Calendar output exceeded validation bounds.".to_owned());
    }
    Ok(copy)
}

/// `calendarOutputValidationCopy`.
pub fn calendar_output_validation_copy(
    compiled_schema: &Value,
    response: &Value,
    operation: Option<&str>,
) -> Result<Value, String> {
    let schema = simple_object_schema(&bounded(compiled_schema)?);
    let copy = bounded(response)?;
    let Some(root) = copy.as_object() else { return Ok(copy) };
    let Some(schema) = schema else { return Ok(copy) };
    let mut root = root.clone();
    omit_inert_nulls(&mut root, &schema);
    if let Some(data) = root.get("data").and_then(Value::as_object).cloned() {
        let data_schema = schema
            .get("properties")
            .and_then(Value::as_object)
            .and_then(|properties| properties.get("data"))
            .and_then(simple_object_schema);
        if let Some(data_schema) = data_schema {
            let mut data = data;
            omit_inert_nulls(&mut data, &data_schema);
            root.insert("data", Value::Object(data));
        }
    }
    if matches!(operation, Some("listCalendars" | "listEvents")) {
        let operation = operation.unwrap_or("listEvents");
        if let Some((mut page_value, page_schema)) = page_context(&root, &schema) {
            omit_null_page_end(&mut page_value, &page_schema, operation);
            omit_page_record_nulls(&mut page_value, &page_schema, operation);
            if root.get("data").is_some() && root.get("successful").is_some() {
                root.insert("data", Value::Object(page_value));
            } else {
                root = page_value;
            }
        }
    }
    Ok(Value::Object(root))
}

/// `calendarOutputRepresentationAllowed`.
pub fn calendar_output_representation_allowed(
    compiled_schema: &Value,
    response: &Value,
    operation: &str,
) -> Result<bool, String> {
    let copy = bounded(response)?;
    let Some(root) = copy.as_object() else { return Ok(false) };
    let schema = simple_object_schema(&bounded(compiled_schema)?);
    let data = root.get("data").and_then(Value::as_object);
    let alias_present =
        std::iter::once(root).chain(data).any(|value| COLLECTIONS[1..].iter().any(|key| value.contains_key(key)));
    if !alias_present {
        return Ok(true);
    }
    if operation != "listCalendars" {
        return Ok(false);
    }
    let Some(schema) = schema else { return Ok(false) };
    match page_context(root, &schema) {
        Some((page_value, page_schema)) => Ok(declared_calendars(&page_value, &page_schema)),
        None => Ok(false),
    }
}
