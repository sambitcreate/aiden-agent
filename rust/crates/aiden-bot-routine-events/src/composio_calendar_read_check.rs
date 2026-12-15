//! Explicit foreground acceptance check (`main/services/bot-routine-events/composio-calendar-read-check.ts`).

use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_core::Clock;
use aiden_json::{Object, Value};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::composio_calendar_call_diagnostics::{
    CalendarCallError, CalendarCallErrorKind, ComposioCalendarReadFailure, composio_calendar_read_failure,
    js_text_pattern,
};
use crate::composio_calendar_contract::{
    ComposioCalendarContractError, VerifiedCalendarContract, build_calendar_schemas_request,
    build_calendar_search_request, calendar_contract_action, calendar_contract_executor_action,
    calendar_contract_object, verify_calendar_contract,
};
use crate::connector_types::ComposioCalendarContract;
use crate::connector_watch_composio::{
    ComposioCalendarCondition, ComposioCalendarDiscoveryPort, ComposioCalendarRead, ComposioCalendarReadPort,
    discover_composio_calendar_sources, normalize_composio_calendar_event_get, parse_composio_calendar_accounts,
    read_composio_calendar_watch,
};
use crate::runtime_scope::CheckFn;
use crate::util::{AbortSignal, BoundedBounds, BoxFuture, copy_bounded, json_bytes, safe_nonneg_int, utf16_len};

/// `COMPOSIO_CALENDAR_READ_CHECK_CODES`.
pub const COMPOSIO_CALENDAR_READ_CHECK_CODES: [&str; 13] = [
    "verified",
    "get_proof_incomplete",
    "needs_account_selection",
    "no_active_account",
    "unsupported_contract",
    "invalid_account_unverified",
    "source_unavailable",
    "invalid_response",
    "limit_exceeded",
    "access_changed",
    "cancelled",
    "timed_out",
    "inspection_failed",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReadCheckCalls {
    pub search: bool,
    pub schemas: bool,
    pub invalid_account: bool,
    pub calendars: i64,
    pub events: i64,
    pub get: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReadCheckCounts {
    pub active_accounts: i64,
    pub calendars: i64,
    pub events: i64,
    pub gets: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoAccountStructure {
    pub adjective: String,
    pub relation: String,
    pub selector: String,
    pub quote: String,
    pub trailing: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NegativeErrorGrammar {
    pub attempted_account_mention: bool,
    pub curated_toolkit_mention: bool,
    pub prefix: String,
    pub grammar: String,
    pub available_accounts: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure: Option<NoAccountStructure>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NegativeActionFacts {
    pub successful: String,
    pub data: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NegativeDataFacts {
    pub results: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NegativeResultFacts {
    pub value: String,
    pub response: String,
    pub error: String,
    pub slug_matches: bool,
    pub index_matches: bool,
    pub error_category: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NegativeShape {
    pub blocked_field: String,
    pub action: NegativeActionFacts,
    pub data: NegativeDataFacts,
    pub result: NegativeResultFacts,
    pub error_grammar: NegativeErrorGrammar,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContractFailureProof {
    pub stage: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<crate::composio_calendar_contract::ComposioCalendarFailureFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

/// `ComposioCalendarReadCheckProof`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarReadCheckProof {
    pub revision: String,
    pub stage: String,
    pub reason: String,
    pub calls: ReadCheckCalls,
    pub counts: ReadCheckCounts,
    pub invalid_account_rejected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<ComposioCalendarContract>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_output_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative: Option<NegativeShape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_failure: Option<ComposioCalendarReadFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_failure: Option<ContractFailureProof>,
}

/// `ComposioCalendarReadCheckPublicResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarReadCheckPublicResult {
    pub available: bool,
    pub checked_at: i64,
    pub status: String,
    pub code: String,
    pub message: String,
}

/// `ComposioCalendarReadCheckResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarReadCheckResult {
    pub available: bool,
    pub checked_at: i64,
    pub status: String,
    pub code: String,
    pub message: String,
    pub private_proof: ComposioCalendarReadCheckProof,
}

/// `ComposioCalendarReadCheckPort`.
#[derive(Clone)]
pub struct ComposioCalendarReadCheckPort {
    pub list: Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<BotMcpRemoteTool>, String>> + Send + Sync>,
    pub call: Arc<dyn Fn(String, Value) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>,
    pub read_calendar: Option<
        Arc<
            dyn Fn(ComposioCalendarRead, Option<String>) -> BoxFuture<'static, Result<Value, CalendarCallError>>
                + Send
                + Sync,
        >,
    >,
}

fn message(code: &str) -> &'static str {
    match code {
        "verified" => "Calendar's exact-account read check passed.",
        "get_proof_incomplete" => {
            "The Calendar read check could not finish because no eligible timed event was available in the next 24 hours."
        }
        "needs_account_selection" => {
            "More than one Calendar account is active. Choose an account before testing reads."
        }
        "no_active_account" => "No active Calendar account was returned. Review existing access in Composio.",
        "cancelled" => "Calendar read check was cancelled.",
        "timed_out" => "Calendar read check timed out. Try again in the foreground.",
        _ => "Calendar's exact-account reads could not be verified.",
    }
}

/// `publicComposioCalendarReadCheckResult`.
pub fn public_composio_calendar_read_check_result(
    value: &ComposioCalendarReadCheckPublicResult,
) -> ComposioCalendarReadCheckPublicResult {
    let code = if COMPOSIO_CALENDAR_READ_CHECK_CODES.contains(&value.code.as_str()) {
        value.code.clone()
    } else {
        "inspection_failed".to_owned()
    };
    let status = if code == "verified" {
        "verified"
    } else if code == "cancelled" {
        "cancelled"
    } else {
        "unavailable"
    };
    let checked_at = if value.checked_at >= 0 { value.checked_at } else { 0 };
    ComposioCalendarReadCheckPublicResult {
        available: false,
        checked_at,
        status: status.to_owned(),
        code: code.clone(),
        message: message(&code).to_owned(),
    }
}

fn now_ms() -> i64 {
    aiden_core::SystemClock::new().now_ms()
}

/// `CheckFailure`: a fixed result code and private reason.
#[derive(Debug, Clone, Copy)]
struct CheckFailure {
    code: &'static str,
    reason: &'static str,
}

fn reject<T>(code: &'static str, reason: &'static str) -> Result<T, RunError> {
    Err(RunError::Check(CheckFailure { code, reason }))
}

fn attempt_account_refusal(error: &str, attempted_id: &str) -> Option<&'static str> {
    if attempted_id.len() != 35
        || !attempted_id.starts_with("ca_")
        || !attempted_id[3..].bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        || utf16_len(error) > 4_096
    {
        return None;
    }
    let mut body = error.strip_suffix('.').unwrap_or(error).to_owned();
    for suffix in [" for toolkit googlecalendar", " for toolkit 'googlecalendar'", " for toolkit \"googlecalendar\""] {
        if body.ends_with(suffix) {
            body.truncate(body.len() - suffix.len());
            break;
        }
    }
    let selectors = [
        "id",
        "ID",
        "identifier",
        "alias",
        "alias or id",
        "alias or ID",
        "id or alias",
        "ID or alias",
        "alias/id",
        "alias/ID",
        "id/alias",
        "ID/alias",
        "account",
        "selector",
        "account selector",
    ];
    for id in [
        attempted_id.to_owned(),
        format!("'{attempted_id}'"),
        format!("\"{attempted_id}\""),
        format!("`{attempted_id}`"),
    ] {
        if body == format!("Account {id} not found") || body == format!("Account {id} does not exist") {
            return Some("account_not_found");
        }
        if body == format!("Connected account {id} not found")
            || body == format!("Connected account {id} does not exist")
        {
            return Some("connected_account_not_found");
        }
        if body == format!("No account with id {id}") {
            return Some("no_account_with_id");
        }
        for adjective in ["", "active ", "connected ", "active connected "] {
            for relation in ["for", "with", "matching"] {
                let prefix = format!("No {adjective}account found {relation} ");
                if body == format!("{prefix}{id}") {
                    return Some("no_account_found");
                }
                for selector in selectors {
                    if [
                        format!("{prefix}{selector} {id}"),
                        format!("{prefix}{selector}: {id}"),
                        format!("{prefix}{selector} : {id}"),
                    ]
                    .iter()
                    .any(|candidate| &body == candidate)
                    {
                        return Some("no_account_found");
                    }
                }
            }
        }
    }
    None
}

fn no_account_structure(error: &str, attempted_id: &str) -> NoAccountStructure {
    let mut facts = NoAccountStructure {
        adjective: "other".to_owned(),
        relation: "other".to_owned(),
        selector: "other".to_owned(),
        quote: "missing".to_owned(),
        trailing: "missing".to_owned(),
    };
    let mut remainder = error.to_owned();
    for (prefix, category) in [
        ("No active connected account found ", "active_connected"),
        ("No connected account found ", "connected"),
        ("No active account found ", "active"),
        ("No account found ", "none"),
    ] {
        if let Some(rest) = remainder.strip_prefix(prefix) {
            facts.adjective = category.to_owned();
            remainder = rest.to_owned();
            break;
        }
    }
    for relation in ["for", "with", "matching"] {
        let prefix = format!("{relation} ");
        if let Some(rest) = remainder.strip_prefix(&prefix) {
            facts.relation = relation.to_owned();
            remainder = rest.to_owned();
            break;
        }
    }
    let Some(index) = remainder.find(attempted_id) else { return facts };
    let before = &remainder[..index];
    let after = &remainder[index + attempted_id.len()..];
    let quote = if before.ends_with('\'') {
        "'"
    } else if before.ends_with('"') {
        "\""
    } else if before.ends_with('`') {
        "`"
    } else {
        ""
    };
    let selector = if quote.is_empty() { before } else { &before[..before.len() - 1] };
    let selectors = [
        ("id", "id"),
        ("ID", "id"),
        ("identifier", "identifier"),
        ("alias", "alias"),
        ("alias or id", "alias_or_id"),
        ("alias or ID", "alias_or_id"),
        ("id or alias", "id_or_alias"),
        ("ID or alias", "id_or_alias"),
        ("alias/id", "alias_slash_id"),
        ("alias/ID", "alias_slash_id"),
        ("id/alias", "id_slash_alias"),
        ("ID/alias", "id_slash_alias"),
        ("account", "account"),
        ("selector", "selector"),
        ("account selector", "account_selector"),
    ];
    facts.selector = if selector.is_empty() {
        "none".to_owned()
    } else {
        selectors
            .iter()
            .find(|(text, _)| {
                [format!("{text} "), format!("{text}: "), format!("{text} : ")]
                    .iter()
                    .any(|candidate| selector == candidate)
            })
            .map(|(_, category)| (*category).to_owned())
            .unwrap_or_else(|| "other".to_owned())
    };
    facts.quote = if !quote.is_empty() {
        if !after.starts_with(quote) {
            "other".to_owned()
        } else if quote == "'" {
            "single".to_owned()
        } else if quote == "\"" {
            "double".to_owned()
        } else {
            "backtick".to_owned()
        }
    } else if after.starts_with('\'') || after.starts_with('"') || after.starts_with('`') {
        "other".to_owned()
    } else {
        "unquoted".to_owned()
    };
    let tail = if !quote.is_empty() && after.starts_with(quote) { &after[quote.len()..] } else { after };
    facts.trailing = if tail.chars().any(char::is_control) {
        "control".to_owned()
    } else if tail.is_empty() {
        "none".to_owned()
    } else if tail == "." {
        "period".to_owned()
    } else if [" for toolkit googlecalendar", " for toolkit 'googlecalendar'", " for toolkit \"googlecalendar\""]
        .iter()
        .any(|suffix| tail == *suffix || tail == format!("{suffix}."))
    {
        "calendar_toolkit".to_owned()
    } else if tail.starts_with(" Available accounts: ") || tail.starts_with(". Available accounts: ") {
        "available_accounts".to_owned()
    } else if REFUSED_TEXT.is_match(tail) {
        "permission".to_owned()
    } else {
        "other".to_owned()
    };
    facts
}

fn negative_error_grammar(error: Option<&str>, attempted_id: &str, exact: bool) -> NegativeErrorGrammar {
    let mut facts = NegativeErrorGrammar {
        attempted_account_mention: false,
        curated_toolkit_mention: false,
        prefix: if error.is_none() { "missing" } else { "other" }.to_owned(),
        grammar: if error.is_none() { "missing" } else { "other" }.to_owned(),
        available_accounts: "none".to_owned(),
        structure: None,
    };
    let Some(error) = error else { return facts };
    if utf16_len(error) > 4_096 {
        return facts;
    }
    let tokens: Vec<&str> = error.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_').collect();
    facts.attempted_account_mention = tokens.contains(&attempted_id);
    facts.curated_toolkit_mention = tokens.iter().any(|token| token.eq_ignore_ascii_case("googlecalendar"));
    let mut body = error;
    if let Some(index) = body.find(" Available accounts: ") {
        let suffix = &body[index + " Available accounts: ".len()..];
        facts.available_accounts = if suffix == "[]" {
            "empty".to_owned()
        } else if suffix.starts_with('[') && suffix.ends_with(']') {
            "bracketed".to_owned()
        } else {
            "other".to_owned()
        };
        body = &body[..index];
    }
    let body = body.strip_suffix('.').unwrap_or(body);
    facts.prefix = if body.starts_with("Connected account ") || body.starts_with("Connected account:") {
        "connected_account"
    } else if body.starts_with("Unknown account ") || body.starts_with("Unknown account:") {
        "unknown_account"
    } else if body.starts_with("No account found ")
        || body.starts_with("No account found:")
        || body.starts_with("No active account found ")
        || body.starts_with("No connected account found ")
        || body.starts_with("No active connected account found ")
        || body.starts_with("No active account found:")
        || body.starts_with("No active connected account found:")
        || body.starts_with("No connected account found:")
    {
        "no_account_found"
    } else if body.starts_with("No account with id ") || body.starts_with("No account with id:") {
        "no_account_with_id"
    } else if body.starts_with("Invalid account ")
        || body.starts_with("Invalid account:")
        || body.starts_with("Invalid connected account ")
        || body.starts_with("Invalid connected account:")
    {
        "invalid_account"
    } else if body.starts_with("Account ") || body.starts_with("Account:") {
        "account"
    } else {
        "other"
    }
    .to_owned();
    if facts.prefix == "no_account_found" {
        facts.structure = Some(no_account_structure(error, attempted_id));
    }
    if exact {
        facts.grammar = "exact_known".to_owned();
        return facts;
    }
    if facts.available_accounts == "other" {
        return facts;
    }
    if let Some(refusal) = attempt_account_refusal(body, attempted_id) {
        facts.grammar = refusal.to_owned();
        return facts;
    }
    let suffixes =
        ["", " for toolkit googlecalendar", " for toolkit 'googlecalendar'", " for toolkit \"googlecalendar\""];
    for id in [attempted_id.to_owned(), format!("'{attempted_id}'"), format!("\"{attempted_id}\"")] {
        let templates = [
            ("account_not_found", format!("Account {id} not found")),
            ("account_not_found", format!("Account {id} does not exist")),
            ("connected_account_not_found", format!("Connected account {id} not found")),
            ("connected_account_not_found", format!("Connected account {id} does not exist")),
            ("unknown_account", format!("Unknown account {id}")),
            ("no_account_with_id", format!("No account with id {id}")),
            ("no_account_with_id", format!("No account found with id {id}")),
            ("invalid_account", format!("Invalid account {id}")),
            ("invalid_account", format!("Invalid connected account {id}")),
        ];
        for (category, template) in templates {
            if suffixes.iter().any(|suffix| body == format!("{template}{suffix}")) {
                facts.grammar = category.to_owned();
                return facts;
            }
        }
    }
    facts
}

static ACCOUNT_NOT_FOUND_TEXT: LazyLock<Regex> =
    LazyLock::new(|| js_text_pattern(r"account.{0,80}(?:not found|does not exist)"));
static REFUSED_TEXT: LazyLock<Regex> = LazyLock::new(|| js_text_pattern("auth|permission|forbidden"));

const NEGATIVE_EXACT: [&str; 5] = [
    "ACCOUNT_NOT_FOUND",
    "CONNECTED_ACCOUNT_NOT_FOUND",
    "INVALID_CONNECTED_ACCOUNT",
    "Connected account not found",
    "Connected account does not exist",
];

fn negative_type(value: Option<&Value>) -> String {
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

fn negative_shape(value: &Value, blocked_field: &str, attempted_id: &str) -> NegativeShape {
    let record = |value: Option<&Value>| value.and_then(Value::as_object).cloned().unwrap_or_default();
    let mut action = Object::new();
    if let Ok(action_value) = calendar_contract_executor_action(value) {
        action = action_value;
    }
    let data = record(action.get("data"));
    let first = data.get("results").and_then(Value::as_array).and_then(|results| results.first());
    let result = record(first);
    let count = |value: Option<&Value>| safe_nonneg_int(value).map(|count| count.min(12_001));
    let error = result.get("error").and_then(Value::as_str);
    let exact = error.is_some_and(|error| NEGATIVE_EXACT.contains(&error));
    let attempt_bound = error.is_some_and(|error| attempt_account_refusal(error, attempted_id).is_some());
    let error_category = match error {
        Some(_) if exact => "exact_known",
        Some(_) if attempt_bound => "attempt_bound_not_found",
        None => "missing",
        Some(error) if ACCOUNT_NOT_FOUND_TEXT.is_match(error) => "account_not_found_text",
        Some(error) if REFUSED_TEXT.is_match(error) => "auth_or_permission",
        Some(_) => "other",
    };
    NegativeShape {
        blocked_field: blocked_field.to_owned(),
        action: NegativeActionFacts {
            successful: negative_type(action.get("successful")),
            data: negative_type(action.get("data")),
            error: negative_type(action.get("error")),
        },
        data: NegativeDataFacts {
            results: negative_type(data.get("results")),
            result_count: data
                .get("results")
                .and_then(Value::as_array)
                .map(|results| (results.len() as i64).min(12_001)),
            total_count: count(data.get("total_count")),
            success_count: count(data.get("success_count")),
            error_count: count(data.get("error_count")),
        },
        result: NegativeResultFacts {
            value: negative_type(first),
            response: negative_type(result.get("response")),
            error: negative_type(result.get("error")),
            slug_matches: result.get("tool_slug").and_then(Value::as_str) == Some("GOOGLECALENDAR_LIST_CALENDARS"),
            index_matches: result.get("index").and_then(Value::as_i64) == Some(0),
            error_category: error_category.to_owned(),
        },
        error_grammar: negative_error_grammar(error, attempted_id, exact),
    }
}

fn account_selection_failure(value: &Value, attempted_id: &str) -> &'static str {
    let Ok(action) = calendar_contract_executor_action(value) else { return "envelope" };
    if action.keys().any(|key| !["successful", "data", "error", "log_id"].contains(&key.as_str())) {
        return "unexpected_action_field";
    }
    if let Some(log_id) = action.get("log_id")
        && !log_id.as_str().is_some_and(|text| utf16_len(text) <= 256)
    {
        return "envelope";
    }
    let successful = action.get("successful");
    let error = action.get("error");
    if successful.and_then(Value::as_bool).is_none()
        || error.is_some_and(|error| error != &Value::Null && error.as_str().is_none_or(|text| utf16_len(text) > 4_096))
    {
        return "envelope";
    }
    let Ok(data) = calendar_contract_object(action.get("data").unwrap_or(&Value::Null)) else { return "envelope" };
    if data.keys().any(|key| {
        !["results", "total_count", "success_count", "error_count", "session", "next_steps", "remote_file_info"]
            .contains(&key.as_str())
    }) {
        return "unexpected_data_field";
    }
    if data.get("remote_file_info").is_some_and(|value| value != &Value::Null) {
        return "remote_file_info";
    }
    let only = match data.get("results").and_then(Value::as_array).map(Vec::as_slice) {
        Some([only]) => Some(only),
        _ => None,
    };
    if data.get("total_count").and_then(Value::as_i64) != Some(1)
        || data.get("success_count").and_then(Value::as_i64) != Some(0)
        || data.get("error_count").and_then(Value::as_i64) != Some(1)
        || only.is_none()
    {
        return "counts";
    }
    let Ok(result) = calendar_contract_object(only.unwrap_or(&Value::Null)) else { return "envelope" };
    if result.keys().any(|key| !["tool_slug", "index", "error", "response"].contains(&key.as_str())) {
        return "unexpected_result_field";
    }
    if result.get("response").is_some_and(|response| response != &Value::Null) {
        return "response";
    }
    if result.get("index").and_then(Value::as_i64) != Some(0)
        || result.get("tool_slug").and_then(Value::as_str) != Some("GOOGLECALENDAR_LIST_CALENDARS")
    {
        return "correlation";
    }
    let Some(error) = result.get("error").and_then(Value::as_str) else { return "error" };
    if utf16_len(error) > 4_096 {
        return "error";
    }
    if NEGATIVE_EXACT.contains(&error) || attempt_account_refusal(error, attempted_id).is_some() {
        "none"
    } else {
        "error"
    }
}

#[derive(Debug, Clone)]
enum RunError {
    Check(CheckFailure),
    Contract(ComposioCalendarContractError),
    Call(CalendarCallError),
    Other(String),
}

impl From<ComposioCalendarContractError> for RunError {
    fn from(error: ComposioCalendarContractError) -> Self {
        Self::Contract(error)
    }
}

impl From<CalendarCallError> for RunError {
    fn from(error: CalendarCallError) -> Self {
        match error.kind {
            CalendarCallErrorKind::Contract(error) => Self::Contract(error),
            _ => Self::Call(error),
        }
    }
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Check(_) => f.write_str("Calendar read check stopped."),
            Self::Contract(error) => error.fmt(f),
            Self::Call(error) => error.fmt(f),
            Self::Other(message) => f.write_str(message),
        }
    }
}

type RawReadFn = Arc<
    dyn Fn(ComposioCalendarRead, Option<String>) -> BoxFuture<'static, Result<Value, CalendarCallError>> + Send + Sync,
>;

struct Run<'a> {
    raw: &'a ComposioCalendarReadCheckPort,
    signal: AbortSignal,
    current: CheckFn,
    proof: &'a Mutex<ComposioCalendarReadCheckProof>,
    total: Mutex<i64>,
}

impl Run<'_> {
    fn update(&self, change: impl FnOnce(&mut ComposioCalendarReadCheckProof)) {
        change(&mut self.proof.lock().unwrap_or_else(PoisonError::into_inner));
    }

    fn stage(&self, stage: &str) {
        self.update(|proof| stage.clone_into(&mut proof.stage));
    }

    async fn current(&self) -> Result<(), RunError> {
        self.signal.check().map_err(RunError::Other)?;
        let current = (self.current)().await;
        self.signal.check().map_err(RunError::Other)?;
        current.or_else(|_| reject("access_changed", "access_changed"))
    }

    fn bounded(&self, value: &Value) -> Result<Value, RunError> {
        let Some(copy) = copy_bounded(value, BoundedBounds::new(12_000, 18, 256 * 1024)) else {
            return reject("limit_exceeded", "limit");
        };
        let bytes = json_bytes(&copy);
        let mut total = self.total.lock().unwrap_or_else(PoisonError::into_inner);
        *total += bytes;
        if bytes > 256 * 1024 || *total > 1024 * 1024 {
            return reject("limit_exceeded", "limit");
        }
        Ok(copy)
    }

    /// One remote step between two admission checks. Its own failure is the one that counts.
    async fn step<T, E>(&self, operation: impl Future<Output = Result<T, E>>) -> Result<T, RunError>
    where
        RunError: From<E>,
    {
        self.current().await?;
        let result = operation.await?;
        self.current().await?;
        Ok(result)
    }

    async fn metadata_call(&self, tool: &str, args: Value) -> Result<Value, RunError> {
        let call = async { (self.raw.call)(tool.to_owned(), args).await.map_err(RunError::Other) };
        let reply = self.step(call).await?;
        self.bounded(&reply)
    }

    /// One typed Calendar read and its validation, with private facts about a failure.
    async fn read_calendar(
        &self,
        raw_read: &RawReadFn,
        session_id: &str,
        read: &ComposioCalendarRead,
        validate: impl FnOnce(&Value) -> Result<(), RunError>,
    ) -> Result<Value, RunError> {
        let sent = async {
            self.current().await?;
            let reply = raw_read(read.clone(), Some(session_id.to_owned())).await;
            let reply = reply.map_err(|error| {
                // The reader's own facts are on this error, and its class may change below.
                self.failed(&error, "send", None, None);
                RunError::from(error)
            })?;
            self.current().await?;
            Ok(reply)
        };
        let reply = sent.await.inspect_err(|error: &RunError| {
            if !self.has_failure() {
                self.failed(&carried(error), "send", None, None);
            }
        })?;
        let checked = self.bounded(&reply).and_then(|copy| validate(&copy).map(|()| copy));
        checked.inspect_err(|error| self.failed(&carried(error), "validation", Some(&reply), Some("calendar")))
    }

    fn has_failure(&self) -> bool {
        self.proof.lock().unwrap_or_else(PoisonError::into_inner).read_failure.is_some()
    }

    fn failed(&self, error: &CalendarCallError, stage: &str, reply: Option<&Value>, validation: Option<&str>) {
        let facts = composio_calendar_read_failure(error, stage, reply, validation);
        self.update(|proof| proof.read_failure = Some(facts));
    }
}

/// A check's own failure as the error its private facts describe.
fn carried(error: &RunError) -> CalendarCallError {
    match error {
        RunError::Call(error) => error.clone(),
        RunError::Contract(error) => CalendarCallError::contract(error.clone()),
        RunError::Check(_) | RunError::Other(_) => CalendarCallError::plain(error.to_string()),
    }
}

/// The one selected account's reads for the production Calendar reader. Its port errors are text,
/// so the first real one is kept here.
struct CheckPortAdapter<'a> {
    run: &'a Run<'a>,
    verified: &'a VerifiedCalendarContract,
    raw_read: RawReadFn,
    session_id: String,
    active_account: String,
    active_reply: Value,
    captured: Mutex<Option<RunError>>,
}

impl CheckPortAdapter<'_> {
    fn capture<T>(&self, result: Result<T, RunError>) -> Result<T, String> {
        result.map_err(|error| {
            let message = error.to_string();
            self.captured.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(error);
            message
        })
    }

    /// The failure behind one of the reader's text errors.
    fn cause(&self, message: String) -> RunError {
        let captured = self.captured.lock().unwrap_or_else(PoisonError::into_inner).take();
        captured.unwrap_or(RunError::Other(message))
    }

    fn admitted(&self, read: &ComposioCalendarRead) -> Result<(), RunError> {
        self.verified.request(read, Some(self.session_id.as_str()))?;
        Ok(())
    }

    async fn read_one(&self, read: &ComposioCalendarRead) -> Result<Value, RunError> {
        if read_account_id(read) != self.active_account {
            return reject("access_changed", "changed");
        }
        self.admitted(read)?;
        self.run.update(|proof| match read {
            ComposioCalendarRead::ListCalendars { .. } => {
                proof.stage = "calendars".to_owned();
                proof.calls.calendars += 1;
            }
            ComposioCalendarRead::ListEvents { .. } => {
                proof.stage = "events".to_owned();
                proof.calls.events += 1;
            }
            ComposioCalendarRead::GetEvent { .. } => {
                proof.stage = "event_get".to_owned();
                proof.calls.get = true;
            }
        });
        let validate = |reply: &Value| self.verified.response(read, reply).map(|_| ()).map_err(RunError::Contract);
        self.run.read_calendar(&self.raw_read, &self.session_id, read, validate).await
    }
}

#[async_trait::async_trait]
impl ComposioCalendarReadPort for CheckPortAdapter<'_> {
    async fn assert_current(&self, read: &ComposioCalendarRead, _signal: &AbortSignal) -> Result<(), String> {
        let admitted = self.run.current().await.and_then(|()| self.admitted(read));
        self.capture(admitted)
    }

    async fn read(&self, read: &ComposioCalendarRead, _signal: &AbortSignal) -> Result<Value, String> {
        let reply = self.read_one(read).await;
        self.capture(reply)
    }
}

#[async_trait::async_trait]
impl ComposioCalendarDiscoveryPort for CheckPortAdapter<'_> {
    async fn assert_discovery_current(&self, _signal: &AbortSignal) -> Result<(), String> {
        let current = self.run.current().await;
        self.capture(current)
    }

    async fn current_accounts(&self, _signal: &AbortSignal) -> Result<Value, String> {
        Ok(self.active_reply.clone())
    }
}

fn read_account_id(read: &ComposioCalendarRead) -> &str {
    match read {
        ComposioCalendarRead::ListCalendars { account_id, .. }
        | ComposioCalendarRead::ListEvents { account_id, .. }
        | ComposioCalendarRead::GetEvent { account_id, .. } => account_id,
    }
}

fn random_invalid_account_id() -> Result<String, RunError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| RunError::Other(error.to_string()))?;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("ca_{hex}"))
}

async fn run_checked(run: &Run<'_>, checked_at: i64) -> Result<&'static str, RunError> {
    let metadata = run.step(async { (run.raw.list)().await.map_err(RunError::Other) }).await?;
    run.bounded(&aiden_json::to_value(&metadata).map_err(|error| RunError::Other(error.to_string()))?)?;
    run.stage("search");
    let search_args = build_calendar_search_request(&metadata)?;
    run.update(|proof| proof.calls.search = true);
    let account_reply = run.metadata_call("COMPOSIO_SEARCH_TOOLS", search_args).await?;
    let search_action = calendar_contract_action(&account_reply)?;
    let search_error = search_action.get("error").filter(|error| !matches!(error, Value::Null));
    if search_action.get("successful") != Some(&Value::Bool(true))
        || search_error.is_some_and(|error| error.as_str() != Some(""))
    {
        return reject("invalid_response", "invalid");
    }
    let search_data = calendar_contract_object(search_action.get("data").unwrap_or(&Value::Null))?;
    let session = calendar_contract_object(search_data.get("session").unwrap_or(&Value::Null))?;
    let session_id = match session.get("id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() && utf16_len(id) <= 256 && !id.chars().any(char::is_control) => id.to_owned(),
        _ => return reject("invalid_response", "invalid"),
    };
    let active = parse_composio_calendar_accounts(&account_reply).map_err(RunError::Other)?;
    run.update(|proof| proof.counts.active_accounts = active.len() as i64);
    run.stage("schemas");
    let schema_args = build_calendar_schemas_request(&metadata, Some(&session_id))?;
    run.update(|proof| proof.calls.schemas = true);
    let schema_reply = run.metadata_call("COMPOSIO_GET_TOOL_SCHEMAS", schema_args).await?;
    let mut executors = metadata.iter().filter(|tool| tool.name == "COMPOSIO_MULTI_EXECUTE_TOOL");
    if let (Some(executor), None) = (executors.next(), executors.next()) {
        let source = if executor.output_schema.is_none() { "host_contract" } else { "declared" };
        run.update(|proof| proof.executor_output_source = Some(source.to_owned()));
    }
    let verified = verify_calendar_contract(&metadata, &schema_reply, None)?;
    run.update(|proof| proof.contract = Some(verified.contract.clone()));
    run.stage("account_selection");
    let account = match active.as_slice() {
        [] => return reject("no_active_account", "no_account"),
        [account] => account.id.clone(),
        _ => return reject("needs_account_selection", "multiple_accounts"),
    };
    let Some(raw_read) = run.raw.read_calendar.clone() else {
        return reject("unsupported_contract", "missing");
    };

    run.stage("invalid_account");
    let invalid_id = random_invalid_account_id()?;
    if account == invalid_id {
        return reject("invalid_account_unverified", "routing_unverified");
    }
    let negative = ComposioCalendarRead::ListCalendars { account_id: invalid_id.clone(), page_token: None };
    // A refusal by this client is not proof of routing.
    verified.request(&negative, Some(&session_id))?;
    run.update(|proof| proof.calls.invalid_account = true);
    let refused = |reply: &Value| {
        let blocked = account_selection_failure(reply, &invalid_id);
        run.update(|proof| proof.negative = Some(negative_shape(reply, blocked, &invalid_id)));
        verified.executor_response(reply)?;
        if blocked == "none" { Ok(()) } else { reject("invalid_account_unverified", "routing_unverified") }
    };
    run.read_calendar(&raw_read, &session_id, &negative, refused).await?;
    run.update(|proof| proof.invalid_account_rejected = true);

    let port = CheckPortAdapter {
        run,
        verified: &verified,
        raw_read,
        session_id,
        active_account: account,
        active_reply: account_reply,
        captured: Mutex::default(),
    };
    let sources = discover_composio_calendar_sources(&port, &run.signal, None).await;
    let sources = sources.map_err(|error| port.cause(error))?;
    run.update(|proof| proof.counts.calendars = sources.len() as i64);
    let Some(source) = sources.first() else { return reject("source_unavailable", "no_readable_calendar") };
    let condition = ComposioCalendarCondition { look_ahead_minutes: 1_440, timezone: "UTC".to_owned() };
    let result = read_composio_calendar_watch(source, &condition, None, &port, checked_at, &run.signal, None).await;
    let result = result.map_err(|error| port.cause(error))?;
    run.update(|proof| proof.counts.events = result.items.len() as i64);
    run.stage("event_get");
    let Some(observed) = result.items.iter().find(|item| item.cancelled != Some(true)) else {
        return reject("get_proof_incomplete", "no_timed_event");
    };
    let get = ComposioCalendarRead::GetEvent {
        account_id: source.account_id.clone(),
        calendar_id: source.calendar_id.clone(),
        event_id: observed.event_id.clone(),
        timezone: "UTC".to_owned(),
    };
    port.assert_current(&get, &run.signal).await.map_err(|error| port.cause(error))?;
    let reply = port.read(&get, &run.signal).await.map_err(|error| port.cause(error))?;
    let fetched = normalize_composio_calendar_event_get(&reply, &get, observed).map_err(RunError::Other)?;
    if fetched.cancelled == Some(true) {
        return reject("get_proof_incomplete", "changed");
    }
    run.update(|proof| proof.counts.gets = 1);
    run.current().await?;
    run.stage("complete");
    run.update(|proof| proof.reason = "accepted".to_owned());
    Ok("verified")
}

/// Options for [`check_composio_calendar_read`].
pub struct CheckOptions {
    pub signal: AbortSignal,
    pub current: CheckFn,
    pub now: Option<i64>,
    pub timeout_ms: Option<u64>,
}

fn finish(checked_at: i64, code: &str, proof: ComposioCalendarReadCheckProof) -> ComposioCalendarReadCheckResult {
    let public = public_composio_calendar_read_check_result(&ComposioCalendarReadCheckPublicResult {
        available: false,
        checked_at,
        status: String::new(),
        code: code.to_owned(),
        message: String::new(),
    });
    ComposioCalendarReadCheckResult {
        available: public.available,
        checked_at: public.checked_at,
        status: public.status,
        code: public.code,
        message: public.message,
        private_proof: proof,
    }
}

/// The result code and private reason of a failed run.
fn failure(error: &RunError) -> (&'static str, String) {
    match error {
        RunError::Check(failure) => (failure.code, failure.reason.to_owned()),
        RunError::Contract(error) if error.stage == "read_response" && error.reason != "unsupported" => {
            ("invalid_response", error.reason.clone())
        }
        RunError::Contract(error) => ("unsupported_contract", error.reason.clone()),
        RunError::Call(_) | RunError::Other(_) => ("invalid_response", "failed".to_owned()),
    }
}

/// `checkComposioCalendarRead`.
pub async fn check_composio_calendar_read(
    raw: &ComposioCalendarReadCheckPort,
    options: CheckOptions,
) -> ComposioCalendarReadCheckResult {
    let checked_at = options.now.unwrap_or_else(now_ms);
    let proof = ComposioCalendarReadCheckProof {
        revision: "composio-calendar-read-check-v1".to_owned(),
        stage: "inventory".to_owned(),
        reason: "not_started".to_owned(),
        calls: ReadCheckCalls::default(),
        counts: ReadCheckCounts::default(),
        invalid_account_rejected: false,
        contract: None,
        executor_output_source: None,
        negative: None,
        read_failure: None,
        contract_failure: None,
    };
    let timeout_ms = options.timeout_ms.unwrap_or(15_000);
    if checked_at < 0 || !(1..=15_000).contains(&timeout_ms) {
        let proof = ComposioCalendarReadCheckProof { reason: "invalid".to_owned(), ..proof };
        return finish(checked_at, "inspection_failed", proof);
    }
    let proof = Mutex::new(proof);
    let deadline = AbortSignal::timeout(Duration::from_millis(timeout_ms));
    let signal = AbortSignal::any(&[options.signal.clone(), deadline.clone()]);
    let run = Run { raw, signal: signal.clone(), current: options.current, proof: &proof, total: Mutex::default() };
    let outcome = tokio::select! {
        biased;
        reason = signal.cancelled() => Err(RunError::Other(reason)),
        result = run_checked(&run, checked_at) => result,
    };
    let mut proof = proof.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let error = match outcome {
        Ok(code) => return finish(checked_at, code, proof),
        Err(error) => error,
    };
    let (code, reason) = if options.signal.is_aborted() {
        ("cancelled", "cancelled".to_owned())
    } else if deadline.is_aborted() {
        ("timed_out", "timed_out".to_owned())
    } else {
        failure(&error)
    };
    proof.reason = reason;
    if let RunError::Contract(error) = error {
        proof.contract_failure = Some(ContractFailureProof {
            stage: error.stage,
            reason: error.reason,
            facts: error.facts.map(|facts| *facts),
            field: error.field,
        });
    }
    finish(checked_at, code, proof)
}
