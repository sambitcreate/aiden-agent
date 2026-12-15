//! Model-facing allowance for the same closed Calendar read translation
//! (`main/services/bot-routine-events/connector-calendar-policy.ts`).

use aiden_json::Value;
use aiden_schedule::trigger::ConnectorWatchCondition;

use crate::connector_watch_composio::{ComposioCalendarRead, build_composio_calendar_executor_request};
use crate::runtime_scope::BotConnectorExecutionRestriction;
use crate::util::canonical_json;

/// `calendarWatchCallAllowed`.
pub fn calendar_watch_call_allowed(restriction: &BotConnectorExecutionRestriction, input: &Value, now: i64) -> bool {
    let binding = &restriction.binding;
    let Some(ConnectorWatchCondition::Calendar { look_ahead_minutes, timezone }) = &restriction.condition else {
        return false;
    };
    if !binding.is_calendar() {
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
    let keys: Vec<&str> = call.keys().map(String::as_str).collect();
    let mut sorted = keys;
    sorted.sort_unstable();
    if sorted != ["action", "arguments", "tool"] {
        return false;
    }
    let Some(args) = call.get("arguments").and_then(Value::as_object) else { return false };
    let Some(tools) = args.get("tools").and_then(Value::as_array) else { return false };
    if tools.len() != 1 {
        return false;
    }
    let Some(item) = tools[0].as_object() else { return false };
    let Some(params) = item.get("arguments").and_then(Value::as_object) else { return false };
    let expected_account = binding.account_id.as_deref().unwrap_or_default();
    let expected_calendar = binding.calendar_id.as_deref().unwrap_or_default();
    if item.get("account").and_then(Value::as_str) != Some(expected_account) {
        return false;
    }
    let read = match item.get("tool_slug").and_then(Value::as_str) {
        Some("GOOGLECALENDAR_EVENTS_LIST") => {
            let Some(time_min) = params.get("timeMin").and_then(Value::as_str) else { return false };
            let Some(time_max) = params.get("timeMax").and_then(Value::as_str) else { return false };
            if params.get("calendarId").and_then(Value::as_str) != Some(expected_calendar)
                || params.get("timeZone").and_then(Value::as_str) != Some(timezone.as_str())
            {
                return false;
            }
            let (Ok(from), Ok(to)) = (
                crate::connector_watch_imcp::parse_instant(time_min),
                crate::connector_watch_imcp::parse_instant(time_max),
            ) else {
                return false;
            };
            if from < now - 60_000 || to > now + i64::from(*look_ahead_minutes) * 60_000 {
                return false;
            }
            ComposioCalendarRead::ListEvents {
                account_id: expected_account.to_owned(),
                calendar_id: expected_calendar.to_owned(),
                time_min: time_min.to_owned(),
                time_max: time_max.to_owned(),
                timezone: timezone.clone(),
                page_token: params.get("pageToken").and_then(Value::as_str).map(str::to_owned),
            }
        }
        Some("GOOGLECALENDAR_EVENTS_GET") => {
            if params.get("calendar_id").and_then(Value::as_str) != Some(expected_calendar)
                || params.get("time_zone").and_then(Value::as_str) != Some(timezone.as_str())
            {
                return false;
            }
            let Some(event_id) = params.get("event_id").and_then(Value::as_str) else { return false };
            ComposioCalendarRead::GetEvent {
                account_id: expected_account.to_owned(),
                calendar_id: expected_calendar.to_owned(),
                event_id: event_id.to_owned(),
                timezone: timezone.clone(),
            }
        }
        _ => return false,
    };
    let mut body = args.clone();
    if let Some(session_id) = body.remove("session_id") {
        let Some(session_id) = session_id.as_str() else { return false };
        if session_id.len() > 500
            || session_id.is_empty()
            || !session_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        {
            return false;
        }
    }
    let Ok(expected) = build_composio_calendar_executor_request(&read) else { return false };
    canonical_json(&Value::Object(body)) == canonical_json(&expected)
}
