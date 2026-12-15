//! Private Calendar failure facts (`main/services/bot-routine-events/composio-calendar-call-diagnostics.ts`).

use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use aiden_json::Value;
use aiden_mcp::rpc::{McpError, McpErrorKind};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::composio_calendar_contract::ComposioCalendarContractError;
use crate::util::{BoundedBounds, copy_bounded, json_bytes, utf16_len};

/// The error kinds the Calendar reader classifies. A small transport-facing error type keeps the
/// real classification (JSON-RPC, auth, timeout, cancellation, syntax) without exposing payloads.
#[derive(Debug, Clone, PartialEq)]
pub enum CalendarCallErrorKind {
    Mcp { code: i64, message: String, data_present: bool },
    McpInvalid,
    Contract(ComposioCalendarContractError),
    AuthRequired { message: String },
    SessionExpired { message: String },
    Http { message: String },
    Timeout { message: String },
    Closed { message: String },
    Abort { message: String, name: String },
    Syntax { message: String },
    Error { message: String },
    Other,
}

/// A Calendar read error that can carry recorded failure facts (the TS WeakMap over errors).
#[derive(Debug, Clone)]
pub struct CalendarCallError {
    pub kind: CalendarCallErrorKind,
    facts: Arc<Mutex<Option<ComposioCalendarReadFailure>>>,
}

impl PartialEq for CalendarCallError {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

impl Eq for CalendarCallError {}

impl std::fmt::Display for CalendarCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            CalendarCallErrorKind::Mcp { message, .. }
            | CalendarCallErrorKind::AuthRequired { message }
            | CalendarCallErrorKind::SessionExpired { message }
            | CalendarCallErrorKind::Http { message }
            | CalendarCallErrorKind::Timeout { message }
            | CalendarCallErrorKind::Closed { message }
            | CalendarCallErrorKind::Syntax { message }
            | CalendarCallErrorKind::Error { message } => f.write_str(message),
            CalendarCallErrorKind::McpInvalid => f.write_str("MCP error"),
            CalendarCallErrorKind::Contract(err) => err.fmt(f),
            CalendarCallErrorKind::Abort { message, .. } => f.write_str(message),
            CalendarCallErrorKind::Other => f.write_str("Calendar read failed."),
        }
    }
}

impl std::error::Error for CalendarCallError {}

impl CalendarCallError {
    fn new(kind: CalendarCallErrorKind) -> Self {
        Self { kind, facts: Arc::new(Mutex::new(None)) }
    }

    /// A JSON-RPC protocol error.
    pub fn mcp(code: i64, message: impl Into<String>) -> Self {
        Self::new(CalendarCallErrorKind::Mcp { code, message: message.into(), data_present: false })
    }

    /// A JSON-RPC protocol error with error data attached.
    pub fn mcp_with_data(code: i64, message: impl Into<String>) -> Self {
        Self::new(CalendarCallErrorKind::Mcp { code, message: message.into(), data_present: true })
    }

    /// A JSON-RPC protocol error whose code/message fields are missing or non-plain-data.
    pub fn mcp_invalid() -> Self {
        Self::new(CalendarCallErrorKind::McpInvalid)
    }

    /// A contract validation error thrown by the host read port.
    pub fn contract(error: ComposioCalendarContractError) -> Self {
        Self::new(CalendarCallErrorKind::Contract(error))
    }

    pub fn auth_required(message: impl Into<String>) -> Self {
        Self::new(CalendarCallErrorKind::AuthRequired { message: message.into() })
    }

    pub fn session_expired(message: impl Into<String>) -> Self {
        Self::new(CalendarCallErrorKind::SessionExpired { message: message.into() })
    }

    pub fn http(message: impl Into<String>) -> Self {
        Self::new(CalendarCallErrorKind::Http { message: message.into() })
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(CalendarCallErrorKind::Timeout { message: message.into() })
    }

    pub fn closed(message: impl Into<String>) -> Self {
        Self::new(CalendarCallErrorKind::Closed { message: message.into() })
    }

    pub fn abort(message: impl Into<String>, name: &str) -> Self {
        Self::new(CalendarCallErrorKind::Abort { message: message.into(), name: name.to_owned() })
    }

    pub fn syntax(message: impl Into<String>) -> Self {
        Self::new(CalendarCallErrorKind::Syntax { message: message.into() })
    }

    pub fn plain(message: impl Into<String>) -> Self {
        Self::new(CalendarCallErrorKind::Error { message: message.into() })
    }

    pub fn other() -> Self {
        Self::new(CalendarCallErrorKind::Other)
    }

    /// The error's message, when it has one that can be read.
    pub fn message(&self) -> Option<String> {
        match &self.kind {
            CalendarCallErrorKind::McpInvalid | CalendarCallErrorKind::Other => None,
            _ => Some(self.to_string()),
        }
    }

    pub fn same_identity(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.facts, &other.facts)
    }
}

impl From<McpError> for CalendarCallError {
    /// The client's error class. `McpError` does not keep a JSON-RPC error's `data`, so its presence
    /// is reported as unseen.
    fn from(error: McpError) -> Self {
        let message = error.message();
        match error.kind() {
            McpErrorKind::Protocol { code } => Self::mcp(*code, message),
            McpErrorKind::AuthRequired => Self::auth_required(message),
            McpErrorKind::SessionExpired => Self::session_expired(message),
            McpErrorKind::Http => Self::http(message),
            McpErrorKind::Timeout => Self::timeout(message),
            McpErrorKind::Closed => Self::closed(message),
            McpErrorKind::Cancelled => Self::abort(message, "AbortError"),
            _ => Self::plain(message),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallErrorFacts {
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc_error_data_present: Option<bool>,
    pub text_category: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirstContentReplyFacts {
    pub value: String,
    pub type_is_text: bool,
    pub text: String,
    pub text_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyActionFacts {
    pub successful: String,
    pub error: String,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyDataFacts {
    pub results: String,
    pub total_count: String,
    pub success_count: String,
    pub error_count: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyFirstResultFacts {
    pub value: String,
    pub tool_slug: String,
    pub index: String,
    pub error: String,
    pub response: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyFacts {
    pub bounded: bool,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_content: Option<FirstContentReplyFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ReplyActionFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<ReplyDataFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_result: Option<ReplyFirstResultFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_text_category: Option<String>,
}

/// `ComposioCalendarReadFailure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarReadFailure {
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<String>,
    pub error: CallErrorFacts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<ReplyFacts>,
}

const BOUNDS: BoundedBounds = BoundedBounds::new(12_000, 18, 256 * 1024);

fn value_type(value: Option<&Value>) -> String {
    match value {
        None => "missing",
        Some(Value::Null) => "null",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
        Some(Value::String(_)) => "string",
        Some(Value::Number(_)) => "number",
        Some(Value::Bool(_)) => "boolean",
    }
    .to_owned()
}

fn bounded(value: &Value) -> Option<Value> {
    let copy = copy_bounded(value, BOUNDS)?;
    if json_bytes(&copy) > BOUNDS.max_size {
        return None;
    }
    Some(copy)
}

/// A JavaScript `/iu` pattern: `\b` sees ASCII words and `.` stops at JavaScript's line ends.
pub(crate) fn js_text_pattern(pattern: &str) -> Regex {
    let pattern = pattern.replace(r"\b", r"(?-u:\b)").replace('.', r"[^\n\r\u{2028}\u{2029}]");
    #[allow(clippy::expect_used, reason = "every pattern is a constant of this crate")]
    Regex::new(&format!("(?i){pattern}")).expect("a valid text pattern")
}

static ACCOUNT_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    js_text_pattern(
        r"\baccount\b.{0,80}(?:not found|does not exist)|\bunknown\b.{0,40}\baccount\b|\bno\b.{0,80}\baccount\b.{0,40}\bfound\b|\bno active connection\b",
    )
});
static ACCESS_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    js_text_pattern(r"\bauth(?:entication|orization)?\b|\bunauthorized\b|\bforbidden\b|\bpermission\b")
});
static ARGUMENT_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    js_text_pattern(
        r"invalid (?:params|parameters|arguments)|(?:missing|required|unexpected).{0,40}(?:argument|parameter|field)|validation",
    )
});

fn error_text_category(value: Option<&str>) -> String {
    let Some(value) = value else { return "missing".to_owned() };
    let text = value.replace('_', " ");
    let category = if utf16_len(value) > 4_096 {
        "other"
    } else if ACCOUNT_TEXT.is_match(&text) {
        "account_not_found"
    } else if ACCESS_TEXT.is_match(&text) {
        "auth_or_permission"
    } else if ARGUMENT_TEXT.is_match(&text) {
        "invalid_arguments"
    } else {
        "other"
    };
    category.to_owned()
}

fn field_type(value: Option<&Value>, key: &str) -> String {
    value
        .and_then(Value::as_object)
        .and_then(|object| object.get(key))
        .map(|value| value_type(Some(value)))
        .unwrap_or_else(|| "missing".to_owned())
}

fn reply_facts(value: Option<&Value>) -> ReplyFacts {
    let Some(copy) = value.and_then(bounded) else {
        return ReplyFacts { bounded: false, value: value_type(value), ..ReplyFacts::default() };
    };
    let mut facts = ReplyFacts { bounded: true, value: value_type(Some(&copy)), ..ReplyFacts::default() };
    let Some(object) = copy.as_object() else { return facts };
    facts.is_error = Some(match object.get("isError") {
        None => "missing".to_owned(),
        Some(Value::Bool(true)) => "true".to_owned(),
        Some(Value::Bool(false)) => "false".to_owned(),
        Some(_) => "other".to_owned(),
    });
    facts.content = Some(value_type(object.get("content")));
    facts.structured_content = Some(value_type(object.get("structuredContent")));
    let mut parsed: Option<Value> = None;
    if let Some(content) = object.get("content").and_then(Value::as_array) {
        facts.content_count = Some(content.len().min(65));
        if let Some(first) = content.first() {
            let mut text_json = "missing".to_owned();
            if let Some(text) = first.as_object().and_then(|first| first.get("text")).and_then(Value::as_str) {
                if let Ok(value) = aiden_json::parse(text) {
                    if let Some(copy) = bounded(&value) {
                        parsed = Some(copy);
                        text_json = "valid".to_owned();
                    } else {
                        text_json = "excessive".to_owned();
                    }
                } else {
                    text_json = "invalid".to_owned();
                }
            }
            facts.first_content = Some(FirstContentReplyFacts {
                value: value_type(Some(first)),
                type_is_text: first.as_object().and_then(|first| first.get("type")).and_then(Value::as_str)
                    == Some("text"),
                text: field_type(Some(first), "text"),
                text_json,
            });
        }
    }
    let action: Option<&Value> = if object.contains_key("structuredContent") {
        facts.action_source = Some("structured".to_owned());
        object.get("structuredContent")
    } else if let Some(parsed) = &parsed {
        facts.action_source = Some("text_json".to_owned());
        Some(parsed)
    } else {
        facts.action_source = Some("direct".to_owned());
        Some(&copy)
    };
    facts.action = Some(ReplyActionFacts {
        successful: field_type(action, "successful"),
        error: field_type(action, "error"),
        data: field_type(action, "data"),
    });
    let data = action.and_then(Value::as_object).and_then(|action| action.get("data"));
    facts.data = Some(ReplyDataFacts {
        results: field_type(data, "results"),
        total_count: field_type(data, "total_count"),
        success_count: field_type(data, "success_count"),
        error_count: field_type(data, "error_count"),
    });
    let first = data
        .and_then(Value::as_object)
        .and_then(|data| data.get("results"))
        .and_then(Value::as_array)
        .and_then(|results| results.first());
    facts.first_result = Some(ReplyFirstResultFacts {
        value: value_type(first),
        tool_slug: field_type(first, "tool_slug"),
        index: field_type(first, "index"),
        error: field_type(first, "error"),
        response: field_type(first, "response"),
    });
    let first_content_text = object
        .get("content")
        .and_then(Value::as_array)
        .and_then(|content| content.first())
        .and_then(Value::as_object)
        .and_then(|first| first.get("text"));
    let error_text = first
        .and_then(Value::as_object)
        .and_then(|first| first.get("error"))
        .filter(|error| error.as_str().is_some())
        .or_else(|| {
            action
                .and_then(Value::as_object)
                .and_then(|action| action.get("error"))
                .filter(|error| error.as_str().is_some())
        })
        .or(first_content_text);
    facts.error_text_category = Some(error_text_category(error_text.and_then(Value::as_str)));
    facts
}

fn rpc_code(code: i64) -> &'static str {
    match code {
        -32700 => "parse_error",
        -32600 => "invalid_request",
        -32601 => "method_not_found",
        -32602 => "invalid_params",
        -32603 => "internal_error",
        -32099..=-32000 => "server_error",
        -9_007_199_254_740_991..=9_007_199_254_740_991 => "other_integer",
        _ => "missing_or_invalid",
    }
}

fn error_facts(error: &CalendarCallError) -> CallErrorFacts {
    let (category, rpc) = match &error.kind {
        CalendarCallErrorKind::Mcp { code, data_present, .. } => ("rpc", Some((rpc_code(*code), *data_present))),
        CalendarCallErrorKind::McpInvalid => ("rpc", Some(("missing_or_invalid", false))),
        CalendarCallErrorKind::AuthRequired { .. } => ("auth", None),
        CalendarCallErrorKind::SessionExpired { .. } => ("session", None),
        CalendarCallErrorKind::Http { .. } => ("http", None),
        CalendarCallErrorKind::Timeout { .. } => ("timeout", None),
        CalendarCallErrorKind::Closed { .. } => ("closed", None),
        CalendarCallErrorKind::Abort { .. } => ("abort", None),
        CalendarCallErrorKind::Syntax { .. } => ("syntax", None),
        CalendarCallErrorKind::Contract(_) | CalendarCallErrorKind::Error { .. } => ("error", None),
        CalendarCallErrorKind::Other => ("other", None),
    };
    CallErrorFacts {
        category: category.to_owned(),
        rpc_code: rpc.map(|(code, _)| code.to_owned()),
        rpc_error_data_present: rpc.map(|(_, data)| data),
        text_category: error_text_category(error.message().as_deref()),
    }
}

fn project(
    error: &CalendarCallError,
    stage: &str,
    reply: Option<&Value>,
    validation: Option<&str>,
) -> ComposioCalendarReadFailure {
    let keep_reply = reply.is_some() || stage == "reply" || stage == "validation";
    ComposioCalendarReadFailure {
        stage: stage.to_owned(),
        validation: validation.map(str::to_owned),
        error: error_facts(error),
        reply: if keep_reply { Some(reply_facts(reply)) } else { None },
    }
}

/// `composioCalendarReadFailure`.
pub fn composio_calendar_read_failure(
    error: &CalendarCallError,
    stage: &str,
    reply: Option<&Value>,
    validation: Option<&str>,
) -> ComposioCalendarReadFailure {
    if let Some(previous) = error.facts.lock().unwrap_or_else(PoisonError::into_inner).clone() {
        return previous;
    }
    project(error, stage, reply, validation)
}

/// `recordComposioCalendarReadFailure`: preserve the exact error identity and facts.
pub fn record_composio_calendar_read_failure(
    error: &CalendarCallError,
    stage: &str,
    reply: Option<&Value>,
    validation: Option<&str>,
) -> CalendarCallError {
    let facts = project(error, stage, reply, validation);
    *error.facts.lock().unwrap_or_else(PoisonError::into_inner) = Some(facts);
    error.clone()
}
