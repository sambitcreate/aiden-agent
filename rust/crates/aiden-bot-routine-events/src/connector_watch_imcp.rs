//! Offline, source-verified iMCP watch adapters (`main/services/bot-routine-events/connector-watch-imcp.ts`).

use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use aiden_json::{Object, Value};
use async_trait::async_trait;
use icu_normalizer::ComposingNormalizer;
use regex::Regex;

use crate::util::{AbortSignal, BoundedBounds, compare_js, copy_bounded, js_trim, stringify, utf16_len};

pub use aiden_schedule::connector_trigger::{
    ConnectorWatchBaseline, ConnectorWatchChange, ConnectorWatchItem, compare_imcp_watch,
};

/// Tools an iMCP watch can call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImcpWatchTool {
    MailMailboxesList,
    MailMessagesSearch,
    CalendarsList,
    EventsFetch,
}

impl ImcpWatchTool {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MailMailboxesList => "mail_mailboxes_list",
            Self::MailMessagesSearch => "mail_messages_search",
            Self::CalendarsList => "calendars_list",
            Self::EventsFetch => "events_fetch",
        }
    }
}

/// `ImcpWatchPort`.
#[async_trait]
pub trait ImcpWatchPort: Send + Sync {
    async fn assert_eligible(&self, tool: ImcpWatchTool, signal: &AbortSignal) -> Result<(), String>;
    async fn call(&self, tool: ImcpWatchTool, args: Value, signal: &AbortSignal) -> Result<Value, String>;
}

const MAX_ITEMS: usize = 250;
const MAX_PAGES: usize = 5;
const PAGE_SIZE: usize = 50;
const MAX_CALENDARS_OR_MAILBOXES: usize = 500;
const TIMEOUT_MS: u64 = 15_000;
const DAY: i64 = 86_400_000;
const JSON_BOUNDS: BoundedBounds = BoundedBounds::new(10_000, 16, 256 * 1024);

fn object_ref(value: &Value) -> Result<&Object, String> {
    value.as_object().ok_or_else(|| "The connector returned an unexpected result.".to_owned())
}

fn bounded(value: &Value) -> Result<Value, String> {
    copy_bounded(value, JSON_BOUNDS).ok_or_else(|| "The connector result is too large or incomplete.".to_owned())
}

fn deep_equal(left: &Value, right: &Value) -> bool {
    crate::util::canonical_json(left) == crate::util::canonical_json(right)
}

/// Accept bounded raw JSON or one complete MCP JSON envelope; reject conflicting representations.
pub fn connector_watch_json(value: &Value) -> Result<Value, String> {
    let result = bounded(value)?;
    if result.is_array() {
        return Ok(result);
    }
    let envelope = object_ref(&result)?;
    if let Some(is_error) = envelope.get("isError")
        && !matches!(is_error, Value::Bool(_))
    {
        return Err("The connector returned an invalid error state.".to_owned());
    }
    if envelope.get("isError") == Some(&Value::Bool(true)) {
        return Err("The connector read failed.".to_owned());
    }
    let mut content: Option<Value> = None;
    if let Some(raw_content) = envelope.get("content") {
        let items = raw_content
            .as_array()
            .ok_or_else(|| "The connector did not return one complete JSON result.".to_owned())?;
        if items.len() != 1 {
            return Err("The connector did not return one complete JSON result.".to_owned());
        }
        let part = object_ref(&items[0])?;
        if part.get("type").and_then(Value::as_str) != Some("text") {
            return Err("The connector did not return JSON.".to_owned());
        }
        let text =
            part.get("text").and_then(Value::as_str).ok_or_else(|| "The connector did not return JSON.".to_owned())?;
        let parsed =
            aiden_json::parse(text).map_err(|_| "The connector returned incomplete or excessive JSON.".to_owned())?;
        let parsed = bounded(&parsed).map_err(|_| "The connector returned incomplete or excessive JSON.".to_owned())?;
        content = Some(parsed);
    }
    if let Some(structured) = envelope.get("structuredContent") {
        if let Some(content) = &content
            && !deep_equal(content, structured)
        {
            return Err("The connector returned conflicting JSON results.".to_owned());
        }
        return Ok(structured.clone());
    }
    if let Some(content) = content {
        return Ok(content);
    }
    if envelope.contains_key("isError") {
        return Err("The connector returned no result.".to_owned());
    }
    Ok(result)
}

fn text(value: Option<&Value>, limit: usize, allow_empty: bool) -> Result<String, String> {
    let Some(value) = value.and_then(Value::as_str) else {
        return Err("The connector returned an invalid item.".to_owned());
    };
    if (!allow_empty && js_trim(value).is_empty()) || utf16_len(value) > limit {
        return Err("The connector returned an invalid item.".to_owned());
    }
    Ok(value.to_owned())
}

fn nullable_text(value: Option<&Value>, limit: usize) -> Result<Option<String>, String> {
    match value {
        Some(Value::Null) => Ok(None),
        Some(_) => Ok(Some(text(value, limit, true)?)),
        None => Err("The connector returned an invalid item.".to_owned()),
    }
}

fn nfc(text: &str) -> String {
    ComposingNormalizer::new_nfc().normalize(text).into_owned()
}

fn calendar_name_key(value: &str) -> String {
    nfc(&nfc(value).to_lowercase())
}

fn same_calendar_text(left: Option<&Value>, right: &str) -> bool {
    left.and_then(Value::as_str).is_some_and(|left| nfc(left) == nfc(right))
}

/// What `timestamp` refuses in an instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstantFault {
    /// Not `YYYY-MM-DDThh:mm:ss[.fff]` with `Z` or a numeric offset.
    Shape,
    /// A day, clock time or offset that doesn't exist.
    Range,
}

/// `timestamp`: an ISO instant with an explicit offset, as Unix milliseconds.
pub(crate) fn parse_instant(source: &str) -> Result<i64, InstantFault> {
    static SHAPE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(
            r"^([0-9]{4})-([0-9]{2})-([0-9]{2})T([0-9]{2}):([0-9]{2}):([0-9]{2})(?:\.([0-9]{1,3}))?(?:Z|([+-])([0-9]{2}):([0-9]{2}))$",
        )
        .ok()
    });
    let parts = SHAPE.as_ref().and_then(|shape| shape.captures(source)).ok_or(InstantFault::Shape)?;
    let number = |index: usize| parts.get(index).and_then(|part| part.as_str().parse::<i64>().ok()).unwrap_or(0);
    let [year, month, day, hour, minute, second] = [1, 2, 3, 4, 5, 6].map(number);
    let (offset_hour, offset_minute) = (number(9), number(10));
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    if !(1..=days_in_month).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
        || offset_hour > 23
        || offset_minute > 59
    {
        return Err(InstantFault::Range);
    }
    let millis = parts.get(7).map_or(0, |fraction| {
        let digits = fraction.as_str();
        number(7) * [100, 10, 1].get(digits.len() - 1).copied().unwrap_or(1)
    });
    let offset = offset_hour * 60 + offset_minute;
    let offset = if parts.get(8).is_some_and(|sign| sign.as_str() == "-") { -offset } else { offset };
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let minutes = days * 1_440 + hour * 60 + minute - offset;
    Ok((minutes * 60 + second) * 1_000 + millis)
}

/// The instant of one connector field.
fn timestamp(value: Option<&Value>) -> Result<i64, String> {
    parse_instant(&text(value, 100, false)?).map_err(|fault| {
        match fault {
            InstantFault::Shape => "The connector returned a time without a valid timezone.",
            InstantFault::Range => "The connector returned an invalid time.",
        }
        .to_owned()
    })
}

/// `new Date(ms).toISOString()`.
pub fn js_iso_string(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z", rem / 3600, (rem % 3600) / 60, rem % 60)
}

fn sorted_items(mut items: Vec<ConnectorWatchItem>, maximum: usize) -> Result<Vec<ConnectorWatchItem>, String> {
    let mut ids: HashSet<&str> = HashSet::with_capacity(items.len());
    if items.len() > maximum {
        return Err("The connector result is too large or has duplicate identities.".to_owned());
    }
    for item in &items {
        if !ids.insert(item.id.as_str()) {
            return Err("The connector result is too large or has duplicate identities.".to_owned());
        }
    }
    items.sort_by(|a, b| compare_js(&a.id, &b.id));
    Ok(items)
}

fn graph(value: &Value, key: &str, maximum: usize, extra_keys: &[&str]) -> Result<Vec<Value>, String> {
    let result = object_ref(value)?;
    let mut keys: Vec<&str> = if key == "@graph" {
        vec!["@context", "@graph"]
    } else {
        let mut keys = vec!["@context", "@type", "itemListElement"];
        keys.extend_from_slice(extra_keys);
        keys
    };
    keys.sort_unstable();
    if result.keys().any(|field| !keys.contains(&field.as_str())) {
        return Err("The connector returned an unsupported list contract.".to_owned());
    }
    if result.get("@context").and_then(Value::as_str) != Some("https://schema.org")
        || (key == "itemListElement" && result.get("@type").and_then(Value::as_str) != Some("ItemList"))
    {
        return Err("The connector returned an incomplete or excessive list.".to_owned());
    }
    let Some(items) = result.get(key).and_then(Value::as_array) else {
        return Err("The connector returned an incomplete or excessive list.".to_owned());
    };
    if items.len() > maximum {
        return Err("The connector returned an incomplete or excessive list.".to_owned());
    }
    Ok(items.clone())
}

enum SelectedWatch {
    Email { mailbox: String, account: String, sender: Option<String>, subject: Option<String>, unread_only: bool },
    Calendar { calendar: String, source: String, look_ahead_minutes: i64 },
}

fn config_of(value: &Value) -> Result<SelectedWatch, String> {
    let bounded = bounded(value)?;
    let config = object_ref(&bounded)?;
    let kind = config.get("kind").and_then(Value::as_str);
    let allowed: &[&str] = match kind {
        Some("email") => &["kind", "mailbox", "account", "sender", "subject", "unreadOnly"],
        Some("calendar") => &["kind", "calendar", "source", "lookAheadMinutes", "timezone"],
        _ => &[],
    };
    if allowed.is_empty() || config.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("Choose a supported watch template.".to_owned());
    }
    if kind == Some("email") {
        let mailbox = text(config.get("mailbox"), 200, false)?;
        let account = text(config.get("account"), 500, false)?;
        let sender = match config.get("sender") {
            None => None,
            Some(value) => Some(text(Some(value), 200, false)?),
        };
        let subject = match config.get("subject") {
            None => None,
            Some(value) => Some(text(Some(value), 200, false)?),
        };
        let unread_only = match config.get("unreadOnly") {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err("Choose a valid mail filter.".to_owned()),
        };
        return Ok(SelectedWatch::Email { mailbox, account, sender, subject, unread_only });
    }
    let calendar = text(config.get("calendar"), 200, false)?;
    let source = text(config.get("source"), 200, false)?;
    let timezone = text(config.get("timezone"), 100, false)?;
    let look_ahead_minutes = config
        .get("lookAheadMinutes")
        .and_then(Value::as_i64)
        .ok_or_else(|| "Choose a calendar window between 15 minutes and a day.".to_owned())?;
    if !(15..=1_440).contains(&look_ahead_minutes) {
        return Err("Choose a calendar window between 15 minutes and a day.".to_owned());
    }
    if aiden_schedule::validate_timezone(&timezone).is_err() {
        return Err("Choose a valid calendar timezone.".to_owned());
    }
    Ok(SelectedWatch::Calendar { calendar, source, look_ahead_minutes })
}

/// Options for [`read_imcp_watch`].
#[derive(Debug, Clone, Default)]
pub struct ReadImcpWatchOptions {
    pub timeout_ms: Option<u64>,
}

async fn call_tool(
    port: &dyn ImcpWatchPort,
    tool: ImcpWatchTool,
    args: Value,
    signal: &AbortSignal,
) -> Result<Value, String> {
    signal.check()?;
    port.assert_eligible(tool, signal).await?;
    signal.check()?;
    let result = port.call(tool, args, signal).await?;
    signal.check()?;
    connector_watch_json(&result)
}

async fn read_watch(
    selected: SelectedWatch,
    port: &dyn ImcpWatchPort,
    now: i64,
    signal: &AbortSignal,
) -> Result<Vec<ConnectorWatchItem>, String> {
    match selected {
        SelectedWatch::Email { mailbox, account, sender, subject, unread_only } => {
            let raw = call_tool(port, ImcpWatchTool::MailMailboxesList, Value::Object(Object::new()), signal).await?;
            let rows = graph(&raw, "itemListElement", MAX_CALENDARS_OR_MAILBOXES, &[])?;
            let mut mailboxes = Vec::with_capacity(rows.len());
            for row in &rows {
                let item = object_ref(row)?;
                text(item.get("@id"), 200, false)?;
                if item.get("account") != Some(&Value::Null) {
                    let account_object = object_ref(item.get("account").unwrap_or(&Value::Null))?;
                    text(account_object.get("@id"), 500, false)?;
                }
                mailboxes.push(item);
            }
            let matches: Vec<&Object> = mailboxes
                .iter()
                .copied()
                .filter(|item| item.get("@id").and_then(Value::as_str) == Some(&mailbox))
                .collect();
            if matches.len() != 1
                || matches[0].get("account") == Some(&Value::Null)
                || matches[0]
                    .get("account")
                    .and_then(Value::as_object)
                    .and_then(|account| account.get("@id"))
                    .and_then(Value::as_str)
                    != Some(account.as_str())
            {
                return Err("This mailbox or account changed. Choose it again.".to_owned());
            }
            let mut filters = Object::new();
            filters.insert("mailbox", Value::from(mailbox.clone()));
            filters.insert("limit", Value::from(PAGE_SIZE as i64));
            if let Some(sender) = sender {
                filters.insert("sender", Value::from(sender));
            }
            if let Some(subject) = subject {
                filters.insert("subject", Value::from(subject));
            }
            if unread_only {
                filters.insert("isRead", Value::Bool(false));
            }
            let mut items = Vec::new();
            let mut identities: HashSet<String> = HashSet::new();
            let mut cursors: HashSet<String> = HashSet::new();
            let mut cursor: Option<String> = None;
            for _page in 0..MAX_PAGES {
                let mut args = filters.clone();
                if let Some(cursor) = &cursor {
                    args.insert("cursor", Value::from(cursor.clone()));
                }
                let result = call_tool(port, ImcpWatchTool::MailMessagesSearch, Value::Object(args), signal).await?;
                let result_object = object_ref(&result)?;
                let rows = graph(&result, "itemListElement", PAGE_SIZE, &["nextCursor", "localIndex"])?;
                let local_index = result_object
                    .get("localIndex")
                    .and_then(Value::as_object)
                    .ok_or_else(|| "The connector returned an unexpected result.".to_owned())?;
                let sync_status = local_index.get("syncStatus").and_then(Value::as_str);
                let indexed_count = local_index.get("indexedMessageCount");
                let count_ok = match indexed_count {
                    Some(Value::Null) => true,
                    Some(value) => value.as_i64().is_some_and(|count| count >= 0),
                    None => false,
                };
                if sync_status != Some("unknown") || !count_ok {
                    return Err("Mail returned incomplete local-index metadata.".to_owned());
                }
                for value in &rows {
                    let item = object_ref(value)?;
                    let id = text(item.get("@id"), 500, false)?;
                    if !identities.insert(id.clone()) {
                        return Err("Mail repeated a message across pages.".to_owned());
                    }
                    if item.get("mailbox").and_then(Value::as_str) != Some(mailbox.as_str()) {
                        return Err("Mail returned a different mailbox or an invalid item.".to_owned());
                    }
                    let is_read = item
                        .get("isRead")
                        .and_then(Value::as_bool)
                        .ok_or_else(|| "Mail returned a different mailbox or an invalid item.".to_owned())?;
                    if unread_only && is_read {
                        return Err("Mail returned a different mailbox or an invalid item.".to_owned());
                    }
                    let subject_value = nullable_text(item.get("subject"), 500)?;
                    let sender_object = item
                        .get("sender")
                        .and_then(Value::as_object)
                        .ok_or_else(|| "The connector returned an unexpected result.".to_owned())?;
                    let sender_value = nullable_text(sender_object.get("email"), 500)?;
                    let received = timestamp(item.get("dateReceived"))?;
                    let signature = stringify(&Value::Array(vec![
                        subject_value.clone().map(Value::from).unwrap_or(Value::Null),
                        sender_value.clone().map(Value::from).unwrap_or(Value::Null),
                        Value::from(received),
                        Value::Bool(is_read),
                    ]));
                    let title =
                        subject_value.filter(|text| !text.is_empty()).unwrap_or_else(|| "(No subject)".to_owned());
                    items.push(ConnectorWatchItem { id, title, signature, starts_at: None, cancelled: None });
                }
                match result_object.get("nextCursor") {
                    Some(Value::Null) => return sorted_items(items, MAX_ITEMS),
                    Some(value) => {
                        let next = text(Some(value), 4_000, false)?;
                        if !cursors.insert(next.clone()) || rows.is_empty() {
                            return Err("Mail repeated a cursor or returned an incomplete page.".to_owned());
                        }
                        cursor = Some(next);
                    }
                    None => return Err("The connector returned an invalid item.".to_owned()),
                }
            }
            Err("The mail result has more pages than this watch can safely read. Narrow its filter.".to_owned())
        }
        SelectedWatch::Calendar { calendar, source, look_ahead_minutes } => {
            let values = call_tool(port, ImcpWatchTool::CalendarsList, Value::Object(Object::new()), signal).await?;
            let Some(calendars) = values.as_array() else {
                return Err("Calendar returned an incomplete account list.".to_owned());
            };
            if calendars.len() > MAX_CALENDARS_OR_MAILBOXES {
                return Err("Calendar returned an incomplete account list.".to_owned());
            }
            let mut entries: Vec<&Object> = Vec::with_capacity(calendars.len());
            for value in calendars {
                let entry = object_ref(value)?;
                text(entry.get("title"), 200, false)?;
                text(entry.get("source"), 200, false)?;
                entries.push(entry);
            }
            let key = calendar_name_key(&calendar);
            let matches: Vec<&Object> = entries
                .iter()
                .copied()
                .filter(|entry| {
                    entry.get("title").and_then(Value::as_str).is_some_and(|title| calendar_name_key(title) == key)
                })
                .collect();
            if matches.len() != 1
                || !same_calendar_text(matches[0].get("title"), &calendar)
                || !same_calendar_text(matches[0].get("source"), &source)
            {
                return Err("This calendar name is missing, changed or ambiguous across accounts.".to_owned());
            }
            let end = now + look_ahead_minutes * 60_000;
            let mut args = Object::new();
            args.insert("calendars", Value::Array(vec![Value::from(calendar.clone())]));
            args.insert("start", Value::from(js_iso_string(now)));
            args.insert("end", Value::from(js_iso_string(end)));
            args.insert("includeAllDay", Value::Bool(false));
            let result = call_tool(port, ImcpWatchTool::EventsFetch, Value::Object(args), signal).await?;
            let mut items = Vec::new();
            let mut identities: HashSet<String> = HashSet::new();
            for value in graph(&result, "@graph", MAX_ITEMS, &[])? {
                let event = object_ref(&value)?;
                let event_type = event.get("@type");
                if event_type.is_some_and(|value| value.as_str() != Some("Event"))
                    || !same_calendar_text(event.get("calendar"), &calendar)
                    || event.get("isAllDay").is_some_and(|value| value.as_bool() != Some(false))
                {
                    return Err("Calendar returned a different calendar or an invalid event.".to_owned());
                }
                let starts_at = timestamp(event.get("startDate"))?;
                let ends_at = timestamp(event.get("endDate"))?;
                if ends_at < starts_at {
                    return Err("Calendar returned an invalid event range.".to_owned());
                }
                let event_id = text(event.get("@id"), 500, false)?;
                let id = stringify(&Value::Array(vec![Value::from(event_id), Value::from(starts_at)]));
                if !identities.insert(id.clone()) {
                    return Err("Calendar repeated an occurrence.".to_owned());
                }
                let title = match event.get("name") {
                    None => "(Untitled event)".to_owned(),
                    Some(value) => text(Some(value), 500, true)?,
                };
                let location = match event.get("location") {
                    None => None,
                    Some(value) => nullable_text(Some(value), 2_000)?,
                };
                let status = match event.get("eventStatus") {
                    None | Some(Value::Null) => None,
                    Some(value) => {
                        let text_value =
                            value.as_str().ok_or_else(|| "Calendar returned an unknown event status.".to_owned())?;
                        if !["EventScheduled", "EventCancelled", "EventPostponed", "EventRescheduled"]
                            .contains(&text_value)
                        {
                            return Err("Calendar returned an unknown event status.".to_owned());
                        }
                        Some(text_value.to_owned())
                    }
                };
                if starts_at < now || starts_at >= end {
                    continue;
                }
                let signature = stringify(&Value::Array(vec![
                    Value::from(title.clone()),
                    Value::from(starts_at),
                    Value::from(ends_at),
                    location.clone().map(Value::from).unwrap_or(Value::Null),
                    status.clone().map(Value::from).unwrap_or(Value::Null),
                ]));
                items.push(ConnectorWatchItem {
                    id,
                    title,
                    signature,
                    starts_at: Some(starts_at),
                    cancelled: Some(status.as_deref() == Some("EventCancelled")),
                });
            }
            sorted_items(items, MAX_ITEMS)
        }
    }
}

/// `readImcpWatch`: one complete bounded traversal or a rejection.
pub async fn read_imcp_watch(
    config: &Value,
    port: &dyn ImcpWatchPort,
    now: i64,
    signal: &AbortSignal,
    options: &ReadImcpWatchOptions,
) -> Result<Vec<ConnectorWatchItem>, String> {
    let selected = config_of(config)?;
    if now.unsigned_abs() > (8_640_000_000_000_000 - DAY).unsigned_abs() {
        return Err("The host clock is invalid.".to_owned());
    }
    let timeout_ms = options.timeout_ms.unwrap_or(TIMEOUT_MS);
    if !(1..=TIMEOUT_MS).contains(&timeout_ms) {
        return Err("The connector deadline is invalid.".to_owned());
    }
    signal.check()?;
    let timeout_controller = AbortSignal::new();
    let combined = AbortSignal::any(&[signal.clone(), timeout_controller.clone()]);
    let work = read_watch(selected, port, now, &combined);
    tokio::pin!(work);
    tokio::select! {
        biased;
        reason = combined.cancelled() => Err(reason),
        _ = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
            if signal.is_aborted() {
                Err(signal.reason().unwrap_or_else(|| "The connector watch timed out.".to_owned()))
            } else {
                timeout_controller.abort("The connector watch timed out.");
                Err("The connector watch timed out.".to_owned())
            }
        }
        result = &mut work => result,
    }
}
