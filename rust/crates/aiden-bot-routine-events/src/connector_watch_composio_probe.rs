//! Foreground Composio catalog inspection (`main/services/bot-routine-events/connector-watch-composio-probe.ts`).

use aiden_core::Clock;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use aiden_json::{JsString, Object, Value};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::connector_text::connector_text_is_well_formed;
use crate::connector_watch_imcp::connector_watch_json;
use crate::schema_validator::{
    CompiledSchema, SchemaWork, compile_compiled_schema, diagnostic_dialect, diagnostic_keyword,
    inspect_restricted_schema,
};
use crate::util::{AbortSignal, BoundedBounds, canonical_json, copy_bounded, json_bytes, obj, sha256_hex};

const SEARCH: &str = "COMPOSIO_SEARCH_TOOLS";
const SCHEMAS: &str = "COMPOSIO_GET_TOOL_SCHEMAS";
const EXECUTE: &str = "COMPOSIO_MULTI_EXECUTE_TOOL";
const CANDIDATES_EMAIL: [&str; 5] = [
    "GMAIL_GET_PROFILE",
    "GMAIL_LIST_LABELS",
    "GMAIL_FETCH_EMAILS",
    "GMAIL_FETCH_MESSAGE_BY_MESSAGE_ID",
    "GMAIL_LIST_HISTORY",
];
const CANDIDATES_CALENDAR: [&str; 4] = [
    "GOOGLECALENDAR_LIST_CALENDARS",
    "GOOGLECALENDAR_EVENTS_LIST",
    "GOOGLECALENDAR_EVENTS_GET",
    "GOOGLECALENDAR_EVENTS_INSTANCES",
];
const QUERY_EMAIL: &str = "Find read-only Gmail tools for profile and label IDs, message IDs and header metadata, and mailbox change history.";
const QUERY_CALENDAR: &str = "Find read-only Google Calendar tools for calendar IDs, timed events in a time window, an event by ID, and recurring event instances.";
const MAX_REPLY_BYTES: i64 = 256 * 1024;
const MAX_TOTAL_BYTES: i64 = 1024 * 1024;
const MAX_PAGES: usize = 4;
const MAX_TOOLS: usize = 128;
const TIMEOUT_MS: u64 = 15_000;
const FIELD_NAMES: &[&str] = &[
    "account",
    "connected_account_id",
    "user_id",
    "query",
    "label_ids",
    "ids_only",
    "include_payload",
    "verbose",
    "page_token",
    "max_results",
    "message_id",
    "format",
    "start_history_id",
    "history_types",
    "label_id",
    "calendarId",
    "timeMin",
    "timeMax",
    "timeZone",
    "singleEvents",
    "showDeleted",
    "maxResults",
    "pageToken",
    "syncToken",
    "fields",
    "eventId",
    "originalStart",
    "calendar_id",
    "event_id",
];

/// `ComposioWatchProbeKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposioWatchProbeKind {
    Email,
    Calendar,
    Both,
}

/// `ComposioWatchProbeTool`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComposioWatchProbeTool {
    Search,
    Schemas,
}

impl ComposioWatchProbeTool {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Search => SEARCH,
            Self::Schemas => SCHEMAS,
        }
    }
}

/// Result of one `tools/list` page from the foreground port.
#[derive(Debug, Clone)]
pub struct ComposioWatchProbePage {
    pub tools: Vec<Value>,
    pub next_cursor: Option<Value>,
}

/// `ComposioWatchProbePort`.
#[async_trait]
pub trait ComposioWatchProbePort: Send + Sync {
    fn foreground(&self) -> bool;
    async fn assert_current(&self, signal: &AbortSignal) -> Result<(), String>;
    async fn list_tools(&self, cursor: Option<&str>, signal: &AbortSignal) -> Result<ComposioWatchProbePage, String>;
    async fn call(&self, tool: ComposioWatchProbeTool, args: &Value, signal: &AbortSignal) -> Result<Value, String>;
}

/// `ComposioWatchProbeCode`.
pub type ComposioWatchProbeCode = &'static str;

/// `ComposioWatchProbeRejection`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioWatchProbeRejection {
    pub stage: String,
    pub tool: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyword: Option<String>,
    pub inventory: InventorySeen,
    pub root: RootFacts,
    pub compatibility: CompatibilityFacts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct InventorySeen {
    pub search_seen: bool,
    pub schemas_seen: bool,
    pub executor_seen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RootFacts {
    #[serde(rename = "type")]
    pub value_type: String,
    pub dialect: String,
    pub properties_object: bool,
    pub required_array: bool,
    pub unknown_required: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityFacts {
    pub queries_array: bool,
    pub use_case_string: bool,
    pub session_object: bool,
    pub generate_id_boolean: bool,
    pub tool_slugs_array: bool,
    pub tool_slug_items_string: bool,
    pub session_id_string: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ResponseValueFacts {
    #[serde(rename = "type")]
    pub value_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boolean: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe_integer: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseCallsFacts {
    pub search_started: bool,
    pub search_returned: bool,
    pub schemas_started: bool,
    pub schemas_returned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseInventoryFacts {
    pub initial_complete: bool,
    pub refreshed_complete: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirstContentFacts {
    pub value: ResponseValueFacts,
    pub type_is_text: bool,
    pub text: ResponseValueFacts,
    pub text_json: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeFacts {
    pub value: ResponseValueFacts,
    pub fields: Object,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_content: Option<FirstContentFacts>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionFacts {
    pub successful: ResponseValueFacts,
    pub success: ResponseValueFacts,
    pub error: ResponseValueFacts,
    pub data: ResponseValueFacts,
    pub result: ResponseValueFacts,
    pub response: ResponseValueFacts,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataFacts {
    pub results: ResponseValueFacts,
    pub tool_schemas: ResponseValueFacts,
    pub toolkit_connection_statuses: ResponseValueFacts,
    pub time_info: ResponseValueFacts,
    pub next_steps_guidance: ResponseValueFacts,
    pub session: ResponseValueFacts,
    pub success: ResponseValueFacts,
    pub not_found: ResponseValueFacts,
}

/// `ComposioWatchProbeResponseRejection`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioWatchProbeResponseRejection {
    pub stage: String,
    pub tool: String,
    pub field: String,
    pub reason: String,
    pub calls: ResponseCallsFacts,
    pub inventory: ResponseInventoryFacts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<ResponseValueFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolkit_classification: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope: Option<EnvelopeFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<DataFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<Object>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionAccountFacts {
    #[serde(rename = "type")]
    pub value_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionFirstAccount {
    pub value: ConnectionAccountFacts,
    pub status_is_active: bool,
    pub id_format: String,
    pub fields: Object,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionMetadataShape {
    pub kind: String,
    pub accounts: ConnectionAccountFacts,
    #[serde(rename = "account_selection")]
    pub account_selection: ConnectionAccountFacts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_account: Option<ConnectionFirstAccount>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeMetaProof {
    pub tool: String,
    pub schema_hash: String,
    pub read_only_hint: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountDeclarations {
    pub executor: bool,
    pub executor_item: bool,
    pub upstream: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeCandidate {
    pub kind: String,
    pub slug: String,
    pub input_schema_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolkit_classification: Option<String>,
    pub input_fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionReported {
    pub email: bool,
    pub calendar: bool,
}

/// `ComposioWatchProbePrivateProof`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioWatchProbePrivateProof {
    pub revision: String,
    pub meta: Vec<ProbeMetaProof>,
    pub account_declarations: AccountDeclarations,
    pub candidates: Vec<ProbeCandidate>,
    pub active_connection_reported: ConnectionReported,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_metadata: Option<Vec<ConnectionMetadataShape>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<ComposioWatchProbeRejection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_rejection: Option<ComposioWatchProbeResponseRejection>,
}

/// `ComposioWatchProbeResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioWatchProbeResult {
    pub available: bool,
    pub checked_at: i64,
    pub status: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_proof: Option<ComposioWatchProbePrivateProof>,
}

/// `ComposioWatchProbePublicResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioWatchProbePublicResult {
    pub available: bool,
    pub checked_at: i64,
    pub status: String,
    pub code: String,
    pub message: String,
}

/// `ComposioWatchSchemaCompileFacts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioWatchSchemaCompileFacts {
    pub reason: String,
    pub keyword: String,
    pub dialect: String,
    pub work: CompileWorkFacts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompileWorkFacts {
    pub nodes: usize,
    pub depth: usize,
    pub node_limit: usize,
    pub depth_limit: usize,
}

pub use crate::schema_validator::{
    diagnostic_dialect as composio_watch_schema_diagnostic_dialect,
    diagnostic_keyword as composio_watch_schema_diagnostic_keyword,
};

pub fn public_composio_watch_probe_result(result: &ComposioWatchProbeResult) -> ComposioWatchProbePublicResult {
    let code = if is_known_code(&result.code) { result.code.clone() } else { "inspection_failed".to_owned() };
    let status = if code == "account_routing_unverified" {
        "inspected"
    } else if code == "cancelled" {
        "cancelled"
    } else {
        "unavailable"
    };
    let checked_at = if result.checked_at >= 0 { result.checked_at } else { 0 };
    let message = if status == "inspected" {
        "Composio’s watch schemas were inspected. This metadata check does not verify account routing."
    } else if status == "cancelled" {
        "Composio inspection was cancelled."
    } else {
        "Composio’s watch schema information is unavailable. Review its existing setup on this computer and try again."
    };
    ComposioWatchProbePublicResult {
        available: false,
        checked_at,
        status: status.to_owned(),
        code,
        message: message.to_owned(),
    }
}

fn is_known_code(code: &str) -> bool {
    [
        "account_routing_unverified",
        "foreground_required",
        "unsupported_request",
        "access_changed",
        "cancelled",
        "timed_out",
        "invalid_inventory",
        "unsupported_meta_schema",
        "tool_failed",
        "invalid_response",
        "schemas_incomplete",
        "no_matching_tools",
        "limit_exceeded",
        "inspection_failed",
    ]
    .contains(&code)
}

fn now_ms() -> i64 {
    aiden_core::SystemClock::new().now_ms()
}

fn hash_value(value: &Value) -> String {
    sha256_hex(&canonical_json(value))
}

fn property<'a>(schema: Option<&'a Value>, name: &str) -> Option<&'a Value> {
    let schema = schema?.as_object()?;
    let properties = schema.get("properties")?.as_object()?;
    properties.get(name).filter(|value| value.is_object())
}

fn supports_string(schema: Option<&Value>, name: &str, value: &str) -> bool {
    let Some(field) = property(schema, name) else { return false };
    let Some(field) = field.as_object() else { return false };
    if field.get("type").and_then(Value::as_str) != Some("string") {
        return false;
    }
    match field.get("enum") {
        None => true,
        Some(Value::Array(items)) => items.iter().any(|item| item.as_str() == Some(value)),
        _ => false,
    }
}

#[derive(Debug, Clone)]
pub struct ProbeError {
    code: String,
    rejection: Option<Box<RejectionBody>>,
}

#[derive(Debug, Clone)]
struct RejectionBody {
    tool: String,
    reason: String,
    schema_hash: Option<String>,
    keyword: Option<String>,
    root: RootFacts,
    compatibility: CompatibilityFacts,
    work: Option<SchemaWork>,
}

fn probe_error(code: &str) -> ProbeError {
    ProbeError { code: code.to_owned(), rejection: None }
}

fn reject_meta_error(tool: &str, reason: &str, schema: Option<&Value>, keyword: Option<&str>) -> ProbeError {
    reject_meta_error_work(tool, reason, schema, keyword, None)
}

fn reject_meta_error_work(
    tool: &str,
    reason: &str,
    schema: Option<&Value>,
    keyword: Option<&str>,
    work: Option<SchemaWork>,
) -> ProbeError {
    let root = schema.and_then(Value::as_object);
    let raw_type = root.and_then(|root| root.get("type"));
    let type_category = match raw_type {
        None => "missing",
        Some(Value::Array(_)) => "union",
        Some(Value::String(text))
            if ["object", "array", "string", "number", "integer", "boolean", "null"].contains(&text.as_str()) =>
        {
            text.as_str()
        }
        _ => "other",
    };
    let known_required: &[&str] = match tool {
        SEARCH => &["queries", "session"],
        SCHEMAS => &["tool_slugs", "include", "session_id"],
        _ => &[],
    };
    let queries = property(schema, "queries");
    let session = property(schema, "session");
    let slugs = property(schema, "tool_slugs");
    let slug_items = slugs.and_then(|slugs| slugs.get("items"));
    let root_dialect = diagnostic_dialect(root.and_then(|root| root.get("$schema")));
    let required_unknown = root.and_then(|root| root.get("required")).map(|required| match required {
        Value::Array(items) => {
            items.iter().any(|entry| entry.as_str().is_none_or(|name| !known_required.contains(&name)))
        }
        _ => true,
    });
    let body = RejectionBody {
        tool: tool.to_owned(),
        reason: reason.to_owned(),
        schema_hash: schema.map(hash_value),
        keyword: keyword.map(diagnostic_keyword),
        root: RootFacts {
            value_type: type_category.to_owned(),
            dialect: root_dialect,
            properties_object: root.and_then(|root| root.get("properties")).is_some_and(Value::is_object),
            required_array: root.and_then(|root| root.get("required")).is_some_and(Value::is_array),
            unknown_required: required_unknown,
        },
        compatibility: CompatibilityFacts {
            queries_array: queries.and_then(|value| value.get("type")).and_then(Value::as_str) == Some("array"),
            use_case_string: queries
                .and_then(|queries| property(queries.get("items"), "use_case"))
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str)
                == Some("string"),
            session_object: session.and_then(|value| value.get("type")).and_then(Value::as_str) == Some("object"),
            generate_id_boolean: property(session, "generate_id")
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str)
                == Some("boolean"),
            tool_slugs_array: slugs.and_then(|value| value.get("type")).and_then(Value::as_str) == Some("array"),
            tool_slug_items_string: slug_items
                .and_then(Value::as_object)
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str)
                == Some("string"),
            session_id_string: property(schema, "session_id")
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str)
                == Some("string"),
        },
        work,
    };
    ProbeError { code: "unsupported_meta_schema".to_owned(), rejection: Some(Box::new(body)) }
}

fn reject_meta<T>(tool: &str, reason: &str, schema: Option<&Value>, keyword: Option<&str>) -> Result<T, ProbeError> {
    Err(reject_meta_error(tool, reason, schema, keyword))
}

fn meta_validator(schema: &Value, tool: &str) -> Result<CompiledSchema, ProbeError> {
    let mut work = SchemaWork::default();
    let inspected = inspect_restricted_schema(schema, &mut |nodes, depth| {
        work.nodes = work.nodes.max(nodes);
        work.depth = work.depth.max(depth);
    });
    if let Err(issue) = inspected {
        return Err(reject_meta_error_work(
            tool,
            &issue.reason,
            Some(schema),
            issue.keyword.as_deref(),
            Some(issue.work),
        ));
    }
    let Some(object) = schema.as_object() else {
        return reject_meta(tool, "schema_not_object", Some(schema), None);
    };
    if object.get("type").and_then(Value::as_str) != Some("object") {
        return reject_meta(tool, "root_type", Some(schema), None);
    }
    if object.get("properties").and_then(Value::as_object).is_none() {
        return reject_meta(tool, "root_properties", Some(schema), None);
    }
    let work = SchemaWork { nodes: work.nodes.min(513), depth: work.depth.min(13) };
    match compile_compiled_schema(schema, work) {
        Ok(compiled) => Ok(compiled),
        Err(issue) => {
            Err(reject_meta_error_work(tool, &issue.reason, Some(schema), issue.keyword.as_deref(), Some(issue.work)))
        }
    }
}

/// `compileComposioWatchInputSchema`.
pub fn compile_composio_watch_input_schema(
    schema: &Value,
    rejected: Option<&mut dyn FnMut(ComposioWatchSchemaCompileFacts)>,
) -> Result<CompiledSchema, ProbeError> {
    match meta_validator(schema, SCHEMAS) {
        Ok(compiled) => Ok(compiled),
        Err(error) => {
            if let Some(rejected) = rejected
                && let Some(rejection) = &error.rejection
            {
                let work = rejection.work.unwrap_or_default();
                rejected(ComposioWatchSchemaCompileFacts {
                    reason: rejection.reason.clone(),
                    keyword: rejection.keyword.clone().unwrap_or_else(|| "other".to_owned()),
                    dialect: rejection.root.dialect.clone(),
                    work: CompileWorkFacts {
                        nodes: work.nodes.min(513),
                        depth: work.depth.min(13),
                        node_limit: 512,
                        depth_limit: 12,
                    },
                });
            }
            Err(error)
        }
    }
}

fn response_value_facts(value: Option<&Value>) -> ResponseValueFacts {
    match value {
        None => ResponseValueFacts { value_type: "missing".to_owned(), ..Default::default() },
        Some(Value::Null) => ResponseValueFacts { value_type: "null".to_owned(), ..Default::default() },
        Some(Value::Array(items)) => ResponseValueFacts {
            value_type: "array".to_owned(),
            count: Some((items.len() as i64).min(12_001)),
            ..Default::default()
        },
        Some(Value::Object(map)) => ResponseValueFacts {
            value_type: "object".to_owned(),
            count: Some((map.len() as i64).min(12_001)),
            ..Default::default()
        },
        Some(Value::String(text)) => ResponseValueFacts {
            value_type: "string".to_owned(),
            count: Some((text.utf16_len() as i64).min(MAX_REPLY_BYTES + 1)),
            ..Default::default()
        },
        Some(Value::Bool(flag)) => {
            ResponseValueFacts { value_type: "boolean".to_owned(), boolean: Some(*flag), ..Default::default() }
        }
        Some(Value::Number(number)) => ResponseValueFacts {
            value_type: "number".to_owned(),
            safe_integer: Some(number.is_finite() && number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0),
            ..Default::default()
        },
    }
}

fn facts_value(facts: &ResponseValueFacts) -> Value {
    let mut object = Object::new();
    object.insert("type", Value::from(facts.value_type.clone()));
    if let Some(count) = facts.count {
        object.insert("count", Value::from(count));
    }
    if let Some(boolean) = facts.boolean {
        object.insert("boolean", Value::Bool(boolean));
    }
    if let Some(safe) = facts.safe_integer {
        object.insert("safeInteger", Value::Bool(safe));
    }
    Value::Object(object)
}

fn response_fields_value(value: Option<&Value>, keys: &[&str]) -> Object {
    let source = value.and_then(Value::as_object);
    let mut out = Object::new();
    for key in keys {
        out.insert((*key).to_owned(), facts_value(&response_value_facts(source.and_then(|source| source.get(key)))));
    }
    out
}

fn account_shape_facts(value: Option<&Value>) -> ConnectionAccountFacts {
    let facts = response_value_facts(value);
    ConnectionAccountFacts { value_type: facts.value_type, count: facts.count }
}

fn account_id_format(value: Option<&Value>) -> String {
    match value {
        None => "missing".to_owned(),
        Some(Value::String(text)) if !text.has_lone_surrogates() => {
            let text = text.as_str();
            let ca_id = text
                .strip_prefix("ca_")
                .is_some_and(|rest| (8..=128).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_alphanumeric()));
            if ca_id {
                "ca_id".to_owned()
            } else {
                let uuid = text.len() == 36
                    && text.bytes().enumerate().all(|(index, byte)| {
                        if [8, 13, 18, 23].contains(&index) { byte == b'-' } else { byte.is_ascii_hexdigit() }
                    });
                if uuid { "uuid".to_owned() } else { "other".to_owned() }
            }
        }
        Some(_) => "other".to_owned(),
    }
}

fn definition_toolkit_classification(value: Option<&Value>, kind: &str) -> String {
    let expected = if kind == "email" { "gmail" } else { "googlecalendar" };
    match value.and_then(Value::as_str) {
        Some(value) if value == expected => "exact_known".to_owned(),
        Some(value)
            if !value.is_empty()
                && value.bytes().all(|byte| byte.is_ascii_alphabetic())
                && value.eq_ignore_ascii_case(expected) =>
        {
            "matching_known_case_variant".to_owned()
        }
        _ => "other".to_owned(),
    }
}

fn connection_metadata_shape(status: &Object, toolkit: &str) -> ConnectionMetadataShape {
    let first = status.get("accounts").and_then(Value::as_array).and_then(|accounts| accounts.first());
    let first_object = first.and_then(Value::as_object);
    let mut fields = Object::new();
    for field in ["id", "alias", "user_info", "status", "created_at", "is_default", "account_type"] {
        let shape = account_shape_facts(first_object.and_then(|first| first.get(field)));
        let mut shape_obj = Object::new();
        shape_obj.insert("type", Value::from(shape.value_type));
        if let Some(count) = shape.count {
            shape_obj.insert("count", Value::from(count));
        }
        fields.insert(field, Value::Object(shape_obj));
    }
    ConnectionMetadataShape {
        kind: match toolkit {
            "gmail" => "email",
            "googlecalendar" => "calendar",
            _ => "other",
        }
        .to_owned(),
        accounts: account_shape_facts(status.get("accounts")),
        account_selection: account_shape_facts(status.get("account_selection")),
        first_account: first.map(|first| ConnectionFirstAccount {
            value: account_shape_facts(Some(first)),
            status_is_active: first_object.and_then(|object| object.get("status")).and_then(Value::as_str)
                == Some("ACTIVE"),
            id_format: account_id_format(first_object.and_then(|object| object.get("id"))),
            fields: fields.clone(),
        }),
    }
}

fn response_envelope_facts(value: Option<&Value>) -> EnvelopeFacts {
    let source = value.and_then(Value::as_object);
    let first =
        source.and_then(|source| source.get("content")).and_then(Value::as_array).and_then(|content| content.first());
    let first_object = first.and_then(Value::as_object);
    let mut text_json = "absent".to_owned();
    if let Some(text) = first_object.and_then(|first| first.get("text")).and_then(Value::as_str) {
        // JSON.parse's result kind is all that is recorded.
        text_json = if aiden_json::parse(text).is_ok() { "valid".to_owned() } else { "invalid".to_owned() };
    }
    EnvelopeFacts {
        value: response_value_facts(value),
        fields: response_fields_value(value, &["isError", "content", "structuredContent"]),
        first_content: first.map(|first| FirstContentFacts {
            value: response_value_facts(Some(first)),
            type_is_text: first_object.and_then(|object| object.get("type")).and_then(Value::as_str) == Some("text"),
            text: response_value_facts(first_object.and_then(|object| object.get("text"))),
            text_json: text_json.clone(),
        }),
    }
}

struct Run<'a> {
    port: &'a dyn ComposioWatchProbePort,
    controller: AbortSignal,
    total_bytes: i64,
    inventory_pass: &'static str,
    inventory_reads: usize,
    present: InventorySeen,
    initial_complete: bool,
    refreshed_complete: bool,
    observed_executor_declarations: (bool, bool),
    observed_meta: HashMap<ComposioWatchProbeTool, ProbeMetaProof>,
    observed_meta_order: Vec<ComposioWatchProbeTool>,
    rejection_stage: &'static str,
    calls: ResponseCallsFacts,
    connection_metadata: Vec<ConnectionMetadataShape>,
    response_stage: &'static str,
    response_tool: ComposioWatchProbeTool,
    response_envelope: Option<Value>,
    response_action: Option<Value>,
    response_data: Option<Value>,
    response_entry: Option<Object>,
    response_rejection: Option<ComposioWatchProbeResponseRejection>,
    toolkit_classification: Option<String>,
}

impl Run<'_> {
    fn is_aborted(&self) -> bool {
        self.controller.is_aborted()
    }

    async fn current(&self) -> Result<(), ProbeError> {
        if self.is_aborted() {
            return Err(probe_error("cancelled"));
        }
        match self.port.assert_current(&self.controller).await {
            Ok(()) => {}
            Err(_) => {
                if self.is_aborted() {
                    return Err(probe_error("cancelled"));
                }
                return Err(probe_error("access_changed"));
            }
        }
        if self.is_aborted() {
            return Err(probe_error("cancelled"));
        }
        Ok(())
    }

    fn bounded(&mut self, value: &Value) -> Result<Value, ProbeError> {
        let copy = copy_bounded(value, BoundedBounds::new(12_000, 18, MAX_REPLY_BYTES))
            .ok_or_else(|| probe_error("limit_exceeded"))?;
        let bytes = json_bytes(&copy);
        self.total_bytes += bytes;
        if bytes > MAX_REPLY_BYTES || self.total_bytes > MAX_TOTAL_BYTES {
            return Err(probe_error("limit_exceeded"));
        }
        Ok(copy)
    }

    fn response_fail<T>(
        &mut self,
        code: &str,
        field: &str,
        reason: &str,
        value: Option<&Value>,
    ) -> Result<T, ProbeError> {
        let rejection = ComposioWatchProbeResponseRejection {
            stage: self.response_stage.to_owned(),
            tool: self.response_tool.as_str().to_owned(),
            field: field.to_owned(),
            reason: reason.to_owned(),
            calls: self.calls.clone(),
            inventory: ResponseInventoryFacts {
                initial_complete: self.initial_complete,
                refreshed_complete: self.refreshed_complete,
            },
            value: Some(response_value_facts(value)),
            toolkit_classification: self.toolkit_classification.clone(),
            envelope: self.response_envelope.as_ref().map(|value| response_envelope_facts(Some(value))),
            action: self.response_action.as_ref().map(action_facts),
            data: self.response_data.as_ref().map(data_facts),
            entry: self.response_entry.clone(),
        };
        self.response_rejection = Some(rejection);
        Err(probe_error(code))
    }

    async fn inventory(&mut self) -> Result<HashMap<String, Meta>, ProbeError> {
        self.inventory_pass = if self.inventory_reads == 0 { "initial_inventory" } else { "refreshed_inventory" };
        self.inventory_reads += 1;
        self.rejection_stage = self.inventory_pass;
        self.present = InventorySeen::default();
        let mut selected: HashMap<String, Meta> = HashMap::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut cursors: HashSet<String> = HashSet::new();
        let mut cursor: Option<String> = None;
        let mut tool_count = 0usize;
        for _page in 0..MAX_PAGES {
            self.current().await?;
            let raw = self
                .port
                .list_tools(cursor.as_deref(), &self.controller)
                .await
                .map_err(|_| probe_error("inspection_failed"))?;
            let page_value =
                obj([("tools", Value::Array(raw.tools)), ("nextCursor", raw.next_cursor.unwrap_or(Value::Null))]);
            let bounded = self.bounded(&page_value)?;
            self.current().await?;
            let response = record_owned(&bounded, "invalid_inventory")?;
            let Some(tools) = response.get("tools").and_then(Value::as_array) else {
                return Err(probe_error("invalid_inventory"));
            };
            tool_count += tools.len();
            if tool_count > MAX_TOOLS {
                return Err(probe_error("invalid_inventory"));
            }
            for entry in tools {
                let tool = record(entry, "invalid_inventory")?;
                let name = probe_text(tool.get("name"), 128)?;
                if !seen.insert(name.clone()) {
                    return Err(probe_error("invalid_inventory"));
                }
                let known_tool = match name.as_str() {
                    SEARCH => SEARCH,
                    SCHEMAS => SCHEMAS,
                    EXECUTE => EXECUTE,
                    _ => continue,
                };
                match name.as_str() {
                    SEARCH => self.present.search_seen = true,
                    SCHEMAS => self.present.schemas_seen = true,
                    _ => self.present.executor_seen = true,
                }
                let Some(input_schema) = tool.get("inputSchema").filter(|value| value.is_object()) else {
                    return Err(reject_meta_error(known_tool, "schema_not_object", tool.get("inputSchema"), None));
                };
                let annotations = match tool.get("annotations") {
                    None => Object::new(),
                    Some(value) => record(value, "invalid_inventory")?.clone(),
                };
                if let Some(hint) = annotations.get("readOnlyHint")
                    && !matches!(hint, Value::Bool(_))
                {
                    return Err(probe_error("invalid_inventory"));
                }
                let read_only_hint = annotations.get("readOnlyHint").and_then(Value::as_bool);
                if name != EXECUTE {
                    let tool_enum =
                        if name == SEARCH { ComposioWatchProbeTool::Search } else { ComposioWatchProbeTool::Schemas };
                    if !self.observed_meta.contains_key(&tool_enum) {
                        self.observed_meta_order.push(tool_enum);
                    }
                    self.observed_meta.insert(
                        tool_enum,
                        ProbeMetaProof {
                            tool: tool_enum.as_str().to_owned(),
                            schema_hash: hash_value(input_schema),
                            read_only_hint,
                        },
                    );
                    if annotations.get("readOnlyHint") == Some(&Value::Bool(false)) {
                        return reject_meta(known_tool, "read_only_false", Some(input_schema), None);
                    }
                    let validate = meta_validator(input_schema, known_tool)?;
                    selected.insert(
                        name.clone(),
                        Meta { schema: input_schema.clone(), validate: Some(validate), read_only_hint },
                    );
                } else {
                    selected
                        .insert(name.clone(), Meta { schema: input_schema.clone(), validate: None, read_only_hint });
                }
            }
            match response.get("nextCursor") {
                None | Some(Value::Null) => {}
                Some(Value::String(text)) if text.as_str().is_empty() => {}
                Some(next_cursor) => {
                    let cursor_text = probe_text(Some(next_cursor), 256)?;
                    if !cursors.insert(cursor_text.clone()) {
                        return Err(probe_error("invalid_inventory"));
                    }
                    cursor = Some(cursor_text);
                    continue;
                }
            }
            if self.inventory_pass == "initial_inventory" {
                self.initial_complete = true;
            } else {
                self.refreshed_complete = true;
            }
            let executor = selected.get(EXECUTE).map(|meta| meta.schema.clone());
            let executor_ref = executor.as_ref();
            let executor_item = property(Some(executor_ref.unwrap_or(&Value::Null)), "tools")
                .and_then(|tools| tools.get("items"))
                .cloned();
            let executor_has =
                property(executor_ref, "account").is_some() || property(executor_ref, "connected_account_id").is_some();
            let executor_item_has = property(executor_item.as_ref(), "account").is_some()
                || property(executor_item.as_ref(), "connected_account_id").is_some();
            self.observed_executor_declarations = (executor_has, executor_item_has);
            return Ok(selected);
        }
        Err(probe_error("invalid_inventory"))
    }

    async fn call(
        &mut self,
        name: ComposioWatchProbeTool,
        metadata: &HashMap<String, Meta>,
        build: impl FnOnce(&Value) -> Result<Value, ProbeError>,
    ) -> Result<Object, ProbeError> {
        let tool = name.as_str();
        let Some(meta) = metadata.get(tool) else {
            self.rejection_stage = self.inventory_pass;
            return Err(reject_meta_error(tool, "missing_tool", None, None));
        };
        let Some(validate) = &meta.validate else {
            self.rejection_stage = self.inventory_pass;
            return Err(reject_meta_error(tool, "missing_tool", Some(&meta.schema), None));
        };
        self.rejection_stage =
            if name == ComposioWatchProbeTool::Search { "search_arguments" } else { "schemas_arguments" };
        let args = build(&meta.schema)?;
        if let Some(error) = validate.first_error(&args) {
            let keyword = error.keyword.clone();
            return Err(reject_meta_error(tool, "argument_validation", Some(&meta.schema), Some(&keyword)));
        }
        self.current().await?;
        self.response_tool = name;
        self.response_stage =
            if name == ComposioWatchProbeTool::Search { "search_response" } else { "get_schemas_response" };
        self.response_envelope = None;
        self.response_action = None;
        self.response_data = None;
        self.response_entry = None;
        self.toolkit_classification = None;
        if name == ComposioWatchProbeTool::Search {
            self.calls.search_started = true;
        } else {
            self.calls.schemas_started = true;
        }
        let raw = match self.port.call(name, &args, &self.controller).await {
            Ok(value) => value,
            Err(_) => {
                if self.controller.is_aborted() {
                    return Err(probe_error("cancelled"));
                }
                return self.response_fail("inspection_failed", "response", "call_failed", None);
            }
        };
        if name == ComposioWatchProbeTool::Search {
            self.calls.search_returned = true;
        } else {
            self.calls.schemas_returned = true;
        }
        self.current().await?;
        let copy = match self.bounded(&raw) {
            Ok(copy) => copy,
            Err(error) if error.code == "limit_exceeded" => {
                return self.response_fail("limit_exceeded", "response", "limit", None);
            }
            Err(error) => return Err(error),
        };
        self.response_envelope = Some(copy.clone());
        let envelope = response_record(Some(&copy), "response", self)?;
        let mut complete = envelope;
        // MCP permits structured-only results with an explicitly empty content list.
        if complete.get("content").and_then(Value::as_array).is_some_and(Vec::is_empty)
            && complete.contains_key("structuredContent")
        {
            complete.remove("content");
        }
        let parsed = connector_watch_json(&Value::Object(complete)).ok();
        let Some(value) = parsed.as_ref().and_then(Value::as_object).cloned() else {
            return self.response_fail("tool_failed", "mcp_json", "mcp_json_rejected", parsed.as_ref());
        };
        self.response_action = parsed;
        if value.get("successful") != Some(&Value::Bool(true)) {
            return self.response_fail("tool_failed", "successful", "action_unsuccessful", value.get("successful"));
        }
        if value.get("error").is_some_and(|error| error != &Value::Null && error.as_str() != Some("")) {
            return self.response_fail("tool_failed", "error", "reported_error", value.get("error"));
        }
        response_complete(&value, self)?;
        self.response_data = value.get("data").cloned();
        let data = response_record(value.get("data"), "data", self)?;
        response_complete(&data, self)?;
        Ok(data)
    }

    fn set_entry(&mut self, value: Option<&Value>, keys: &[&str]) {
        self.response_entry = Some(response_fields_value(value, keys));
    }
}

fn action_facts(value: &Value) -> ActionFacts {
    let source = value.as_object();
    ActionFacts {
        successful: response_value_facts(source.and_then(|object| object.get("successful"))),
        success: response_value_facts(source.and_then(|object| object.get("success"))),
        error: response_value_facts(source.and_then(|object| object.get("error"))),
        data: response_value_facts(source.and_then(|object| object.get("data"))),
        result: response_value_facts(source.and_then(|object| object.get("result"))),
        response: response_value_facts(source.and_then(|object| object.get("response"))),
    }
}

fn data_facts(value: &Value) -> DataFacts {
    let source = value.as_object();
    DataFacts {
        results: response_value_facts(source.and_then(|object| object.get("results"))),
        tool_schemas: response_value_facts(source.and_then(|object| object.get("tool_schemas"))),
        toolkit_connection_statuses: response_value_facts(
            source.and_then(|object| object.get("toolkit_connection_statuses")),
        ),
        time_info: response_value_facts(source.and_then(|object| object.get("time_info"))),
        next_steps_guidance: response_value_facts(source.and_then(|object| object.get("next_steps_guidance"))),
        session: response_value_facts(source.and_then(|object| object.get("session"))),
        success: response_value_facts(source.and_then(|object| object.get("success"))),
        not_found: response_value_facts(source.and_then(|object| object.get("not_found"))),
    }
}

#[derive(Debug, Clone)]
struct Meta {
    schema: Value,
    validate: Option<CompiledSchema>,
    read_only_hint: Option<bool>,
}

fn probe_text(value: Option<&Value>, max: usize) -> Result<String, ProbeError> {
    let text = value.and_then(Value::as_js_string).filter(|text| usable_text(text, max));
    text.map(|text| text.as_str().to_owned()).ok_or_else(|| probe_error("invalid_response"))
}

fn usable_text(text: &JsString, max: usize) -> bool {
    !text.as_str().is_empty() && text.utf16_len() <= max && connector_text_is_well_formed(text)
}

/// JavaScript's truth of a field.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Number(number)) => *number != 0.0 && !number.is_nan(),
        Some(Value::String(text)) => !text.as_str().is_empty(),
        Some(_) => true,
    }
}

fn record<'a>(value: &'a Value, code: &str) -> Result<&'a Object, ProbeError> {
    value.as_object().ok_or_else(|| probe_error(code))
}

fn record_owned(value: &Value, code: &str) -> Result<Object, ProbeError> {
    value.as_object().cloned().ok_or_else(|| probe_error(code))
}

fn response_record(value: Option<&Value>, field: &str, run: &mut Run<'_>) -> Result<Object, ProbeError> {
    match value.and_then(Value::as_object) {
        Some(object) => Ok(object.clone()),
        None => run.response_fail("invalid_response", field, "expected_object", value),
    }
}

fn response_text(value: Option<&Value>, field: &str, max: usize, run: &mut Run<'_>) -> Result<String, ProbeError> {
    match value.and_then(Value::as_js_string) {
        None => run.response_fail("invalid_response", field, "expected_string", value),
        Some(text) if usable_text(text, max) => Ok(text.as_str().to_owned()),
        Some(_) => run.response_fail("invalid_response", field, "invalid_text", value),
    }
}

fn response_strings(
    value: Option<&Value>,
    field: &str,
    max: usize,
    run: &mut Run<'_>,
) -> Result<Vec<String>, ProbeError> {
    let Some(items) = value.and_then(Value::as_array) else {
        return run.response_fail("invalid_response", field, "expected_array", value);
    };
    if items.len() > max {
        return run.response_fail("invalid_response", field, "unexpected_count", value);
    }
    items.iter().map(|item| response_text(Some(item), field, 4_096, run)).collect()
}

fn response_complete(value: &Object, run: &mut Run<'_>) -> Result<(), ProbeError> {
    for key in [
        "nextCursor",
        "next_cursor",
        "nextPageToken",
        "next_page_token",
        "has_more",
        "hasMore",
        "truncated",
        "remote_file_info",
        "remoteFileInfo",
    ] {
        if let Some(value) = value.get(key)
            && value != &Value::Null
            && value != &Value::Bool(false)
            && value.as_str() != Some("")
        {
            run.response_fail("invalid_response", key, "incomplete", Some(value))?;
        }
    }
    Ok(())
}

fn result_ok(checked_at: i64, code: &str, proof: Option<ComposioWatchProbePrivateProof>) -> ComposioWatchProbeResult {
    let status = if code == "account_routing_unverified" {
        "inspected"
    } else if code == "cancelled" {
        "cancelled"
    } else {
        "unavailable"
    };
    ComposioWatchProbeResult {
        available: false,
        checked_at,
        status: status.to_owned(),
        code: code.to_owned(),
        private_proof: proof,
    }
}

async fn run(mut run: Run<'_>, kind: ComposioWatchProbeKind, checked_at: i64) -> ComposioWatchProbeResult {
    let result = run_inner(&mut run, kind).await;
    match result {
        Ok(proof) => result_ok(checked_at, "account_routing_unverified", Some(proof)),
        Err(error) => {
            let response_rejection = run.response_rejection.take();
            let proof = if error.rejection.is_some() || response_rejection.is_some() {
                let meta =
                    run.observed_meta_order.iter().filter_map(|tool| run.observed_meta.get(tool).cloned()).collect();
                let account_declarations = if response_rejection.is_some() {
                    AccountDeclarations {
                        executor: run.observed_executor_declarations.0,
                        executor_item: run.observed_executor_declarations.1,
                        upstream: false,
                    }
                } else {
                    AccountDeclarations { executor: false, executor_item: false, upstream: false }
                };
                let rejection = error.rejection.map(|body| ComposioWatchProbeRejection {
                    stage: run.rejection_stage.to_owned(),
                    tool: body.tool,
                    reason: body.reason,
                    schema_hash: body.schema_hash,
                    keyword: body.keyword,
                    inventory: run.present.clone(),
                    root: body.root,
                    compatibility: body.compatibility,
                });
                Some(ComposioWatchProbePrivateProof {
                    revision: "composio-watch-inspection-v1".to_owned(),
                    meta,
                    account_declarations,
                    candidates: Vec::new(),
                    active_connection_reported: ConnectionReported { email: false, calendar: false },
                    connection_metadata: if run.connection_metadata.is_empty() {
                        None
                    } else {
                        Some(run.connection_metadata.clone())
                    },
                    rejection,
                    response_rejection,
                })
            } else {
                None
            };
            let code =
                if error.code == "inspection_failed" && run.is_aborted() { "cancelled" } else { error.code.as_str() };
            result_ok(checked_at, code, proof)
        }
    }
}

async fn run_inner(
    run: &mut Run<'_>,
    kind: ComposioWatchProbeKind,
) -> Result<ComposioWatchProbePrivateProof, ProbeError> {
    let kinds: Vec<&str> = match kind {
        ComposioWatchProbeKind::Both => vec!["email", "calendar"],
        ComposioWatchProbeKind::Email => vec!["email"],
        ComposioWatchProbeKind::Calendar => vec!["calendar"],
    };
    let metadata = run.inventory().await?;
    if !metadata.contains_key(SEARCH) || !metadata.contains_key(SCHEMAS) {
        let tool = if !metadata.contains_key(SEARCH) { SEARCH } else { SCHEMAS };
        reject_meta(tool, "missing_tool", None, None)?;
    }
    let queries_request = kinds.clone();
    let search = run
        .call(ComposioWatchProbeTool::Search, &metadata, move |schema| {
            let queries = property(Some(schema), "queries");
            let item = queries.and_then(|queries| queries.get("items"));
            let first_query = if queries_request[0] == "email" { QUERY_EMAIL } else { QUERY_CALENDAR };
            if queries.and_then(|queries| queries.get("type")).and_then(Value::as_str) != Some("array")
                || !supports_string(item, "use_case", first_query)
                || property(Some(schema), "session").and_then(|session| session.get("type")).and_then(Value::as_str)
                    != Some("object")
                || property(property(Some(schema), "session"), "generate_id")
                    .and_then(|value| value.get("type"))
                    .and_then(Value::as_str)
                    != Some("boolean")
            {
                reject_meta(SEARCH, "argument_shape", Some(schema), None)?;
            }
            let queries = queries_request
                .iter()
                .map(|kind| {
                    let mut query = Object::new();
                    query.insert("use_case", Value::from(if *kind == "email" { QUERY_EMAIL } else { QUERY_CALENDAR }));
                    Value::Object(query)
                })
                .collect();
            let mut session = Object::new();
            session.insert("generate_id", Value::Bool(true));
            let mut args = Object::new();
            args.insert("queries", Value::Array(queries));
            args.insert("session", Value::Object(session));
            Ok(Value::Object(args))
        })
        .await?;
    let results_value = search.get("results").cloned();
    let Some(results) = results_value.as_ref().and_then(Value::as_array) else {
        return run.response_fail("invalid_response", "results", "expected_array", search.get("results"));
    };
    if results.len() != kinds.len() {
        run.response_fail("invalid_response", "results", "unexpected_count", search.get("results"))?;
    }
    if !truthy(search.get("tool_schemas")) {
        run.response_fail("invalid_response", "tool_schemas", "expected_object", search.get("tool_schemas"))?;
    }
    let statuses_value = search.get("toolkit_connection_statuses").cloned();
    let Some(statuses) = statuses_value.as_ref().and_then(Value::as_array) else {
        return run.response_fail(
            "invalid_response",
            "toolkit_connection_statuses",
            "expected_array",
            search.get("toolkit_connection_statuses"),
        );
    };
    if statuses.len() > 16 {
        run.response_fail(
            "invalid_response",
            "toolkit_connection_statuses",
            "unexpected_count",
            search.get("toolkit_connection_statuses"),
        )?;
    }
    if !truthy(search.get("time_info")) {
        run.response_fail("invalid_response", "time_info", "expected_object", search.get("time_info"))?;
    }
    if search.get("next_steps_guidance").is_none_or(|value| !value.is_array()) {
        run.response_fail(
            "invalid_response",
            "next_steps_guidance",
            "expected_array",
            search.get("next_steps_guidance"),
        )?;
    }
    let search_schemas = response_record(search.get("tool_schemas"), "tool_schemas", run)?;
    if search_schemas.len() > 64 {
        run.response_fail("limit_exceeded", "tool_schemas", "limit", search.get("tool_schemas"))?;
    }
    run.set_entry(search.get("session"), &["id", "generate_id", "instructions"]);
    let session = response_record(search.get("session"), "session", run)?;
    let session_id = response_text(session.get("id"), "session.id", 256, run)?;
    if !matches!(session.get("generate_id"), Some(Value::Bool(_))) {
        run.response_fail("invalid_response", "session.generate_id", "expected_boolean", session.get("generate_id"))?;
    }
    if !matches!(session.get("instructions"), Some(Value::String(_))) {
        run.response_fail("invalid_response", "session.instructions", "expected_string", session.get("instructions"))?;
    }
    run.set_entry(search.get("time_info"), &["current_time_utc", "current_time_utc_epoch_seconds", "message"]);
    let time = response_record(search.get("time_info"), "time_info", run)?;
    if !matches!(time.get("current_time_utc"), Some(Value::String(_))) {
        run.response_fail(
            "invalid_response",
            "time_info.current_time_utc",
            "expected_string",
            time.get("current_time_utc"),
        )?;
    }
    if time.get("current_time_utc_epoch_seconds").and_then(Value::as_i64).is_none() {
        run.response_fail(
            "invalid_response",
            "time_info.current_time_utc_epoch_seconds",
            "expected_integer",
            time.get("current_time_utc_epoch_seconds"),
        )?;
    }
    if !matches!(time.get("message"), Some(Value::String(_))) {
        run.response_fail("invalid_response", "time_info.message", "expected_string", time.get("message"))?;
    }
    run.response_entry = None;
    response_strings(search.get("next_steps_guidance"), "next_steps_guidance", 32, run)?;
    let mut requested: Vec<(String, &str)> = Vec::new();
    let mut requested_names: HashSet<String> = HashSet::new();
    run.response_stage = "results";
    for (index, kind) in kinds.iter().enumerate() {
        let result_value = results.get(index);
        run.set_entry(
            result_value,
            &[
                "index",
                "use_case",
                "toolkits",
                "reasoning",
                "task_difficulty",
                "error",
                "primary_tool_slugs",
                "related_tool_slugs",
            ],
        );
        let entry = response_record(result_value, "result", run)?;
        if entry.get("index").and_then(Value::as_i64) != Some(index as i64 + 1) {
            run.response_fail("invalid_response", "result.index", "unexpected_value", entry.get("index"))?;
        }
        if !matches!(entry.get("use_case"), Some(Value::String(_))) {
            run.response_fail("invalid_response", "result.use_case", "expected_string", entry.get("use_case"))?;
        }
        if !matches!(entry.get("toolkits"), Some(Value::Array(_))) {
            run.response_fail("invalid_response", "result.toolkits", "expected_array", entry.get("toolkits"))?;
        }
        for (field, diagnostic_field) in
            [("reasoning", "result.reasoning"), ("task_difficulty", "result.task_difficulty")]
        {
            if let Some(value) = entry.get(field) {
                if !matches!(value, Value::String(_)) {
                    run.response_fail("invalid_response", diagnostic_field, "expected_string", Some(value))?;
                }
                if let Some(text) = value.as_js_string()
                    && (text.utf16_len() > 4_096 || !connector_text_is_well_formed(text))
                {
                    run.response_fail("invalid_response", diagnostic_field, "invalid_text", Some(value))?;
                }
            }
        }
        if entry.get("error").is_some_and(|error| error != &Value::Null && error.as_str() != Some("")) {
            let value = entry.get("error").cloned();
            run.response_fail("invalid_response", "result.error", "reported_error", value.as_ref())?;
        }
        response_strings(entry.get("toolkits"), "result.toolkits", 16, run)?;
        let mut returned = response_strings(entry.get("primary_tool_slugs"), "result.primary_tool_slugs", 32, run)?;
        returned.extend(response_strings(entry.get("related_tool_slugs"), "result.related_tool_slugs", 32, run)?);
        let candidates = if *kind == "email" { &CANDIDATES_EMAIL[..] } else { &CANDIDATES_CALENDAR[..] };
        for slug in candidates {
            if returned.iter().any(|returned| returned == slug) {
                if !search_schemas.contains_key(slug) {
                    run.response_fail("invalid_response", "tool_schemas", "missing_definition", None)?;
                }
                if requested_names.insert((*slug).to_owned()) {
                    requested.push(((*slug).to_owned(), *kind));
                }
            }
        }
    }
    run.response_entry = None;
    if requested.is_empty() {
        run.response_fail("no_matching_tools", "result.primary_tool_slugs", "no_matching_candidate", None)?;
    }
    let mut active_connection_reported = ConnectionReported { email: false, calendar: false };
    let mut toolkit_seen: HashSet<String> = HashSet::new();
    run.response_stage = "connections";
    for entry in statuses {
        run.set_entry(
            Some(entry),
            &["toolkit", "has_active_connection", "connection_details", "description", "status_message"],
        );
        let status = response_record(Some(entry), "connection", run)?;
        let toolkit = response_text(status.get("toolkit"), "connection.toolkit", 100, run)?;
        let shape = connection_metadata_shape(&status, &toolkit);
        run.connection_metadata.push(shape);
        if !toolkit_seen.insert(toolkit.clone()) {
            run.response_fail("invalid_response", "connection.toolkit", "duplicate", None)?;
        }
        if !matches!(status.get("has_active_connection"), Some(Value::Bool(_))) {
            run.response_fail(
                "invalid_response",
                "connection.has_active_connection",
                "expected_boolean",
                status.get("has_active_connection"),
            )?;
        }
        if !matches!(status.get("description"), Some(Value::String(_))) {
            run.response_fail(
                "invalid_response",
                "connection.description",
                "expected_string",
                status.get("description"),
            )?;
        }
        if !matches!(status.get("status_message"), Some(Value::String(_))) {
            run.response_fail(
                "invalid_response",
                "connection.status_message",
                "expected_string",
                status.get("status_message"),
            )?;
        }
        if let Some(details) = status.get("connection_details") {
            let details_record = response_record(Some(details), "connection.connection_details", run)?;
            response_complete(&details_record, run)?;
        }
        let active = status.get("has_active_connection") == Some(&Value::Bool(true));
        if toolkit == "gmail" {
            active_connection_reported.email = active;
        }
        if toolkit == "googlecalendar" {
            active_connection_reported.calendar = active;
        }
    }
    let fresh = run.inventory().await?;
    let requested_for_schemas = requested.clone();
    let schemas = run
        .call(ComposioWatchProbeTool::Schemas, &fresh, move |schema| {
            let slugs = property(Some(schema), "tool_slugs");
            if slugs.and_then(|slugs| slugs.get("type")).and_then(Value::as_str) != Some("array")
                || slugs
                    .and_then(|slugs| slugs.get("items"))
                    .and_then(|items| items.get("type"))
                    .and_then(Value::as_str)
                    != Some("string")
            {
                reject_meta(SCHEMAS, "argument_shape", Some(schema), None)?;
            }
            let mut args = Object::new();
            args.insert(
                "tool_slugs",
                Value::Array(requested_for_schemas.iter().map(|(slug, _)| Value::from(slug.clone())).collect()),
            );
            let include = property(Some(schema), "include");
            if include.and_then(|include| include.get("type")).and_then(Value::as_str) == Some("array") {
                let items = include.and_then(|include| include.get("items"));
                let wrapper = obj([("properties", obj([("item", items.cloned().unwrap_or(Value::Null))]))]);
                if supports_string(Some(&wrapper), "item", "input_schema")
                    && supports_string(Some(&wrapper), "item", "output_schema")
                {
                    args.insert(
                        "include",
                        Value::Array(vec![Value::from("input_schema"), Value::from("output_schema")]),
                    );
                }
            }
            if property(Some(schema), "session_id").is_some() {
                if !supports_string(Some(schema), "session_id", &session_id) {
                    reject_meta(SCHEMAS, "argument_shape", Some(schema), None)?;
                }
                args.insert("session_id", Value::from(session_id.clone()));
            }
            Ok(Value::Object(args))
        })
        .await?;
    run.response_stage = "schemas";
    if schemas.get("success") != Some(&Value::Bool(true)) {
        run.response_fail("schemas_incomplete", "success", "unexpected_value", schemas.get("success"))?;
    }
    if let Some(not_found) = schemas.get("not_found") {
        let strings = response_strings(Some(not_found), "not_found", 32, run)?;
        if !strings.is_empty() {
            let not_found_value = not_found.clone();
            run.response_fail("schemas_incomplete", "not_found", "missing_definition", Some(&not_found_value))?;
        }
    }
    let definitions = response_record(schemas.get("tool_schemas"), "tool_schemas", run)?;
    if definitions.len() != requested.len() {
        run.response_fail("schemas_incomplete", "tool_schemas", "unexpected_count", schemas.get("tool_schemas"))?;
    }
    if definitions.keys().any(|slug| !requested_names.contains(slug)) {
        run.response_fail("schemas_incomplete", "tool_schemas", "unexpected_definition", schemas.get("tool_schemas"))?;
    }
    let mut candidates: Vec<ProbeCandidate> = Vec::new();
    for (slug, kind) in &requested {
        run.toolkit_classification = None;
        let definition_value = definitions.get(slug);
        run.set_entry(
            definition_value,
            &["tool_slug", "toolkit", "hasFullSchema", "schemaRef", "input_schema", "output_schema"],
        );
        let definition = response_record(definition_value, "definition", run)?;
        if definition.get("tool_slug").and_then(Value::as_str) != Some(slug.as_str()) {
            let value = definition.get("tool_slug").cloned();
            run.response_fail("schemas_incomplete", "definition.tool_slug", "unexpected_value", value.as_ref())?;
        }
        let classification = definition_toolkit_classification(definition.get("toolkit"), kind);
        run.toolkit_classification = Some(classification.clone());
        if classification == "other" {
            let value = definition.get("toolkit").cloned();
            run.response_fail("schemas_incomplete", "definition.toolkit", "unexpected_value", value.as_ref())?;
        }
        if definition.get("hasFullSchema") == Some(&Value::Bool(false)) {
            run.response_fail(
                "schemas_incomplete",
                "definition.hasFullSchema",
                "incomplete",
                definition.get("hasFullSchema"),
            )?;
        }
        if definition.get("schemaRef").is_some() {
            run.response_fail("schemas_incomplete", "definition.schemaRef", "incomplete", definition.get("schemaRef"))?;
        }
        let input = response_record(definition.get("input_schema"), "input_schema", run)?;
        run.set_entry(Some(&Value::Object(input.clone())), &["type", "properties"]);
        if input.get("type").and_then(Value::as_str) != Some("object") {
            run.response_fail("invalid_response", "input_schema.type", "unexpected_value", input.get("type"))?;
        }
        if input.get("properties").is_none_or(|properties| !properties.is_object()) {
            run.response_fail(
                "invalid_response",
                "input_schema.properties",
                "expected_object",
                input.get("properties"),
            )?;
        }
        let properties = response_record(input.get("properties"), "input_schema.properties", run)?;
        let output = match definition.get("output_schema") {
            None => None,
            Some(value) => Some(response_record(Some(value), "output_schema", run)?),
        };
        let mut fields: Vec<String> =
            properties.keys().filter(|key| FIELD_NAMES.contains(&key.as_str())).cloned().collect();
        fields.sort();
        let input_fields = fields;
        candidates.push(ProbeCandidate {
            kind: (*kind).to_owned(),
            slug: slug.clone(),
            input_schema_hash: hash_value(&Value::Object(input.clone())),
            output_schema_hash: output.as_ref().map(|value| hash_value(&Value::Object(value.clone()))),
            toolkit_classification: Some(classification),
            input_fields,
        });
    }
    let executor = fresh.get(EXECUTE).map(|meta| meta.schema.clone());
    let executor_item = property(executor.as_ref(), "tools").and_then(|tools| tools.get("items"));
    let proof = ComposioWatchProbePrivateProof {
        revision: "composio-watch-inspection-v1".to_owned(),
        meta: [SEARCH, SCHEMAS]
            .into_iter()
            .filter_map(|tool_name| {
                let meta = if tool_name == SEARCH { &metadata } else { &fresh }.get(tool_name)?;
                Some(ProbeMetaProof {
                    tool: tool_name.to_owned(),
                    schema_hash: hash_value(&meta.schema),
                    read_only_hint: meta.read_only_hint,
                })
            })
            .collect(),
        account_declarations: AccountDeclarations {
            executor: property(executor.as_ref(), "account").is_some()
                || property(executor.as_ref(), "connected_account_id").is_some(),
            executor_item: property(executor_item, "account").is_some()
                || property(executor_item, "connected_account_id").is_some(),
            upstream: candidates.iter().any(|entry| {
                entry.input_fields.iter().any(|field| field == "account" || field == "connected_account_id")
            }),
        },
        candidates,
        active_connection_reported,
        connection_metadata: Some(run.connection_metadata.clone()),
        rejection: None,
        response_rejection: None,
    };
    run.current().await?;
    Ok(proof)
}

/// Options for [`inspect_composio_watch_schemas`].
pub struct InspectComposioWatchOptions {
    pub kind: ComposioWatchProbeKind,
    pub signal: Option<AbortSignal>,
    pub timeout_ms: Option<u64>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

/// `inspectComposioWatchSchemas`.
pub async fn inspect_composio_watch_schemas(
    port: &dyn ComposioWatchProbePort,
    options: InspectComposioWatchOptions,
) -> ComposioWatchProbeResult {
    let checked_at = options.now.as_ref().map(|now| now()).unwrap_or_else(now_ms);
    if !port.foreground() {
        return result_ok(checked_at, "foreground_required", None);
    }
    let timeout_ms = options.timeout_ms.unwrap_or(TIMEOUT_MS);
    if timeout_ms == 0 || timeout_ms > TIMEOUT_MS {
        return result_ok(checked_at, "unsupported_request", None);
    }
    let finished = AbortSignal::new();
    let controller = AbortSignal::any(&[options.signal.unwrap_or_default(), finished.clone()]);
    let run_state = Run {
        port,
        controller: controller.clone(),
        total_bytes: 0,
        inventory_pass: "initial_inventory",
        inventory_reads: 0,
        present: InventorySeen::default(),
        initial_complete: false,
        refreshed_complete: false,
        observed_executor_declarations: (false, false),
        observed_meta: HashMap::new(),
        observed_meta_order: Vec::new(),
        rejection_stage: "initial_inventory",
        calls: ResponseCallsFacts {
            search_started: false,
            search_returned: false,
            schemas_started: false,
            schemas_returned: false,
        },
        connection_metadata: Vec::new(),
        response_stage: "search_response",
        response_tool: ComposioWatchProbeTool::Search,
        response_envelope: None,
        response_action: None,
        response_data: None,
        response_entry: None,
        response_rejection: None,
        toolkit_classification: None,
    };
    tokio::select! {
        biased;
        _ = controller.cancelled() => result_ok(checked_at, "cancelled", None),
        () = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
            finished.abort("Composio watch inspection could not be completed.");
            result_ok(checked_at, "timed_out", None)
        }
        result = run(run_state, options.kind, checked_at) => result,
    }
}
