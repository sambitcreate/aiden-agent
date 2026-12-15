//! Calendar watch call policy and curated request validation
//! (`main/services/bot-routine-events/connector-calendar-policy.ts`,
//! `connector-watch-composio.ts`, `connector-source-admission.ts`).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use aiden_bots::capability::shared::bot_capability_facts_fingerprint;
use aiden_bots::mcp_inventory::bot_composio_service_descriptor;
use aiden_bots::runtime_authority::BotRuntimeConnectionAuthority;
use aiden_bots::tool_authority::bot_mcp_live_tool_grant_facts;
use regex::Regex;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const COMPOSIO_SERVICE_SERVER_ID: &str = "preset-composio";
const COMPOSIO_SERVICE_ACCESS_IDENTITY: &str = "composio-service-v1";
const LIST_CALENDARS: &str = "GOOGLECALENDAR_LIST_CALENDARS";
const LIST_EVENTS: &str = "GOOGLECALENDAR_EVENTS_LIST";
const GET_EVENT: &str = "GOOGLECALENDAR_EVENTS_GET";
const EVENT_FIELDS: &str =
    "items(id,status,summary,location,start,end,recurringEventId,originalStartTime),nextPageToken";
const DAY_MS: i64 = 86_400_000;

static SESSION_ID_PATTERN: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[-A-Za-z0-9._:]+$").ok());
static CONNECTION_HASH: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[a-f0-9]{64}$").ok());

/// `composioSourceConnection`: the host-attested single-service connection.
pub fn composio_source_connection(
    server_id: &str,
    connection_fingerprint: &str,
) -> Option<BotRuntimeConnectionAuthority> {
    if server_id != COMPOSIO_SERVICE_SERVER_ID
        || !CONNECTION_HASH.as_ref().is_some_and(|pattern| pattern.is_match(connection_fingerprint))
    {
        return None;
    }
    let tool = bot_mcp_live_tool_grant_facts(&bot_composio_service_descriptor())?;
    let tools = vec![tool];
    let toolset_input = json!(
        tools
            .iter()
            .map(|tool| json!({ "name": tool.name, "exactFingerprint": tool.exact_fingerprint }))
            .collect::<Vec<_>>()
    );
    let toolset_fingerprint = bot_capability_facts_fingerprint(&toolset_input);
    let exact_input = json!({
        "connectionFingerprint": connection_fingerprint,
        "toolsetFingerprint": toolset_fingerprint,
        "accessIdentity": COMPOSIO_SERVICE_ACCESS_IDENTITY,
    });
    let exact_fingerprint = bot_capability_facts_fingerprint(&exact_input);
    Some(BotRuntimeConnectionAuthority {
        source_id: server_id.to_owned(),
        connection_fingerprint: connection_fingerprint.to_owned(),
        toolset_fingerprint,
        exact_fingerprint,
        tools,
    })
}

fn parse_timestamp(value: &Value) -> Option<i64> {
    let text = value.as_str()?;
    if text.is_empty() || text.len() > 100 || text.chars().any(|c| c.is_control()) {
        return None;
    }
    let parsed = OffsetDateTime::parse(text, &Rfc3339).ok()?;
    Some(parsed.unix_timestamp() * 1000 + i64::from(parsed.millisecond()))
}

fn valid_text(value: &Value, max: usize) -> Option<String> {
    let text = value.as_str()?;
    if text.trim().is_empty() || text.len() > max || text.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(text.to_owned())
}

fn valid_calendar_id(value: &Value) -> Option<String> {
    let id = valid_text(value, 500)?;
    if id != id.trim() || id.eq_ignore_ascii_case("primary") || id.starts_with("ca_") {
        return None;
    }
    Some(id)
}

fn valid_timezone(value: &Value) -> Option<String> {
    let zone = valid_text(value, 100)?;
    if zone.contains('/')
        || zone == "UTC"
        || zone.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '+' || c == '-')
    {
        Some(zone)
    } else {
        None
    }
}

fn exact_keys(object: &Map<String, Value>, allowed: &[&str]) -> bool {
    object.keys().all(|key| allowed.contains(&key.as_str()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CalendarRead {
    ListCalendars {
        account_id: String,
        page_token: Option<String>,
    },
    ListEvents {
        account_id: String,
        calendar_id: String,
        time_min: String,
        time_max: String,
        timezone: String,
        page_token: Option<String>,
    },
    GetEvent {
        account_id: String,
        calendar_id: String,
        event_id: String,
        timezone: String,
    },
}

/// `buildComposioCalendarExecutorRequest` for the read kinds listCalendars/listEvents/getEvent.
pub fn build_composio_calendar_executor_request_value(value: &Value) -> Option<Value> {
    let read = value.as_object()?;
    let account_id = valid_text(read.get("accountId")?, 256)?;
    let read = match read.get("kind")?.as_str()? {
        "listCalendars" => {
            if !exact_keys(read, &["kind", "accountId", "pageToken"]) {
                return None;
            }
            CalendarRead::ListCalendars {
                account_id,
                page_token: read.get("pageToken").and_then(|v| valid_text(v, 2_000)),
            }
        }
        "listEvents" => {
            if !exact_keys(read, &["kind", "accountId", "calendarId", "timeMin", "timeMax", "timezone", "pageToken"]) {
                return None;
            }
            let start = parse_timestamp(read.get("timeMin")?)?;
            let end = parse_timestamp(read.get("timeMax")?)?;
            if end <= start || end - start > DAY_MS {
                return None;
            }
            CalendarRead::ListEvents {
                account_id,
                calendar_id: valid_calendar_id(read.get("calendarId")?)?,
                time_min: read.get("timeMin")?.as_str()?.to_owned(),
                time_max: read.get("timeMax")?.as_str()?.to_owned(),
                timezone: valid_timezone(read.get("timezone")?)?,
                page_token: read.get("pageToken").and_then(|v| valid_text(v, 2_000)),
            }
        }
        "getEvent" => {
            if !exact_keys(read, &["kind", "accountId", "calendarId", "eventId", "timezone"]) {
                return None;
            }
            CalendarRead::GetEvent {
                account_id,
                calendar_id: valid_calendar_id(read.get("calendarId")?)?,
                event_id: valid_text(read.get("eventId")?, 500)?,
                timezone: valid_timezone(read.get("timezone")?)?,
            }
        }
        _ => return None,
    };
    let (tool_slug, mut args) = match &read {
        CalendarRead::ListCalendars { page_token, .. } => {
            let mut args = Map::new();
            args.insert("max_results".into(), json!(100));
            if let Some(page_token) = page_token {
                args.insert("page_token".into(), json!(page_token));
            }
            (LIST_CALENDARS, args)
        }
        CalendarRead::ListEvents { calendar_id, time_min, time_max, timezone, page_token, .. } => {
            let mut args = Map::new();
            args.insert("calendarId".into(), json!(calendar_id));
            args.insert("timeMin".into(), json!(time_min));
            args.insert("timeMax".into(), json!(time_max));
            args.insert("timeZone".into(), json!(timezone));
            args.insert("singleEvents".into(), json!(true));
            args.insert("showDeleted".into(), json!(true));
            args.insert("maxResults".into(), json!(50));
            args.insert("fields".into(), json!(EVENT_FIELDS));
            if let Some(page_token) = page_token {
                args.insert("pageToken".into(), json!(page_token));
            }
            (LIST_EVENTS, args)
        }
        CalendarRead::GetEvent { calendar_id, event_id, timezone, .. } => {
            let mut args = Map::new();
            args.insert("calendar_id".into(), json!(calendar_id));
            args.insert("event_id".into(), json!(event_id));
            args.insert("time_zone".into(), json!(timezone));
            (GET_EVENT, args)
        }
    };
    let mut tool = Map::new();
    tool.insert("tool_slug".into(), json!(tool_slug));
    tool.insert("arguments".into(), Value::Object(std::mem::take(&mut args)));
    tool.insert(
        "account".into(),
        json!(match &read {
            CalendarRead::ListCalendars { account_id, .. }
            | CalendarRead::ListEvents { account_id, .. }
            | CalendarRead::GetEvent { account_id, .. } => account_id.clone(),
        }),
    );
    Some(json!({ "tools": [Value::Object(tool)], "sync_response_to_workbench": false }))
}

/// `buildComposioCalendarExecutorRequest` taking a JSON read object.
pub fn build_composio_calendar_executor_request(read: &Value) -> Option<Value> {
    build_composio_calendar_executor_request_value(read)
}

fn deep_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(key, value)| b.get(key).is_some_and(|other| deep_equal(value, other)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| deep_equal(x, y))
        }
        _ => left == right,
    }
}

/// `calendarWatchCallAllowed`.
pub fn calendar_watch_call_allowed(restriction: &Value, input: &Value, now: i64) -> bool {
    let Some(binding) = restriction.get("binding") else { return false };
    let Some(condition) = restriction.get("condition") else { return false };
    if binding.get("adapter").and_then(Value::as_str) != Some("composio-calendar-v1")
        || condition.get("kind").and_then(Value::as_str) != Some("calendar")
    {
        return false;
    }
    let Some(call) = input.as_object() else { return false };
    if call.get("action").and_then(Value::as_str) == Some("describe") {
        return call.len() == 1;
    }
    if call.get("action").and_then(Value::as_str) != Some("call")
        || call.get("tool").and_then(Value::as_str) != Some("COMPOSIO_MULTI_EXECUTE_TOOL")
    {
        return false;
    }
    let mut keys: Vec<&str> = call.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if keys != ["action", "arguments", "tool"] {
        return false;
    }
    let Some(args) = call.get("arguments").and_then(Value::as_object) else { return false };
    let Some(tools) = args.get("tools").and_then(Value::as_array) else { return false };
    if tools.len() != 1 {
        return false;
    }
    let Some(item) = tools[0].as_object() else { return false };
    let Some(params) = item.get("arguments").and_then(Value::as_object) else { return false };
    if item.get("account").and_then(Value::as_str) != binding.get("accountId").and_then(Value::as_str) {
        return false;
    }
    let binding_calendar = binding.get("calendarId").and_then(Value::as_str).unwrap_or("");
    let Some(binding_account) = binding.get("accountId").and_then(Value::as_str) else { return false };
    let timezone = condition.get("timezone").and_then(Value::as_str).unwrap_or("");
    let look_ahead_minutes = condition.get("lookAheadMinutes").and_then(Value::as_i64).unwrap_or(0);
    let slug = item.get("tool_slug").and_then(Value::as_str).unwrap_or("");
    let read = match slug {
        LIST_EVENTS => {
            let (Some(time_min), Some(time_max), Some(calendar_id), Some(time_zone)) = (
                params.get("timeMin").and_then(Value::as_str),
                params.get("timeMax").and_then(Value::as_str),
                params.get("calendarId").and_then(Value::as_str),
                params.get("timeZone").and_then(Value::as_str),
            ) else {
                return false;
            };
            if calendar_id != binding_calendar || time_zone != timezone {
                return false;
            }
            let Some(from) = parse_timestamp(&json!(time_min)) else { return false };
            let Some(to) = parse_timestamp(&json!(time_max)) else { return false };
            if from < now - 60_000 || to > now + look_ahead_minutes * 60_000 {
                return false;
            }
            let page_token = params.get("pageToken").filter(|v| v.is_string()).and_then(Value::as_str);
            let mut read = Map::new();
            read.insert("kind".into(), json!("listEvents"));
            read.insert("accountId".into(), json!(binding_account));
            read.insert("calendarId".into(), json!(binding_calendar));
            read.insert("timeMin".into(), json!(time_min));
            read.insert("timeMax".into(), json!(time_max));
            read.insert("timezone".into(), json!(timezone));
            if let Some(token) = page_token {
                read.insert("pageToken".into(), json!(token));
            }
            Value::Object(read)
        }
        GET_EVENT => {
            let (Some(calendar_id), Some(time_zone), Some(event_id)) = (
                params.get("calendar_id").and_then(Value::as_str),
                params.get("time_zone").and_then(Value::as_str),
                params.get("event_id").and_then(Value::as_str),
            ) else {
                return false;
            };
            if calendar_id != binding_calendar || time_zone != timezone {
                return false;
            }
            json!({
                "kind": "getEvent",
                "accountId": binding_account,
                "calendarId": binding_calendar,
                "eventId": event_id,
                "timezone": timezone,
            })
        }
        _ => return false,
    };
    let Some(expected) = build_composio_calendar_executor_request(&read) else { return false };
    let mut body = args.clone();
    if let Some(session_id) = body.remove("session_id") {
        let Some(session_id) = session_id.as_str() else { return false };
        if session_id.len() > 500 || !SESSION_ID_PATTERN.as_ref().is_some_and(|pattern| pattern.is_match(session_id)) {
            return false;
        }
    }
    deep_equal(&Value::Object(body), &expected)
}

/// helper: a validate-time set of allowed keys (for tests).
pub fn allowed_keys_match(keys: &[&str], allowed: &[&str]) -> bool {
    let set: BTreeSet<&str> = keys.iter().copied().collect();
    set.len() == keys.len() && keys.iter().all(|key| allowed.contains(key))
}
