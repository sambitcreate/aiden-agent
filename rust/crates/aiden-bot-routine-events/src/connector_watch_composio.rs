//! Pure Calendar translation (`main/services/bot-routine-events/connector-watch-composio.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_schedule::connector_trigger::{
    ConnectorWatchBaseline as ScheduleWatchBaseline, ConnectorWatchChange, ConnectorWatchItem,
};
use aiden_schedule::trigger::ScheduledTaskConnectorSourceLabels;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::connector_text::{bounded_connector_text, connector_text_is_well_formed};
use crate::connector_types::BotConnectorWatchBaseline;
use crate::connector_watch_imcp::{
    InstantFault, compare_imcp_watch, connector_watch_json, js_iso_string, parse_instant,
};
use crate::tasks::Defer;
use crate::util::{AbortSignal, BoundedBounds, copy_bounded, js_trim, json_bytes, stringify, utf16_len};

pub const LIST_CALENDARS: &str = "GOOGLECALENDAR_LIST_CALENDARS";
pub const LIST_EVENTS: &str = "GOOGLECALENDAR_EVENTS_LIST";
pub const GET_EVENT: &str = "GOOGLECALENDAR_EVENTS_GET";
pub const CALENDAR_SCHEMA_SLUGS: [&str; 3] = [LIST_CALENDARS, LIST_EVENTS, GET_EVENT];

const LIMIT_PAGES: usize = 5;
const LIMIT_ITEMS: usize = 250;
const LIMIT_CALENDARS: usize = 500;
const LIMIT_ACCOUNTS: usize = 16;
const LIMIT_GETS: usize = 16;
const LIMIT_HISTORY: usize = 2_000;
const LIMIT_REPLY: i64 = 256 * 1024;
const LIMIT_TOTAL: i64 = 1024 * 1024;
const LIMIT_TIMEOUT: u64 = 15_000;
const EVENT_FIELDS: &str =
    "items(id,status,summary,location,start,end,recurringEventId,originalStartTime),nextPageToken";
const DAY: i64 = 86_400_000;

fn fail<T>(message: &str) -> Result<T, String> {
    Err(message.to_owned())
}

fn fail_default<T>() -> Result<T, String> {
    Err("Calendar returned incomplete or unsupported data.".to_owned())
}

fn object_ref(value: &Value) -> Result<&Object, String> {
    value.as_object().ok_or_else(|| "Calendar returned incomplete or unsupported data.".to_owned())
}

fn text(value: Option<&Value>, max: usize) -> Result<String, String> {
    let Some(exact) = value.and_then(Value::as_js_string).filter(|text| connector_text_is_well_formed(text)) else {
        return fail_default();
    };
    let value = exact.as_str();
    if js_trim(value).is_empty() || utf16_len(value) > max || value.chars().any(char::is_control) {
        return fail_default();
    }
    Ok(value.to_owned())
}

fn account_id(value: Option<&Value>) -> Result<String, String> {
    let id = text(value, 256)?;
    if id != js_trim(&id) {
        return fail_default();
    }
    Ok(id)
}

fn display(value: Option<&Value>, fallback: &str, maximum: usize) -> Result<String, String> {
    let Some(value) = value else { return Ok(fallback.to_owned()) };
    if value == &Value::Null || value.as_str() == Some("") {
        return Ok(fallback.to_owned());
    }
    let Some(exact) = value.as_js_string().filter(|text| connector_text_is_well_formed(text)) else {
        return fail_default();
    };
    let value = exact.as_str();
    let cleaned: String = value.chars().map(|ch| if ch.is_control() { ' ' } else { ch }).collect();
    let cleaned = js_trim(&cleaned);
    let bounded = bounded_connector_text(cleaned, maximum);
    Ok(if bounded.is_empty() { fallback.to_owned() } else { bounded })
}

fn calendar_id(value: Option<&Value>) -> Result<String, String> {
    let id = text(value, 500)?;
    if id != js_trim(&id) || id.to_lowercase() == "primary" || id.starts_with("ca_") {
        return Err("Choose an explicit calendar returned for the selected account.".to_owned());
    }
    Ok(id)
}

fn zone(value: Option<&Value>) -> Result<String, String> {
    let result = text(value, 100)?;
    if aiden_schedule::validate_timezone(&result).is_err() {
        return Err("Choose a valid Calendar timezone.".to_owned());
    }
    Ok(result)
}

fn timestamp_value(value: Option<&Value>) -> Result<i64, String> {
    parse_instant(&text(value, 100)?).or_else(|fault| match fault {
        InstantFault::Shape => fail("Calendar returned a time without an explicit offset."),
        InstantFault::Range => fail_default(),
    })
}

fn occurrence_id(event_id: &str, series: Option<&str>, original: Option<i64>) -> String {
    let value = match series {
        Some(series) => {
            Value::Array(vec![Value::from("recurring"), Value::from(series), original.map_or(Value::Null, Value::from)])
        }
        None => Value::Array(vec![Value::from("event"), Value::from(event_id)]),
    };
    crate::util::sha256_hex(&stringify(&value))
}

fn no_partial(value: &Object, allow_pages: bool) -> Result<(), String> {
    let mut keys =
        vec!["remote_file_info", "remoteFileInfo", "truncated", "has_more", "hasMore", "nextCursor", "next_cursor"];
    if !allow_pages {
        keys.push("nextPageToken");
        keys.push("next_page_token");
    }
    for key in keys {
        if let Some(value) = value.get(key)
            && value != &Value::Null
            && value != &Value::Bool(false)
            && value.as_str() != Some("")
        {
            return fail("Calendar returned a partial or offloaded result.");
        }
    }
    Ok(())
}

fn action(value: &Value) -> Result<Object, String> {
    let envelope_value = copy_bounded(value, BoundedBounds::new(12_000, 18, 256 * 1024))
        .ok_or_else(|| "Calendar returned incomplete or unsupported data.".to_owned())?;
    let mut envelope = object_ref(&envelope_value)?.clone();
    // MCP explicitly permits structured-only output with an empty content list.
    if envelope.get("content").and_then(Value::as_array).is_some_and(Vec::is_empty)
        && envelope.contains_key("structuredContent")
    {
        envelope.remove("content");
    }
    let result = connector_watch_json(&Value::Object(envelope))?;
    let result_object = object_ref(&result)?.clone();
    if result_object.get("successful") != Some(&Value::Bool(true))
        || result_object.get("error").is_some_and(|error| error != &Value::Null && error.as_str() != Some(""))
    {
        return fail("The selected Calendar account could not be read.");
    }
    no_partial(&result_object, false)?;
    let data = result_object
        .get("data")
        .map(object_ref)
        .transpose()?
        .ok_or_else(|| "Calendar returned incomplete or unsupported data.".to_owned())?
        .clone();
    Ok(data)
}

/// `parseComposioCalendarExecutorResponse`.
pub fn parse_composio_calendar_executor_response(value: &Value, read: &ComposioCalendarRead) -> Result<Object, String> {
    let data = action(value)?;
    no_partial(&data, false)?;
    let total = data.get("total_count").and_then(Value::as_i64);
    let success = data.get("success_count").and_then(Value::as_i64);
    let errors = data.get("error_count").and_then(Value::as_i64);
    let results = data.get("results").and_then(Value::as_array).map(Vec::as_slice);
    let (Some(1), Some(1), Some(0), Some([result])) = (total, success, errors, results) else {
        return fail("Calendar did not return exactly one successful operation.");
    };
    let result = object_ref(result)?;
    no_partial(result, false)?;
    let slug = match read {
        ComposioCalendarRead::ListCalendars { .. } => LIST_CALENDARS,
        ComposioCalendarRead::ListEvents { .. } => LIST_EVENTS,
        ComposioCalendarRead::GetEvent { .. } => GET_EVENT,
    };
    if result.get("index").and_then(Value::as_i64) != Some(0)
        || result.get("tool_slug").and_then(Value::as_str) != Some(slug)
        || result.get("error").is_some_and(|error| error != &Value::Null && error.as_str() != Some(""))
    {
        return fail_default();
    }
    let response_value =
        result.get("response").ok_or_else(|| "Calendar returned incomplete or unsupported data.".to_owned())?;
    let response = object_ref(response_value)?.clone();
    no_partial(&response, true)?;
    Ok(response)
}

fn has_collection_alias(value: &Object) -> bool {
    ["calendars", "calendarList", "calendar_list", "events"].iter().any(|key| value.contains_key(key))
}

fn executor_result(value: &Value, read: &ComposioCalendarRead) -> Result<Object, String> {
    let response = parse_composio_calendar_executor_response(value, read)?;
    if response.contains_key("successful") {
        if response.contains_key("items") || response.contains_key("id") || has_collection_alias(&response) {
            return fail_default();
        }
        let inner = action(&Value::Object(response))?;
        no_partial(&inner, true)?;
        if matches!(read, ComposioCalendarRead::GetEvent { .. }) && has_collection_alias(&inner) {
            return fail_default();
        }
        return Ok(inner);
    }
    if response.contains_key("error") || response.contains_key("data") {
        return fail_default();
    }
    if matches!(read, ComposioCalendarRead::GetEvent { .. }) && has_collection_alias(&response) {
        return fail_default();
    }
    Ok(response)
}

fn value_keys(value: &Object, allowed: &[&str]) -> Result<(), String> {
    if value.keys().any(|key| !allowed.contains(&key.as_str())) {
        return fail_default();
    }
    Ok(())
}

/// `ComposioCalendarRead`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ComposioCalendarRead {
    #[serde(rename_all = "camelCase")]
    ListCalendars {
        account_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page_token: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    ListEvents {
        account_id: String,
        calendar_id: String,
        #[serde(rename = "timeMin")]
        time_min: String,
        #[serde(rename = "timeMax")]
        time_max: String,
        timezone: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page_token: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    GetEvent { account_id: String, calendar_id: String, event_id: String, timezone: String },
}

impl ComposioCalendarRead {
    pub fn to_value(&self) -> Value {
        aiden_json::to_value(self).unwrap_or(Value::Null)
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::ListCalendars { .. } => "listCalendars",
            Self::ListEvents { .. } => "listEvents",
            Self::GetEvent { .. } => "getEvent",
        }
    }
}

/// `buildComposioCalendarExecutorRequest` over the typed read.
pub fn build_composio_calendar_executor_request(read: &ComposioCalendarRead) -> Result<Value, String> {
    build_composio_calendar_executor_request_value(&read.to_value())
}

/// `buildComposioCalendarExecutorRequest` over a runtime value (validates every field).
pub fn build_composio_calendar_executor_request_value(input: &Value) -> Result<Value, String> {
    let bounded = copy_bounded(input, BoundedBounds::new(30, 3, 8_192))
        .ok_or_else(|| "Calendar returned incomplete or unsupported data.".to_owned())?;
    let read = object_ref(&bounded)?;
    let account = account_id(read.get("accountId"))?;
    let kind = read.get("kind").and_then(Value::as_str).unwrap_or_default();
    let (tool_slug, args) = match kind {
        "listCalendars" => {
            value_keys(read, &["kind", "accountId", "pageToken"])?;
            let mut args = Object::new();
            args.insert("max_results", Value::from(100));
            if let Some(token) = read.get("pageToken") {
                args.insert("page_token", Value::from(text(Some(token), 2_000)?));
            }
            (LIST_CALENDARS, args)
        }
        "listEvents" => {
            value_keys(read, &["kind", "accountId", "calendarId", "timeMin", "timeMax", "timezone", "pageToken"])?;
            let start = timestamp_value(read.get("timeMin"))?;
            let end = timestamp_value(read.get("timeMax"))?;
            if end <= start || end - start > DAY {
                return fail_default();
            }
            let mut args = Object::new();
            args.insert("calendarId", Value::from(calendar_id(read.get("calendarId"))?));
            args.insert("timeMin", Value::from(read.get("timeMin").and_then(Value::as_str).unwrap_or_default()));
            args.insert("timeMax", Value::from(read.get("timeMax").and_then(Value::as_str).unwrap_or_default()));
            args.insert("timeZone", Value::from(zone(read.get("timezone"))?));
            args.insert("singleEvents", Value::Bool(true));
            args.insert("showDeleted", Value::Bool(true));
            args.insert("maxResults", Value::from(50));
            args.insert("fields", Value::from(EVENT_FIELDS));
            if let Some(token) = read.get("pageToken") {
                args.insert("pageToken", Value::from(text(Some(token), 2_000)?));
            }
            (LIST_EVENTS, args)
        }
        "getEvent" => {
            value_keys(read, &["kind", "accountId", "calendarId", "eventId", "timezone"])?;
            let mut args = Object::new();
            args.insert("calendar_id", Value::from(calendar_id(read.get("calendarId"))?));
            args.insert("event_id", Value::from(text(read.get("eventId"), 500)?));
            args.insert("time_zone", Value::from(zone(read.get("timezone"))?));
            (GET_EVENT, args)
        }
        _ => return fail("This Calendar read operation is not supported."),
    };
    let item = crate::util::obj(vec![
        ("tool_slug", Value::from(tool_slug)),
        ("arguments", Value::Object(args)),
        ("account", Value::from(account)),
    ]);
    let mut result = Object::new();
    result.insert("tools", Value::Array(vec![item]));
    result.insert("sync_response_to_workbench", Value::Bool(false));
    Ok(Value::Object(result))
}

/// `ComposioCalendarSource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarSource {
    pub account_id: String,
    pub calendar_id: String,
    pub labels: ScheduledTaskConnectorSourceLabels,
}

/// `ComposioCalendarCondition`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposioCalendarCondition {
    pub look_ahead_minutes: i64,
    pub timezone: String,
}

/// `ComposioCalendarItem`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarItem {
    pub id: String,
    pub event_id: String,
    pub title: String,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurring_event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_starts_at: Option<i64>,
}

impl ComposioCalendarItem {
    /// What a watch keeps and compares of this event.
    pub fn as_watch_item(&self) -> ConnectorWatchItem {
        ConnectorWatchItem {
            id: self.id.clone(),
            title: self.title.clone(),
            signature: self.signature.clone(),
            starts_at: self.starts_at,
            cancelled: self.cancelled,
        }
    }
}

/// `ComposioCalendarBaseline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarBaseline {
    pub version: i64,
    pub account_id: String,
    pub calendar_id: String,
    pub items: Vec<ComposioCalendarItem>,
}

/// `ComposioCalendarReadPort`.
#[async_trait]
pub trait ComposioCalendarReadPort: Send + Sync {
    async fn assert_current(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<(), String>;
    async fn read(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<Value, String>;
}

/// `ComposioCalendarDiscoveryPort`.
#[async_trait]
pub trait ComposioCalendarDiscoveryPort: ComposioCalendarReadPort {
    async fn assert_discovery_current(&self, signal: &AbortSignal) -> Result<(), String>;
    async fn current_accounts(&self, signal: &AbortSignal) -> Result<Value, String>;
}

struct ReadBudget {
    total: i64,
}

impl ReadBudget {
    fn new() -> Self {
        Self { total: 0 }
    }

    fn bounded(&mut self, value: &Value) -> Result<Value, String> {
        let copy = copy_bounded(value, BoundedBounds::new(12_000, 18, LIMIT_REPLY))
            .ok_or_else(|| "Calendar returned an excessive or invalid result.".to_owned())?;
        let bytes = json_bytes(&copy);
        if bytes > LIMIT_REPLY {
            return fail("Calendar returned an excessive result.");
        }
        self.total += bytes;
        if self.total > LIMIT_TOTAL {
            return fail("Calendar exceeded this check's response budget.");
        }
        Ok(copy)
    }
}

fn validate_timeout(options: Option<u64>) -> Result<u64, String> {
    let timeout = options.unwrap_or(LIMIT_TIMEOUT);
    if timeout == 0 || timeout > LIMIT_TIMEOUT {
        return Err("Invalid Calendar read deadline.".to_owned());
    }
    Ok(timeout)
}

/// `operation`: one deadline over every page and lookup. The ports see it, and they see the end of
/// the operation too.
async fn with_deadline<T, F>(
    signal: &AbortSignal,
    timeout_ms: u64,
    work: impl FnOnce(AbortSignal) -> F,
) -> Result<T, String>
where
    F: Future<Output = Result<T, String>>,
{
    let finished = AbortSignal::new();
    let current = AbortSignal::any(&[signal.clone(), finished.clone()]);
    let ending = finished.clone();
    let _finished = Defer::new(move || ending.abort("This operation was aborted"));
    current.check()?;
    let work = work(current.clone());
    tokio::select! {
        biased;
        reason = current.cancelled() => Err(reason),
        () = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
            finished.abort("Calendar check timed out.");
            Err(current.reason().unwrap_or_else(|| "Calendar check timed out.".to_owned()))
        }
        result = work => result,
    }
}

struct Page {
    items: Vec<Value>,
    next: Option<String>,
}

fn page(value: &Value, maximum: usize, operation: &str) -> Result<Page, String> {
    let value = object_ref(value)?;
    no_partial(value, true)?;
    let collections: Vec<&str> = ["items", "calendars", "calendarList", "calendar_list", "events"]
        .into_iter()
        .filter(|key| value.contains_key(key))
        .collect();
    if collections.len() != 1
        || (collections[0] != "items" && !(operation == "listCalendars" && collections[0] == "calendars"))
    {
        return fail_default();
    }
    let Some(items) = value.get(collections[0]).and_then(Value::as_array) else {
        return fail_default();
    };
    if items.len() > maximum {
        return fail_default();
    }
    let camel = value.get("nextPageToken");
    let snake = value.get("next_page_token");
    if camel.is_some() && snake.is_some() {
        return fail("Calendar returned conflicting page cursors.");
    }
    let cursor = camel.or(snake);
    match cursor {
        None | Some(Value::Null) => Ok(Page { items: items.clone(), next: None }),
        Some(value) if value.as_str() == Some("") => Ok(Page { items: items.clone(), next: None }),
        Some(value) => Ok(Page { items: items.clone(), next: Some(text(Some(value), 2_000)?) }),
    }
}

fn parse_source(value: &ComposioCalendarSource) -> Result<ComposioCalendarSource, String> {
    let bounded = aiden_json::to_value(value).map_err(|e| e.to_string())?;
    let read = object_ref(&bounded)?.clone();
    value_keys(&read, &["accountId", "calendarId", "labels"])?;
    let labels = object_ref(read.get("labels").unwrap_or(&Value::Null))?;
    value_keys(labels, &["providerLabel", "accountLabel", "resourceLabel"])?;
    Ok(ComposioCalendarSource {
        account_id: account_id(read.get("accountId"))?,
        calendar_id: calendar_id(read.get("calendarId"))?,
        labels: ScheduledTaskConnectorSourceLabels {
            provider_label: text(labels.get("providerLabel"), 500)?,
            account_label: text(labels.get("accountLabel"), 500)?,
            resource_label: text(labels.get("resourceLabel"), 500)?,
        },
    })
}

/// `parseComposioCalendarAccounts`.
pub fn parse_composio_calendar_accounts(value: &Value) -> Result<Vec<CalendarAccount>, String> {
    let data = action(value)?;
    no_partial(&data, false)?;
    let statuses = data
        .get("toolkit_connection_statuses")
        .and_then(Value::as_array)
        .ok_or_else(|| "Calendar account discovery was incomplete.".to_owned())?;
    if statuses.len() > LIMIT_ACCOUNTS {
        return fail("Calendar account discovery was incomplete.");
    }
    let mut matches = Vec::new();
    for value in statuses {
        let entry = object_ref(value)?;
        if let Some(toolkit) = entry.get("toolkit").and_then(Value::as_str)
            && !toolkit.is_empty()
            && toolkit.bytes().all(|byte| byte.is_ascii_alphabetic())
            && toolkit.eq_ignore_ascii_case("googlecalendar")
        {
            matches.push(entry.clone());
        }
    }
    if matches.len() != 1 {
        return fail("Calendar account discovery was ambiguous or incomplete.");
    }
    let status = &matches[0];
    no_partial(status, false)?;
    let active = status.get("has_active_connection").and_then(Value::as_bool);
    let Some(accounts) = status.get("accounts").and_then(Value::as_array) else {
        return fail("Calendar did not return its connected-account list.");
    };
    if active.is_none() || accounts.len() > LIMIT_ACCOUNTS {
        return fail("Calendar did not return its connected-account list.");
    }
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for value in accounts {
        let account = object_ref(value)?;
        no_partial(account, false)?;
        let id = account_id(account.get("id"))?;
        let state = text(account.get("status"), 100)?;
        if !seen.insert(id.clone()) {
            return fail("Calendar repeated or changed an account identity.");
        }
        if state != "ACTIVE" {
            continue;
        }
        let mut label = "Connected Calendar account".to_owned();
        if let Some(user_info) = account.get("user_info").filter(|value| *value != &Value::Null) {
            let info = object_ref(user_info)?;
            let email = info.get("email").and_then(Value::as_str).filter(|email| !js_trim(email).is_empty());
            let candidate = email.or_else(|| info.get("name").and_then(Value::as_str));
            if let Some(candidate) = candidate
                && !js_trim(candidate).is_empty()
            {
                label = display(Some(&Value::from(candidate.to_owned())), &label, 500)?;
            }
        }
        result.push(CalendarAccount { id, label });
    }
    if active != Some(!result.is_empty()) {
        return fail("Calendar account status changed during discovery.");
    }
    Ok(result)
}

/// One active Calendar account from discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarAccount {
    pub id: String,
    pub label: String,
}

async fn read_operation(
    port: &dyn ComposioCalendarReadPort,
    request: &ComposioCalendarRead,
    signal: &AbortSignal,
    budget: &mut ReadBudget,
) -> Result<Object, String> {
    build_composio_calendar_executor_request(request)?;
    let frozen = request.clone();
    signal.check()?;
    port.assert_current(&frozen, signal).await?;
    signal.check()?;
    let result = port.read(&frozen, signal).await?;
    signal.check()?;
    port.assert_current(&frozen, signal).await?;
    signal.check()?;
    let bounded = budget.bounded(&result)?;
    executor_result(&bounded, &frozen)
}

/// `discoverComposioCalendarSources`.
pub async fn discover_composio_calendar_sources(
    port: &dyn ComposioCalendarDiscoveryPort,
    signal: &AbortSignal,
    timeout_ms: Option<u64>,
) -> Result<Vec<ComposioCalendarSource>, String> {
    let timeout = validate_timeout(timeout_ms)?;
    with_deadline(signal, timeout, |current_signal| async move {
        let current_signal = &current_signal;
        let mut budget = ReadBudget::new();
        current_signal.check()?;
        port.assert_discovery_current(current_signal).await?;
        current_signal.check()?;
        let metadata = port.current_accounts(current_signal).await?;
        current_signal.check()?;
        port.assert_discovery_current(current_signal).await?;
        current_signal.check()?;
        let bounded_metadata = budget.bounded(&metadata)?;
        let active_accounts = parse_composio_calendar_accounts(&bounded_metadata)?;
        let mut result = Vec::new();
        for account in active_accounts {
            let mut token: Option<String> = None;
            let mut cursors = HashSet::new();
            let mut calendars = HashSet::new();
            for index in 0..LIMIT_PAGES {
                let request =
                    ComposioCalendarRead::ListCalendars { account_id: account.id.clone(), page_token: token.clone() };
                let response = read_operation(port, &request, current_signal, &mut budget).await?;
                let response_page = page(&Value::Object(response), 100, "listCalendars")?;
                for value in &response_page.items {
                    let calendar = object_ref(value)?;
                    let id = calendar_id(calendar.get("id"))?;
                    if !calendars.insert(id.clone()) {
                        return fail("Calendar repeated a source identity.");
                    }
                    if let Some(deleted) = calendar.get("deleted")
                        && !matches!(deleted, Value::Bool(_))
                    {
                        return fail_default();
                    }
                    if calendar.get("deleted") == Some(&Value::Bool(true)) {
                        continue;
                    }
                    let role = text(calendar.get("accessRole"), 100)?;
                    if !["reader", "writer", "owner"].contains(&role.as_str()) {
                        continue;
                    }
                    let resource_label = display(calendar.get("summary"), "Calendar", 500)?;
                    result.push(ComposioCalendarSource {
                        account_id: account.id.clone(),
                        calendar_id: id,
                        labels: ScheduledTaskConnectorSourceLabels {
                            provider_label: "Composio Calendar".to_owned(),
                            account_label: account.label.clone(),
                            resource_label,
                        },
                    });
                    if result.len() > LIMIT_CALENDARS {
                        return fail("Too many Calendar sources. Narrow the connected accounts.");
                    }
                }
                match response_page.next {
                    None => break,
                    Some(next) => {
                        if index + 1 == LIMIT_PAGES || cursors.contains(&next) {
                            return fail("Calendar source discovery was incomplete.");
                        }
                        cursors.insert(next.clone());
                        token = Some(next);
                    }
                }
            }
        }
        current_signal.check()?;
        port.assert_discovery_current(current_signal).await?;
        current_signal.check()?;
        Ok(result)
    })
    .await
}

fn date_only(value: Option<&Value>) -> Result<i64, String> {
    let text_value = text(value, 10)?;
    let bytes = text_value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[0..4].iter().any(|b| !b.is_ascii_digit())
        || bytes[5..7].iter().any(|b| !b.is_ascii_digit())
        || bytes[8..10].iter().any(|b| !b.is_ascii_digit())
    {
        return fail_default();
    }
    timestamp_value(Some(&Value::from(format!("{text_value}T00:00:00Z"))))
}

fn normalized_event(
    value: &Value,
    old_by_event: &HashMap<String, ComposioCalendarItem>,
    old_by_identity: &HashMap<String, ComposioCalendarItem>,
    expected: Option<&ComposioCalendarItem>,
) -> Result<Option<ComposioCalendarItem>, String> {
    let event = object_ref(value)?;
    no_partial(event, false)?;
    let event_id = text(event.get("id"), 500)?;
    if let Some(expected) = expected
        && event_id != expected.event_id
    {
        return fail("Calendar returned a different event.");
    }
    let status = text(event.get("status"), 100)?;
    if !["confirmed", "tentative", "cancelled"].contains(&status.as_str()) {
        return fail_default();
    }
    let series = match event.get("recurringEventId") {
        None => None,
        Some(value) => Some(text(Some(value), 500)?),
    };
    let original_value = match event.get("originalStartTime") {
        None => None,
        Some(value) => Some(object_ref(value)?.clone()),
    };
    let range = || -> Result<(&Object, &Object), String> {
        let side = |key| event.get(key).map_or_else(fail_default, object_ref);
        Ok((side("start")?, side("end")?))
    };
    // A cancelled event carries no usable range, so its range is never read.
    let dated = status != "cancelled" && {
        let (start, end) = range()?;
        start.contains_key("date") || end.contains_key("date")
    };
    let all_day = dated || original_value.as_ref().is_some_and(|value| value.contains_key("date"));
    if all_day {
        if expected.is_some() || old_by_event.contains_key(&event_id) {
            return fail("An observed timed Calendar event changed to an unsupported all-day event.");
        }
        if status != "cancelled" {
            let (start, end) = range()?;
            if start.contains_key("dateTime")
                || end.contains_key("dateTime")
                || date_only(end.get("date"))? <= date_only(start.get("date"))?
            {
                return fail_default();
            }
        }
        if let Some(original) = &original_value {
            if series.is_none() || original.contains_key("dateTime") {
                return fail_default();
            }
            date_only(original.get("date"))?;
        } else if series.is_some() {
            return fail_default();
        }
        return Ok(None);
    }
    let original = match &original_value {
        None => None,
        Some(value) => Some(timestamp_value(value.get("dateTime"))?),
    };
    if series.is_some() != original.is_some() {
        return fail("Calendar omitted an occurrence identity.");
    }
    let id = occurrence_id(&event_id, series.as_deref(), original);
    let old = old_by_identity.get(&id).or_else(|| old_by_event.get(&event_id));
    if let Some(expected) = expected
        && expected.id != id
        && (status != "cancelled" || series.is_some())
    {
        return fail("Calendar changed an occurrence identity.");
    }
    if let Some(old) = old
        && old.id != id
        && (status != "cancelled" || series.is_some())
    {
        return fail("Calendar changed an occurrence identity.");
    }
    if status == "cancelled" {
        let Some(old) = old else { return Ok(None) };
        let signature = if old.cancelled == Some(true) {
            old.signature.clone()
        } else {
            stringify(&Value::Array(vec![Value::from("cancelled"), Value::from(old.signature.clone())]))
        };
        return Ok(Some(ComposioCalendarItem {
            id: old.id.clone(),
            event_id,
            title: old.title.clone(),
            signature,
            starts_at: old.starts_at,
            cancelled: Some(true),
            recurring_event_id: old.recurring_event_id.clone(),
            original_starts_at: old.original_starts_at,
        }));
    }
    let (start, end) = range()?;
    let starts_at = timestamp_value(start.get("dateTime"))?;
    let ends_at = timestamp_value(end.get("dateTime"))?;
    if ends_at < starts_at {
        return fail_default();
    }
    let title = display(event.get("summary"), "Untitled event", 500)?;
    let location = match event.get("location") {
        None => String::new(),
        Some(value) if value.as_str() == Some("") => String::new(),
        Some(value) => text(Some(value), 2_000)?,
    };
    let signature = stringify(&Value::Array(vec![
        Value::from(title.clone()),
        Value::from(starts_at),
        Value::from(ends_at),
        Value::from(location),
        Value::from(status),
    ]));
    Ok(Some(ComposioCalendarItem {
        id,
        event_id,
        title,
        signature,
        starts_at: Some(starts_at),
        cancelled: None,
        recurring_event_id: series,
        original_starts_at: original,
    }))
}

/// `parseComposioCalendarBaseline`.
pub fn parse_composio_calendar_baseline(value: &Value) -> Option<ComposioCalendarBaseline> {
    let bounded = copy_bounded(value, BoundedBounds::new(24_000, 5, 4 * 1024 * 1024))?;
    let record = bounded.as_object()?;
    let keys: Vec<&str> = record.keys().map(String::as_str).collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    if sorted != ["accountId", "calendarId", "items", "version"] {
        return None;
    }
    if record.get("version").and_then(Value::as_i64) != Some(1) {
        return None;
    }
    let items_value = record.get("items")?.as_array()?;
    if items_value.len() > LIMIT_HISTORY {
        return None;
    }
    let account = account_id(record.get("accountId")).ok()?;
    let calendar = calendar_id(record.get("calendarId")).ok()?;
    let mut ids = HashSet::new();
    let mut event_ids = HashSet::new();
    let mut items = Vec::with_capacity(items_value.len());
    for value in items_value {
        let item = value.as_object()?;
        let keys: Vec<&str> = item.keys().map(String::as_str).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        if sorted.iter().any(|key| {
            !["cancelled", "eventId", "id", "originalStartsAt", "recurringEventId", "signature", "startsAt", "title"]
                .contains(key)
        }) || !["eventId", "id", "signature", "startsAt", "title"].iter().all(|key| sorted.contains(key))
        {
            return None;
        }
        let event_id = text(item.get("eventId"), 500).ok()?;
        let series = match item.get("recurringEventId") {
            None => None,
            Some(value) => Some(text(Some(value), 500).ok()?),
        };
        let original = match item.get("originalStartsAt") {
            None => None,
            Some(value) => Some(value.as_i64()?),
        };
        if series.is_some() != original.is_some() {
            return None;
        }
        let starts_at = item.get("startsAt")?.as_i64()?;
        if let Some(cancelled) = item.get("cancelled")
            && !matches!(cancelled, Value::Bool(_))
        {
            return None;
        }
        let id = text(item.get("id"), 500).ok()?;
        if id != occurrence_id(&event_id, series.as_deref(), original)
            || !ids.insert(id.clone())
            || !event_ids.insert(event_id.clone())
        {
            return None;
        }
        let cancelled = item.get("cancelled").and_then(Value::as_bool);
        items.push(ComposioCalendarItem {
            id,
            event_id,
            title: text(item.get("title"), 500).ok()?,
            signature: text(item.get("signature"), 10_000).ok()?,
            starts_at: Some(starts_at),
            cancelled,
            recurring_event_id: series,
            original_starts_at: original,
        });
    }
    Some(ComposioCalendarBaseline { version: 1, account_id: account, calendar_id: calendar, items })
}

/// `normalizeComposioCalendarEventGet`.
pub fn normalize_composio_calendar_event_get(
    reply: &Value,
    request: &ComposioCalendarRead,
    expected: &ComposioCalendarItem,
) -> Result<ComposioCalendarItem, String> {
    let ComposioCalendarRead::GetEvent { event_id, .. } = request else {
        return fail("Calendar GET did not request the observed event.");
    };
    if event_id != &expected.event_id {
        return fail("Calendar GET did not request the observed event.");
    }
    let response = executor_result(reply, request)?;
    let mut old_by_event = HashMap::new();
    old_by_event.insert(expected.event_id.clone(), expected.clone());
    let mut old_by_identity = HashMap::new();
    old_by_identity.insert(expected.id.clone(), expected.clone());
    let item = normalized_event(&Value::Object(response), &old_by_event, &old_by_identity, Some(expected))?
        .ok_or_else(|| "Calendar GET did not return the observed timed occurrence.".to_owned())?;
    Ok(item)
}

/// Result of [`read_composio_calendar_watch`].
#[derive(Debug, Clone, PartialEq)]
pub struct ComposioCalendarWatchRead {
    pub items: Vec<ComposioCalendarItem>,
    pub baseline: ComposioCalendarBaseline,
    pub changes: Vec<ConnectorWatchChange>,
}

/// `readComposioCalendarWatch`.
pub async fn read_composio_calendar_watch(
    binding: &ComposioCalendarSource,
    condition: &ComposioCalendarCondition,
    previous: Option<&ComposioCalendarBaseline>,
    port: &dyn ComposioCalendarReadPort,
    now: i64,
    signal: &AbortSignal,
    timeout_ms: Option<u64>,
) -> Result<ComposioCalendarWatchRead, String> {
    let timeout = validate_timeout(timeout_ms)?;
    with_deadline(signal, timeout, |current| async move {
        let signal = &current;
        let source = parse_source(binding)?;
        if now.unsigned_abs() > 8_640_000_000_000_000 {
            return fail("Choose a Calendar window between 15 minutes and a day.");
        }
        if !(15..=1_440).contains(&condition.look_ahead_minutes) {
            return fail("Choose a Calendar window between 15 minutes and a day.");
        }
        let timezone = zone(Some(&Value::from(condition.timezone.clone())))?;
        let end = now
            .checked_add(condition.look_ahead_minutes * 60_000)
            .ok_or_else(|| "Calendar returned incomplete or unsupported data.".to_owned())?;
        let before = match previous {
            None => None,
            Some(previous) => {
                let value = aiden_json::to_value(previous).map_err(|e| e.to_string())?;
                let parsed = parse_composio_calendar_baseline(&value);
                match parsed {
                    Some(parsed)
                        if parsed.account_id == source.account_id && parsed.calendar_id == source.calendar_id =>
                    {
                        Some(parsed)
                    }
                    _ => return fail("The Calendar history belongs to a different or invalid source."),
                }
            }
        };
        let old_by_identity: HashMap<String, ComposioCalendarItem> = before
            .as_ref()
            .map(|before| before.items.iter().map(|item| (item.id.clone(), item.clone())).collect())
            .unwrap_or_default();
        let old_by_event: HashMap<String, ComposioCalendarItem> = before
            .as_ref()
            .map(|before| before.items.iter().map(|item| (item.event_id.clone(), item.clone())).collect())
            .unwrap_or_default();
        let mut items: Vec<ComposioCalendarItem> = Vec::new();
        let mut received = HashSet::new();
        let mut identities = HashSet::new();
        let mut cursors = HashSet::new();
        let mut token: Option<String> = None;
        let mut event_count = 0usize;
        let mut budget = ReadBudget::new();
        let add = |items: &mut Vec<ComposioCalendarItem>,
                   identities: &mut HashSet<String>,
                   item: ComposioCalendarItem|
         -> Result<(), String> {
            if identities.contains(&item.id) || items.len() >= LIMIT_ITEMS {
                return fail("Calendar repeated an occurrence or exceeded this check's item limit.");
            }
            identities.insert(item.id.clone());
            items.push(item);
            Ok(())
        };
        for index in 0..LIMIT_PAGES {
            let request = ComposioCalendarRead::ListEvents {
                account_id: source.account_id.clone(),
                calendar_id: source.calendar_id.clone(),
                time_min: js_iso_string(now),
                time_max: js_iso_string(end),
                timezone: timezone.clone(),
                page_token: token.clone(),
            };
            let response = read_operation(port, &request, signal, &mut budget).await?;
            let response_page = page(&Value::Object(response), 50, "listEvents")?;
            event_count += response_page.items.len();
            if event_count > LIMIT_ITEMS {
                return fail_default();
            }
            for value in &response_page.items {
                let event_id = text(object_ref(value)?.get("id"), 500)?;
                if !received.insert(event_id) {
                    return fail("Calendar repeated an event across pages.");
                }
                let item = normalized_event(value, &old_by_event, &old_by_identity, None)?;
                if let Some(item) = item
                    && (item.cancelled == Some(true)
                        || old_by_identity.contains_key(&item.id)
                        || item.starts_at.is_some_and(|starts| starts >= now && starts < end))
                {
                    add(&mut items, &mut identities, item)?;
                }
            }
            match response_page.next {
                None => break,
                Some(next) => {
                    if index + 1 == LIMIT_PAGES || cursors.contains(&next) {
                        return fail("Calendar event pagination was incomplete.");
                    }
                    cursors.insert(next.clone());
                    token = Some(next);
                }
            }
        }
        let missing: Vec<ComposioCalendarItem> = before
            .as_ref()
            .map(|before| {
                before
                    .items
                    .iter()
                    .filter(|item| {
                        item.cancelled != Some(true)
                            && item.starts_at.is_some_and(|starts| starts >= now)
                            && !identities.contains(&item.id)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if missing.len() > LIMIT_GETS {
            return fail("Too many changed Calendar occurrences to check safely at once.");
        }
        for old in missing {
            let request = ComposioCalendarRead::GetEvent {
                account_id: source.account_id.clone(),
                calendar_id: source.calendar_id.clone(),
                event_id: old.event_id.clone(),
                timezone: timezone.clone(),
            };
            let response = read_operation(port, &request, signal, &mut budget).await?;
            let item = normalized_event(&Value::Object(response), &old_by_event, &old_by_identity, Some(&old))?
                .ok_or_else(|| "Calendar returned incomplete or unsupported data.".to_owned())?;
            add(&mut items, &mut identities, item)?;
        }
        let scheduled_before = before.as_ref().map(|before| ScheduleWatchBaseline {
            kind: "calendar".to_owned(),
            items: before.items.iter().map(ComposioCalendarItem::as_watch_item).collect(),
        });
        let after_watch: Vec<ConnectorWatchItem> = items.iter().map(ComposioCalendarItem::as_watch_item).collect();
        let (compared_baseline, compared_changes) =
            compare_imcp_watch("calendar", scheduled_before.as_ref(), &after_watch, now).map_err(|error| error.0)?;
        // Rebuild the Calendar baseline with its full occurrence fields.
        let mut by_id: HashMap<String, ComposioCalendarItem> = HashMap::new();
        for item in before.as_ref().map(|before| before.items.as_slice()).unwrap_or_default() {
            by_id.insert(item.id.clone(), item.clone());
        }
        for item in &items {
            by_id.insert(item.id.clone(), item.clone());
        }
        let baseline_items: Vec<ComposioCalendarItem> =
            compared_baseline.items.iter().filter_map(|item| by_id.get(&item.id).cloned()).collect();
        let baseline_value = Value::Object({
            let mut object = Object::new();
            object.insert("version", Value::from(1));
            object.insert("accountId", Value::from(source.account_id.clone()));
            object.insert("calendarId", Value::from(source.calendar_id.clone()));
            object.insert("items", aiden_json::to_value(&baseline_items).map_err(|e| e.to_string())?);
            object
        });
        let baseline = parse_composio_calendar_baseline(&baseline_value)
            .ok_or_else(|| "Calendar history exceeded its safe limit.".to_owned())?;
        signal.check()?;
        Ok(ComposioCalendarWatchRead { items, baseline, changes: compared_changes })
    })
    .await
}

impl From<ComposioCalendarBaseline> for BotConnectorWatchBaseline {
    fn from(value: ComposioCalendarBaseline) -> Self {
        Self::Calendar(value)
    }
}
