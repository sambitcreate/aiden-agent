//! Calendar's current read contract (`main/services/bot-routine-events/composio-calendar-contract.ts`).

use std::collections::HashMap;

use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::{Object, Value, json};
use serde::{Deserialize, Serialize};

use crate::composio_calendar_output_compatibility::{
    CALENDAR_OUTPUT_COMPATIBILITY_VERSION, calendar_output_representation_allowed, calendar_output_validation_copy,
};
use crate::composio_calendar_output_schema::normalize_composio_calendar_output_schema;
use crate::composio_calendar_page_diagnostics::{ComposioCalendarPageShapeFacts, composio_calendar_page_shape_facts};
use crate::connector_types::{CalendarReadSchemaHashes, ComposioCalendarContract};
use crate::connector_watch_composio::{
    ComposioCalendarRead, build_composio_calendar_executor_request, parse_composio_calendar_executor_response,
};
use crate::connector_watch_composio_probe::{
    CompileWorkFacts, CompileWorkFacts as WorkFacts, compile_composio_watch_input_schema,
    composio_watch_schema_diagnostic_dialect, composio_watch_schema_diagnostic_keyword,
};
use crate::connector_watch_imcp::connector_watch_json;
use crate::schema_validator::{CompiledSchema, SchemaError};
use crate::util::{BoundedBounds, copy_bounded, digest_json, js_trim, json_bytes, utf16_len};

pub const CALENDAR_SCHEMA_SLUGS: [&str; 3] = crate::connector_watch_composio::CALENDAR_SCHEMA_SLUGS;

const EXECUTOR: &str = "COMPOSIO_MULTI_EXECUTE_TOOL";
const SEARCH: &str = "COMPOSIO_SEARCH_TOOLS";
const SCHEMAS: &str = "COMPOSIO_GET_TOOL_SCHEMAS";
const HOST_EXECUTOR_OUTPUT_VERSION: &str = "calendar-single-read-output-v3";
const ACCOUNT_REFUSAL_VERSION: &str = "exact-attempt-account-refusal-v2";
const JSON_SCHEMA_TYPES: [&str; 7] = ["object", "array", "string", "number", "integer", "boolean", "null"];

pub type ComposioCalendarExecutorOutputSource = &'static str;

/// `ComposioCalendarContractError`.
#[derive(Debug, Clone, PartialEq)]
pub struct ComposioCalendarContractError {
    pub stage: String,
    pub reason: String,
    /// Boxed, as it outweighs everything else in a result.
    pub facts: Option<Box<ComposioCalendarFailureFacts>>,
    pub field: Option<String>,
}

impl std::fmt::Display for ComposioCalendarContractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Calendar's current read contract could not be verified.")
    }
}

impl std::error::Error for ComposioCalendarContractError {}

fn fail<T>(stage: &str, reason: &str, field: Option<&str>) -> Result<T, ComposioCalendarContractError> {
    Err(ComposioCalendarContractError {
        stage: stage.to_owned(),
        reason: reason.to_owned(),
        facts: None,
        field: field.map(str::to_owned),
    })
}

fn contract_error(
    stage: &str,
    reason: &str,
    facts: Option<ComposioCalendarFailureFacts>,
    field: Option<&str>,
) -> ComposioCalendarContractError {
    ComposioCalendarContractError {
        stage: stage.to_owned(),
        reason: reason.to_owned(),
        facts: facts.map(Box::new),
        field: field.map(str::to_owned),
    }
}

/// `ComposioCalendarFailureFacts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarFailureFacts {
    pub keyword: String,
    pub dialect: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_failure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_response: Option<ExecutorResponseFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_mismatch: Option<TypeMismatchFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_shape: Option<ComposioCalendarPageShapeFacts>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorExtraFields {
    pub action: Vec<String>,
    pub data: Vec<String>,
    pub result: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorResponseFacts {
    pub extra_fields: ExecutorExtraFields,
    pub mcp_is_error: bool,
    pub action_successful: Value,
    pub one_result: bool,
    pub total_one: bool,
    pub success_zero: bool,
    pub error_one: bool,
    pub index_zero: bool,
    pub calendar_list_slug: bool,
    pub response_absent_or_null: bool,
    pub item_error: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldDeclarationFacts {
    pub required: Value,
    pub default: String,
    pub nullable_allowed: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TypeMismatchFacts {
    pub expected: Vec<String>,
    pub actual: String,
    pub path: Vec<String>,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declaration: Option<FieldDeclarationFacts>,
}

/// `calendarContractObject`.
pub fn calendar_contract_object(value: &Value) -> Result<Object, ComposioCalendarContractError> {
    let Some(object) = value.as_object() else {
        return fail("schemas", "shape", None);
    };
    Ok(object.clone())
}

fn optional_object(value: Option<&Value>) -> Option<Object> {
    value.and_then(Value::as_object).cloned()
}

fn executor_response_facts(action: &Object, response: &Value) -> ExecutorResponseFacts {
    let known = ["log_id", "request_id", "session_id", "execution_time", "toolkit"];
    let extras = |value: &Object, allowed: &[&str]| -> Vec<String> {
        let keys: Vec<&str> = value.keys().map(String::as_str).filter(|key| !allowed.contains(key)).collect();
        let mut out: Vec<String> = known.iter().filter(|key| keys.contains(key)).map(|key| (*key).to_owned()).collect();
        if keys.iter().any(|key| !known.contains(key)) {
            out.push("other".to_owned());
        }
        out
    };
    let data = optional_object(action.get("data")).unwrap_or_default();
    let result = data
        .get("results")
        .and_then(Value::as_array)
        .and_then(|results| results.first())
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let envelope =
        bounded_calendar_contract_json(response).ok().and_then(|value| value.as_object().cloned()).unwrap_or_default();
    let item_error = match result.get("error") {
        None => "missing".to_owned(),
        Some(Value::String(text))
            if [
                "ACCOUNT_NOT_FOUND",
                "CONNECTED_ACCOUNT_NOT_FOUND",
                "INVALID_CONNECTED_ACCOUNT",
                "Connected account not found",
                "Connected account does not exist",
            ]
            .contains(&text.as_str()) =>
        {
            "exact_known".to_owned()
        }
        _ => "other".to_owned(),
    };
    ExecutorResponseFacts {
        extra_fields: ExecutorExtraFields {
            action: extras(action, &["successful", "error", "data", "log_id"]),
            data: extras(
                &data,
                &[
                    "results",
                    "total_count",
                    "success_count",
                    "error_count",
                    "remote_file_info",
                    "next_steps",
                    "session",
                ],
            ),
            result: extras(&result, &["tool_slug", "index", "response", "error"]),
        },
        mcp_is_error: envelope.get("isError") == Some(&Value::Bool(true)),
        action_successful: match action.get("successful") {
            Some(Value::Bool(flag)) => Value::Bool(*flag),
            _ => Value::from("other"),
        },
        one_result: data.get("results").and_then(Value::as_array).is_some_and(|results| results.len() == 1),
        total_one: data.get("total_count").and_then(Value::as_i64) == Some(1),
        success_zero: data.get("success_count").and_then(Value::as_i64) == Some(0),
        error_one: data.get("error_count").and_then(Value::as_i64) == Some(1),
        index_zero: result.get("index").and_then(Value::as_i64) == Some(0),
        calendar_list_slug: result.get("tool_slug").and_then(Value::as_str) == Some(CALENDAR_SCHEMA_SLUGS[0]),
        response_absent_or_null: result.get("response").is_none_or(|response| response == &Value::Null),
        item_error,
    }
}

/// `boundedCalendarContractJson`.
pub fn bounded_calendar_contract_json(value: &Value) -> Result<Value, ComposioCalendarContractError> {
    let result = copy_bounded(value, BoundedBounds::new(12_000, 18, 256 * 1024));
    let Some(result) = result else { return fail("schemas", "invalid", None) };
    if json_bytes(&result) > 256 * 1024 {
        return fail("schemas", "invalid", None);
    }
    Ok(result)
}

fn partial_check(value: &Object) -> Result<(), ComposioCalendarContractError> {
    for field in [
        "remote_file_info",
        "remoteFileInfo",
        "truncated",
        "has_more",
        "hasMore",
        "nextCursor",
        "next_cursor",
        "nextPageToken",
        "next_page_token",
    ] {
        if let Some(value) = value.get(field)
            && value != &Value::Null
            && value != &Value::Bool(false)
            && value.as_str() != Some("")
        {
            return fail("schemas", "invalid", None);
        }
    }
    Ok(())
}

/// `calendarContractAction`.
pub fn calendar_contract_action(value: &Value) -> Result<Object, ComposioCalendarContractError> {
    let bounded = bounded_calendar_contract_json(value)?;
    let envelope = calendar_contract_object(&bounded)?;
    let mut without_empty = envelope.clone();
    let empty_content = envelope.get("content").and_then(Value::as_array).is_some_and(Vec::is_empty)
        && envelope.contains_key("structuredContent");
    if empty_content {
        without_empty.remove("content");
    }
    let action_value = connector_watch_json(&Value::Object(without_empty))
        .map_err(|_| contract_error("schemas", "invalid", None, None))?;
    let action = calendar_contract_object(&action_value)?;
    partial_check(&action)?;
    Ok(action)
}

/// `calendarContractExecutorAction`.
pub fn calendar_contract_executor_action(value: &Value) -> Result<Object, ComposioCalendarContractError> {
    let bounded = bounded_calendar_contract_json(value)?;
    let envelope = calendar_contract_object(&bounded)?;
    let is_error = envelope.get("isError") == Some(&Value::Bool(true));
    let mut input = envelope.clone();
    if is_error {
        input.insert("isError", Value::Bool(false));
    }
    let action = calendar_contract_action(&Value::Object(input))?;
    if is_error {
        let data = optional_object(action.get("data"));
        let result = data
            .as_ref()
            .and_then(|data| data.get("results"))
            .and_then(Value::as_array)
            .filter(|results| results.len() == 1)
            .and_then(|results| results.first())
            .and_then(Value::as_object);
        let invalid = data.as_ref().and_then(|data| data.get("total_count")).and_then(Value::as_i64) != Some(1)
            || data.as_ref().and_then(|data| data.get("success_count")).and_then(Value::as_i64) != Some(0)
            || data.as_ref().and_then(|data| data.get("error_count")).and_then(Value::as_i64) != Some(1)
            || result.is_none()
            || result
                .and_then(|result| result.get("error"))
                .and_then(Value::as_str)
                .is_none_or(|text| js_trim(text).is_empty() || utf16_len(text) > 4_096)
            || result.and_then(|result| result.get("response")).is_some_and(|response| response != &Value::Null);
        if invalid {
            return fail("executor", "invalid", Some("executor_output"));
        }
    }
    Ok(action)
}

/// `calendarContractData`.
pub fn calendar_contract_data(value: &Value) -> Result<Object, ComposioCalendarContractError> {
    let action = calendar_contract_action(value)?;
    if action.get("successful") != Some(&Value::Bool(true))
        || action.get("error").is_some_and(|error| error != &Value::Null && error.as_str() != Some(""))
    {
        return fail("schemas", "invalid", None);
    }
    let data = calendar_contract_object(action.get("data").unwrap_or(&Value::Null))?;
    partial_check(&data)?;
    Ok(data)
}

fn compile(
    value: &Value,
    stage: &str,
    field: Option<&str>,
    operation: Option<&str>,
    direction: Option<&str>,
) -> Result<CompiledSchema, ComposioCalendarContractError> {
    let mut rejection: Option<crate::connector_watch_composio_probe::ComposioWatchSchemaCompileFacts> = None;
    let compiled = compile_composio_watch_input_schema(value, Some(&mut |facts| rejection = Some(facts.clone())));
    let compiled = compiled.ok();
    let Some(compiled) = compiled else {
        let dialect = rejection.as_ref().map(|rejection| rejection.dialect.clone()).unwrap_or_else(|| {
            composio_watch_schema_diagnostic_dialect(value.as_object().and_then(|object| object.get("$schema")))
        });
        let keyword =
            rejection.as_ref().map(|rejection| rejection.keyword.clone()).unwrap_or_else(|| "other".to_owned());
        let facts = ComposioCalendarFailureFacts {
            keyword,
            dialect,
            rejection_reason: rejection.as_ref().map(|rejection| rejection.reason.clone()),
            work: rejection.as_ref().map(|rejection| CompileWorkFacts {
                nodes: rejection.work.nodes,
                depth: rejection.work.depth,
                node_limit: 512,
                depth_limit: 12,
            }),
            operation: operation.map(str::to_owned),
            direction: direction.map(str::to_owned),
            ..Default::default()
        };
        return Err(contract_error(stage, "unsupported", Some(facts), field));
    };
    Ok(compiled)
}

fn canonical_response_field(key: &str) -> String {
    let known = key.len() <= 128
        && key.starts_with(|first: char| first.is_ascii_alphabetic())
        && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if !known {
        return "other".to_owned();
    }
    let lower = key.to_lowercase();
    const RESPONSE_FIELDS: &[&str] = &[
        "successful",
        "data",
        "error",
        "log_id",
        "results",
        "tool_slug",
        "index",
        "response",
        "total_count",
        "success_count",
        "error_count",
        "items",
        "id",
        "kind",
        "etag",
        "summary",
        "description",
        "location",
        "timeZone",
        "time_zone",
        "accessRole",
        "primary",
        "selected",
        "hidden",
        "deleted",
        "colorId",
        "backgroundColor",
        "foregroundColor",
        "defaultReminders",
        "notificationSettings",
        "notifications",
        "method",
        "minutes",
        "nextPageToken",
        "next_page_token",
        "nextSyncToken",
        "updated",
        "created",
        "status",
        "start",
        "end",
        "date",
        "dateTime",
        "recurringEventId",
        "originalStartTime",
        "recurrence",
        "creator",
        "organizer",
        "attendees",
        "email",
        "displayName",
        "self",
        "resource",
        "optional",
        "responseStatus",
        "reminders",
        "useDefault",
        "overrides",
        "visibility",
        "transparency",
        "sequence",
        "eventType",
        "htmlLink",
        "hangoutLink",
        "iCalUID",
        "attendeesOmitted",
        "endTimeUnspecified",
        "conferenceData",
        "conferenceProperties",
        "conferenceSolution",
        "allowedConferenceSolutionTypes",
        "entryPoints",
        "entryPointType",
        "uri",
        "label",
        "conferenceId",
        "extendedProperties",
        "private",
        "shared",
        "attachments",
        "fileUrl",
        "fileId",
        "mimeType",
        "iconLink",
        "source",
        "url",
        "title",
    ];
    let snake = |field: &str| -> String {
        let chars: Vec<char> = field.chars().collect();
        let mut out = String::new();
        for (index, ch) in chars.iter().enumerate() {
            if ch.is_ascii_uppercase() {
                let prev = index.checked_sub(1).and_then(|i| chars.get(i));
                let next = chars.get(index + 1);
                let insert = prev.is_some_and(|prev| prev.is_ascii_lowercase() || prev.is_ascii_digit())
                    || (ch.is_ascii_uppercase()
                        && next.is_some_and(|next| next.is_ascii_lowercase())
                        && prev.is_some_and(|prev| prev.is_ascii_uppercase()));
                if insert {
                    out.push('_');
                }
            }
            out.push(ch.to_ascii_lowercase());
        }
        out
    };
    for field in RESPONSE_FIELDS {
        if field.to_lowercase() == lower || snake(field) == lower {
            return (*field).to_owned();
        }
    }
    "other".to_owned()
}

fn field_declaration_facts(error: &SchemaError, schema: &Value) -> Option<FieldDeclarationFacts> {
    const COMPOSITION: [&str; 3] = ["anyOf", "oneOf", "allOf"];
    let composes = |node: &Object| COMPOSITION.iter().any(|keyword| node.contains_key(keyword));
    let keys: Vec<String> = error.schema_path.strip_prefix("#/")?.split('/').map(unescape_pointer).collect();
    let [ancestors @ .., properties, name, keyword] = keys.as_slice() else { return None };
    // Branch and item constraints need more interpretation than a direct property's declaration.
    if keyword != "type" || properties != "properties" {
        return None;
    }
    let mut parent = schema;
    let mut composed = false;
    for key in ancestors {
        let ancestor = parent.as_object();
        composed = composed || ancestor.is_some_and(composes);
        // A branch's declaration may disagree with another branch that accepts the value.
        if COMPOSITION.contains(&key.as_str())
            && ancestor.and_then(|ancestor| ancestor.get(key)).is_some_and(Value::is_array)
        {
            return None;
        }
        parent = child_value(parent, key)?;
    }
    let object = parent.as_object()?;
    let field = object.get("properties")?.as_object()?.get(name)?.as_object()?;
    composed = composed || composes(object);
    let required = if composed {
        Value::from("unknown")
    } else {
        match object.get("required") {
            None => Value::Bool(false),
            Some(Value::Array(required)) => {
                Value::Bool(required.iter().any(|item| item.as_str() == Some(name.as_str())))
            }
            Some(_) => Value::from("unknown"),
        }
    };
    let mut nullable = match field.get("type") {
        None => Value::from("unknown"),
        Some(Value::Array(types)) => Value::Bool(types.iter().any(|item| item.as_str() == Some("null"))),
        Some(Value::String(text)) => Value::Bool(text.as_str() == "null"),
        Some(_) => Value::Bool(false),
    };
    if field.get("const").is_some_and(|constant| constant != &Value::Null)
        || field.get("enum").and_then(Value::as_array).is_some_and(|items| !items.contains(&Value::Null))
    {
        nullable = Value::Bool(false);
    } else if nullable == Value::Bool(true) && (composed || composes(field)) {
        nullable = Value::from("unknown");
    }
    let default = if !field.contains_key("default") {
        "missing"
    } else if field.get("default") == Some(&Value::Null) {
        "null"
    } else {
        "other"
    };
    Some(FieldDeclarationFacts { required, default: default.to_owned(), nullable_allowed: nullable })
}

fn type_mismatch_facts(error: &SchemaError, value: &Value, schema: &Value) -> TypeMismatchFacts {
    let types: Vec<String> = match error.params.get("type") {
        Some(Value::String(text)) => vec![text.to_string()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    let declaration = field_declaration_facts(error, schema);
    let mut facts = TypeMismatchFacts {
        expected: JSON_SCHEMA_TYPES
            .iter()
            .filter(|kind| types.iter().any(|item| item == *kind))
            .map(|kind| (*kind).to_owned())
            .collect(),
        actual: "other".to_owned(),
        path: Vec::new(),
        truncated: false,
        declaration,
    };
    let parts: Vec<String> = match error.instance_path.strip_prefix('/') {
        _ if error.instance_path.is_empty() => Vec::new(),
        Some(path) if path.len() < 256 * 1024 => path.split('/').map(unescape_pointer).collect(),
        _ => {
            facts.path.push("other".to_owned());
            facts.truncated = true;
            return facts;
        }
    };
    facts.truncated = parts.len() > 18;
    let mut actual = Some(value);
    for key in parts.iter().take(18) {
        let is_index = actual.is_some_and(Value::is_array) && is_array_index(key);
        facts.path.push(if is_index { "array_index".to_owned() } else { canonical_response_field(key) });
        actual = actual.and_then(|actual| child_value(actual, key));
    }
    if !facts.truncated {
        facts.actual = match actual {
            None => "missing",
            Some(Value::Null) => "null",
            Some(Value::Array(_)) => "array",
            Some(Value::Object(_)) => "object",
            Some(Value::String(_)) => "string",
            Some(Value::Number(_)) => "number",
            Some(Value::Bool(_)) => "boolean",
        }
        .to_owned();
    }
    facts
}

fn is_array_index(key: &str) -> bool {
    key == "0" || (!key.starts_with('0') && !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit()))
}

fn unescape_pointer(key: &str) -> String {
    key.replace("~1", "/").replace("~0", "~")
}

/// An own array entry or object field.
fn child_value<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Array(items) if is_array_index(key) => items.get(key.parse::<usize>().ok()?),
        Value::Object(object) => object.get(key),
        _ => None,
    }
}

/// Where a refused value belongs.
#[derive(Default)]
struct FailureContext<'a> {
    operation: Option<&'a str>,
    direction: &'a str,
    field: Option<&'a str>,
    executor_response: Option<ExecutorResponseFacts>,
    /// The original reply of a refused read, as its private shape facts are taken.
    reply: Option<&'a Value>,
}

/// Checks `value` and describes its first error, never its contents.
fn validated(
    stage: &str,
    validator: &CompiledSchema,
    value: &Value,
    context: impl FnOnce() -> FailureContext<'static>,
) -> Result<(), ComposioCalendarContractError> {
    let Some(error) = validator.first_error(value) else { return Ok(()) };
    Err(validation_failure(stage, validator, &error, context()))
}

fn validation_failure(
    stage: &str,
    validator: &CompiledSchema,
    error: &SchemaError,
    context: FailureContext<'_>,
) -> ComposioCalendarContractError {
    let schema = &validator.schema;
    let facts = ComposioCalendarFailureFacts {
        keyword: composio_watch_schema_diagnostic_keyword(&error.keyword),
        dialect: composio_watch_schema_diagnostic_dialect(schema.get("$schema")),
        operation: context.operation.map(str::to_owned),
        direction: Some(context.direction.to_owned()),
        executor_response: context.executor_response,
        type_mismatch: context
            .reply
            .filter(|_| error.keyword == "type")
            .map(|reply| type_mismatch_facts(error, reply, schema)),
        page_shape: context.reply.map(|reply| composio_calendar_page_shape_facts(schema, reply)),
        ..Default::default()
    };
    contract_error(stage, "invalid", Some(facts), context.field)
}

fn compile_calendar_output(value: &Value, operation: &str) -> Result<CompiledSchema, ComposioCalendarContractError> {
    let normalized = match normalize_composio_calendar_output_schema(value) {
        Ok(normalized) => normalized,
        Err(error) => {
            let facts = ComposioCalendarFailureFacts {
                keyword: error.keyword,
                dialect: composio_watch_schema_diagnostic_dialect(
                    value.as_object().and_then(|object| object.get("$schema")),
                ),
                rejection_reason: Some(
                    if error.failure == "expansion_limit" { "schema_limit" } else { "schema_structure" }.to_owned(),
                ),
                work: Some(WorkFacts { nodes: error.nodes, depth: error.depth, node_limit: 512, depth_limit: 12 }),
                operation: Some(operation.to_owned()),
                direction: Some("output".to_owned()),
                reference_failure: Some(error.failure),
                ..Default::default()
            };
            return Err(contract_error("read_response", "unsupported", Some(facts), None));
        }
    };
    if let Some(audit) = &normalized.audit {
        compile(audit, "read_response", None, Some(operation), Some("output"))?;
    }
    compile(&normalized.schema, "read_response", None, Some(operation), Some("output"))
}

fn unique_tool(metadata: &[BotMcpRemoteTool], name: &str) -> Result<Value, ComposioCalendarContractError> {
    let metadata_value =
        aiden_json::to_value(metadata).map_err(|_| contract_error("inventory", "invalid", None, None))?;
    let copy = bounded_calendar_contract_json(&metadata_value)?;
    let Some(array) = copy.as_array() else { return fail("inventory", "invalid", None) };
    if array.len() > 128 {
        return fail("inventory", "invalid", None);
    }
    let mut seen = std::collections::HashSet::new();
    for value in array {
        let tool = calendar_contract_object(value)?;
        let Some(name) = tool.get("name").and_then(Value::as_str) else {
            return fail("inventory", "invalid", None);
        };
        if name.is_empty() || !seen.insert(name.to_owned()) {
            return fail("inventory", "invalid", None);
        }
    }
    let tools: Vec<&Value> =
        array.iter().filter(|value| value.get("name").and_then(Value::as_str) == Some(name)).collect();
    if tools.len() != 1 {
        return fail("inventory", "missing", None);
    }
    Ok(tools[0].clone())
}

fn tool_property(value: Option<&Value>, key: &str) -> Option<Value> {
    value?.as_object()?.get("properties")?.as_object()?.get(key).cloned()
}

fn session_args(schema: &Value, session_id: Option<&str>) -> Result<Object, ComposioCalendarContractError> {
    let Some(session_id) = session_id else { return Ok(Object::new()) };
    if session_id.is_empty() || utf16_len(session_id) > 256 || session_id.chars().any(char::is_control) {
        return fail("schemas", "invalid", None);
    }
    if tool_property(Some(schema), "session_id").is_some() {
        let mut object = Object::new();
        object.insert("session_id", Value::from(session_id.to_owned()));
        Ok(object)
    } else {
        Ok(Object::new())
    }
}

/// `buildCalendarSearchRequest`.
pub fn build_calendar_search_request(metadata: &[BotMcpRemoteTool]) -> Result<Value, ComposioCalendarContractError> {
    let tool = unique_tool(metadata, SEARCH)?;
    let read_only =
        tool.get("annotations").and_then(Value::as_object).and_then(|annotations| annotations.get("readOnlyHint"))
            == Some(&Value::Bool(true));
    if !read_only {
        return fail("search", "unsupported", None);
    }
    let args = json!({
        "queries": [{
            "use_case": "Find read-only Google Calendar tools for explicit calendar IDs, timed events in a time window and an event by ID."
        }],
        "session": { "generate_id": true }
    });
    let schema = tool.get("inputSchema").cloned().unwrap_or(Value::Null);
    let validator = compile(&schema, "search", None, None, Some("input"))?;
    validated("search", &validator, &args, || FailureContext { direction: "input", ..Default::default() })?;
    Ok(args)
}

/// `buildCalendarSchemasRequest`.
pub fn build_calendar_schemas_request(
    metadata: &[BotMcpRemoteTool],
    session_id: Option<&str>,
) -> Result<Value, ComposioCalendarContractError> {
    let tool = unique_tool(metadata, SCHEMAS)?;
    let read_only =
        tool.get("annotations").and_then(Value::as_object).and_then(|annotations| annotations.get("readOnlyHint"))
            == Some(&Value::Bool(true));
    if !read_only {
        return fail("schemas", "unsupported", None);
    }
    let schema = tool.get("inputSchema").cloned().unwrap_or(Value::Null);
    let mut args = Object::new();
    args.insert("tool_slugs", Value::Array(CALENDAR_SCHEMA_SLUGS.iter().map(|slug| Value::from(*slug)).collect()));
    if tool_property(Some(&schema), "include").is_some() {
        args.insert("include", Value::Array(vec![Value::from("input_schema"), Value::from("output_schema")]));
    }
    for (key, value) in session_args(&schema, session_id)? {
        args.insert(key, value);
    }
    let args_value = Value::Object(args);
    let validator = compile(&schema, "schemas", None, None, Some("input"))?;
    validated("schemas", &validator, &args_value, || FailureContext { direction: "input", ..Default::default() })?;
    Ok(args_value)
}

fn host_executor_output() -> Value {
    let empty_error = json!({ "anyOf": [{ "type": "null" }, { "type": "string", "maxLength": 0 }] });
    let result_schema = |success: bool| {
        let mut properties = Object::new();
        properties.insert(
            "tool_slug",
            json!({ "type": "string", "enum": [CALENDAR_SCHEMA_SLUGS[0], CALENDAR_SCHEMA_SLUGS[1], CALENDAR_SCHEMA_SLUGS[2]] }),
        );
        properties.insert("index", json!({ "type": "integer", "const": 0 }));
        properties.insert("response", json!({ "type": if success { "object" } else { "null" } }));
        properties.insert(
            "error",
            if success { empty_error.clone() } else { json!({ "type": "string", "minLength": 1, "maxLength": 4096 }) },
        );
        let mut object = Object::new();
        object.insert("type", Value::from("object"));
        object.insert("properties", Value::Object(properties));
        object.insert(
            "required",
            json!(if success { vec!["tool_slug", "index", "response"] } else { vec!["tool_slug", "index", "error"] }),
        );
        object.insert("additionalProperties", Value::Bool(false));
        Value::Object(object)
    };
    let data_schema = |success: bool| {
        let mut results_props = Object::new();
        results_props.insert("type", Value::from("array"));
        results_props.insert("minItems", Value::from(1));
        results_props.insert("maxItems", Value::from(1));
        results_props.insert("items", result_schema(success));
        let mut properties = Object::new();
        properties.insert("results", Value::Object(results_props));
        properties.insert("total_count", json!({ "type": "integer", "const": 1 }));
        properties.insert("success_count", json!({ "type": "integer", "const": if success { 1 } else { 0 } }));
        properties.insert("error_count", json!({ "type": "integer", "const": if success { 0 } else { 1 } }));
        properties.insert("remote_file_info", json!({ "type": "null" }));
        properties.insert("next_steps", json!({ "type": ["string", "null"], "maxLength": 4096 }));
        properties.insert("session", json!({ "anyOf": [{ "type": "null" }, { "type": "object", "properties": { "id": { "type": "string", "maxLength": 256 }, "instructions": { "type": "string", "maxLength": 4096 } }, "required": [], "additionalProperties": false }] }));
        let mut object = Object::new();
        object.insert("type", Value::from("object"));
        object.insert("properties", Value::Object(properties));
        object.insert("required", json!(["results", "total_count", "success_count", "error_count"]));
        object.insert("additionalProperties", Value::Bool(false));
        Value::Object(object)
    };
    let mut success_props = Object::new();
    success_props.insert("successful", json!({ "type": "boolean", "const": true }));
    success_props.insert("error", empty_error.clone());
    success_props.insert("data", data_schema(true));
    success_props.insert("log_id", json!({ "type": "string", "maxLength": 256 }));
    let mut success_object = Object::new();
    success_object.insert("type", Value::from("object"));
    success_object.insert("properties", Value::Object(success_props));
    success_object.insert("required", json!(["successful", "data"]));
    success_object.insert("additionalProperties", Value::Bool(false));

    let mut failure_props = Object::new();
    failure_props.insert("successful", json!({ "type": "boolean" }));
    failure_props.insert("error", json!({ "anyOf": [{ "type": "null" }, { "type": "string", "maxLength": 4096 }] }));
    failure_props.insert("data", data_schema(false));
    failure_props.insert("log_id", json!({ "type": "string", "maxLength": 256 }));
    let mut failure_object = Object::new();
    failure_object.insert("type", Value::from("object"));
    failure_object.insert("properties", Value::Object(failure_props));
    failure_object.insert("required", json!(["successful", "data"]));
    failure_object.insert("additionalProperties", Value::Bool(false));

    let mut output = Object::new();
    output.insert("type", Value::from("object"));
    output.insert("properties", Value::Object(Object::new()));
    output.insert("oneOf", Value::Array(vec![Value::Object(success_object), Value::Object(failure_object)]));
    Value::Object(output)
}

/// Verified, ephemeral Calendar read contract.
pub struct VerifiedCalendarContract {
    pub contract: ComposioCalendarContract,
    pub executor_output_source: String,
    executor_input: Value,
    execute_validator: CompiledSchema,
    host_output_validator: CompiledSchema,
    executor_output_validator: Option<CompiledSchema>,
    read_validators: HashMap<String, CompiledSchema>,
    output_validators: HashMap<String, CompiledSchema>,
}

impl VerifiedCalendarContract {
    fn validate_executor_output(
        &self,
        response: &Value,
        operation: Option<&str>,
    ) -> Result<(), ComposioCalendarContractError> {
        let action = calendar_contract_executor_action(response)?;
        let action_value = Value::Object(action.clone());
        // The host contract always applies. A declared schema can only narrow it.
        for validator in std::iter::once(&self.host_output_validator).chain(&self.executor_output_validator) {
            if let Some(error) = validator.first_error(&action_value) {
                let context = FailureContext {
                    operation,
                    direction: "output",
                    field: Some("executor_output"),
                    executor_response: Some(executor_response_facts(&action, response)),
                    reply: None,
                };
                return Err(validation_failure("executor", validator, &error, context));
            }
        }
        let data = action.get("data").and_then(Value::as_object).cloned().unwrap_or_default();
        let result = data
            .get("results")
            .and_then(Value::as_array)
            .and_then(|results| results.first())
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if data.get("error_count").and_then(Value::as_i64) == Some(1)
            && result.get("error").and_then(Value::as_str).is_none_or(|error| js_trim(error).is_empty())
        {
            return fail("executor", "invalid", Some("executor_output"));
        }
        Ok(())
    }

    /// `request`.
    pub fn request(
        &self,
        read: &ComposioCalendarRead,
        session_id: Option<&str>,
    ) -> Result<Value, ComposioCalendarContractError> {
        let args = build_composio_calendar_executor_request(read)
            .map_err(|_| contract_error("read_arguments", "invalid", None, None))?;
        let item = args
            .get("tools")
            .and_then(Value::as_array)
            .and_then(|tools| tools.first())
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(|| contract_error("read_arguments", "invalid", None, None))?;
        let slug = item.get("tool_slug").and_then(Value::as_str).unwrap_or_default().to_owned();
        let arguments = item.get("arguments").cloned().unwrap_or(Value::Null);
        let validator =
            self.read_validators.get(&slug).ok_or_else(|| contract_error("read_arguments", "invalid", None, None))?;
        let input = |field| FailureContext {
            operation: Some(read.kind_str()),
            direction: "input",
            field,
            ..Default::default()
        };
        validated("read_arguments", validator, &arguments, || input(None))?;
        let mut result = args.as_object().cloned().unwrap_or_default();
        for (key, value) in session_args(&self.executor_input, session_id)? {
            result.insert(key, value);
        }
        let result_value = Value::Object(result);
        validated("executor", &self.execute_validator, &result_value, || input(Some("executor_input")))?;
        Ok(result_value)
    }

    /// `executorResponse`.
    pub fn executor_response(&self, response: &Value) -> Result<(), ComposioCalendarContractError> {
        self.validate_executor_output(response, None)
    }

    /// `response`.
    pub fn response(&self, read: &ComposioCalendarRead, response: &Value) -> Result<(), ComposioCalendarContractError> {
        self.validate_executor_output(response, Some(read.kind_str()))?;
        let args = build_composio_calendar_executor_request(read)
            .map_err(|_| contract_error("read_response", "invalid", None, None))?;
        let slug = args
            .get("tools")
            .and_then(Value::as_array)
            .and_then(|tools| tools.first())
            .and_then(|item| item.get("tool_slug"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let bounded = bounded_calendar_contract_json(response)?;
        let upstream = parse_composio_calendar_executor_response(&bounded, read)
            .map_err(|_| contract_error("read_response", "invalid", None, None))?;
        let upstream_value = Value::Object(upstream.clone());
        let validator =
            self.output_validators.get(&slug).ok_or_else(|| contract_error("read_response", "invalid", None, None))?;
        let copy = calendar_output_validation_copy(&validator.schema, &upstream_value, Some(read.kind_str()))
            .map_err(|_| contract_error("read_response", "invalid", None, None))?;
        if let Some(error) = validator.first_error(&copy) {
            let context = FailureContext {
                operation: Some(read.kind_str()),
                direction: "output",
                reply: Some(&upstream_value),
                ..Default::default()
            };
            return Err(validation_failure("read_response", validator, &error, context));
        }
        let allowed = calendar_output_representation_allowed(&validator.schema, &upstream_value, read.kind_str())
            .map_err(|_| contract_error("read_response", "invalid", None, None))?;
        if !allowed {
            return Err(contract_error(
                "read_response",
                "invalid",
                Some(ComposioCalendarFailureFacts {
                    keyword: "other".to_owned(),
                    dialect: composio_watch_schema_diagnostic_dialect(
                        validator.schema.as_object().and_then(|object| object.get("$schema")),
                    ),
                    operation: Some(read.kind_str().to_owned()),
                    direction: Some("output".to_owned()),
                    page_shape: Some(composio_calendar_page_shape_facts(&validator.schema, &upstream_value)),
                    ..Default::default()
                }),
                None,
            ));
        }
        Ok(())
    }
}

/// `verifyCalendarContract`.
pub fn verify_calendar_contract(
    metadata: &[BotMcpRemoteTool],
    response: &Value,
    expected: Option<&ComposioCalendarContract>,
) -> Result<VerifiedCalendarContract, ComposioCalendarContractError> {
    let executor = unique_tool(metadata, EXECUTOR)?;
    let executor_object = executor.as_object().cloned().unwrap_or_default();
    let Some(executor_input) = executor_object.get("inputSchema").and_then(Value::as_object).cloned() else {
        let reason = if executor_object.get("inputSchema").is_none() { "missing" } else { "invalid" };
        return fail("executor", reason, Some("executor_input"));
    };
    let executor_input_value = Value::Object(executor_input.clone());
    let items = tool_property(Some(&executor_input_value), "tools").and_then(|tools| tools.get("items").cloned());
    let selector = items.as_ref().and_then(|items| tool_property(Some(items), "account"));
    if selector.as_ref().and_then(Value::as_object).is_none() {
        return fail("executor", "missing", Some("account_selector"));
    }
    let execute_validator = compile(&executor_input_value, "executor", Some("executor_input"), None, Some("input"))?;
    let output_schema = executor_object.get("outputSchema").cloned();
    let executor_output_source = if output_schema.is_none() { "host_contract" } else { "declared" };
    let host_output_validator =
        compile(&host_executor_output(), "executor", Some("executor_output"), None, Some("output"))?;
    let executor_output_validator = match &output_schema {
        None => None,
        Some(schema) => Some(compile(schema, "executor", Some("executor_output"), None, Some("output"))?),
    };
    let data = calendar_contract_data(response)?;
    if data.get("success") != Some(&Value::Bool(true))
        || data.get("not_found").is_some_and(|not_found| !not_found.as_array().is_some_and(Vec::is_empty))
    {
        return fail("schemas", "missing", None);
    }
    let definitions = calendar_contract_object(data.get("tool_schemas").unwrap_or(&Value::Null))?;
    if definitions.len() != CALENDAR_SCHEMA_SLUGS.len()
        || definitions.keys().any(|slug| !CALENDAR_SCHEMA_SLUGS.contains(&slug.as_str()))
    {
        return fail("schemas", "missing", None);
    }
    let operations = ["listCalendars", "listEvents", "getEvent"];
    let mut validators = HashMap::new();
    let mut output_validators = HashMap::new();
    let mut hashes: Vec<String> = Vec::new();
    for (index, slug) in CALENDAR_SCHEMA_SLUGS.iter().enumerate() {
        let definition = calendar_contract_object(definitions.get(slug).unwrap_or(&Value::Null))?;
        let toolkit_valid = definition.get("toolkit").and_then(Value::as_str).is_some_and(|toolkit| {
            !toolkit.is_empty()
                && toolkit.bytes().all(|b| b.is_ascii_alphabetic())
                && toolkit.eq_ignore_ascii_case("googlecalendar")
        });
        if definition.get("tool_slug").and_then(Value::as_str) != Some(*slug)
            || !toolkit_valid
            || definition.get("hasFullSchema") == Some(&Value::Bool(false))
            || definition.contains_key("schemaRef")
        {
            return fail("schemas", "invalid", None);
        }
        let input = calendar_contract_object(definition.get("input_schema").unwrap_or(&Value::Null))?;
        let output = calendar_contract_object(definition.get("output_schema").unwrap_or(&Value::Null))?;
        if output.get("type").and_then(Value::as_str) != Some("object")
            || !output.get("properties").is_some_and(Value::is_object)
        {
            return fail("schemas", "unsupported", None);
        }
        let operation = operations[index];
        let input_value = Value::Object(input.clone());
        let output_value = Value::Object(output.clone());
        validators
            .insert((*slug).to_owned(), compile(&input_value, "read_arguments", None, Some(operation), Some("input"))?);
        output_validators.insert((*slug).to_owned(), compile_calendar_output(&output_value, operation)?);
        let mut pair = Object::new();
        pair.insert("input", input_value);
        pair.insert("output", output_value);
        hashes.push(digest_json(&Value::Object(pair)));
    }
    let mut executor_facts = Object::new();
    executor_facts.insert("input", executor_object.get("inputSchema").cloned().unwrap_or(Value::Null));
    executor_facts.insert("output", output_schema.clone().unwrap_or(Value::Null));
    executor_facts.insert("outputSource", Value::from(executor_output_source));
    executor_facts.insert("hostOutputVersion", Value::from(HOST_EXECUTOR_OUTPUT_VERSION));
    executor_facts.insert("hostOutput", host_executor_output());
    executor_facts.insert("accountRefusalVersion", Value::from(ACCOUNT_REFUSAL_VERSION));
    executor_facts.insert("outputCompatibilityVersion", Value::from(CALENDAR_OUTPUT_COMPATIBILITY_VERSION));
    let contract = ComposioCalendarContract {
        revision: "composio-calendar-v1".to_owned(),
        executor_schema_hash: digest_json(&Value::Object(executor_facts)),
        read_schema_hashes: CalendarReadSchemaHashes {
            list_calendars: hashes[0].clone(),
            list_events: hashes[1].clone(),
            get_event: hashes[2].clone(),
        },
    };
    if let Some(expected) = expected {
        let expected_value =
            aiden_json::to_value(expected).map_err(|_| contract_error("schema_drift", "changed", None, None))?;
        let contract_value =
            aiden_json::to_value(&contract).map_err(|_| contract_error("schema_drift", "changed", None, None))?;
        if digest_json(&expected_value) != digest_json(&contract_value) {
            return fail("schema_drift", "changed", None);
        }
    }
    Ok(VerifiedCalendarContract {
        contract,
        executor_output_source: executor_output_source.to_owned(),
        executor_input: executor_input_value,
        execute_validator,
        host_output_validator,
        executor_output_validator,
        read_validators: validators,
        output_validators,
    })
}
