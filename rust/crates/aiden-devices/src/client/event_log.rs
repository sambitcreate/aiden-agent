//! The simulator event log and Android logcat. Port of `renderer/lib/device-event-log.ts`.
//!
//! The host reads the stream and feeds its bytes to [`DeviceEventFeed`]; dropping the connection is
//! what makes serve-emu stop its logcat child.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use regex::Regex;
use serde_json::Value;

use crate::client::foreground::SseParser;
use crate::client::stream_core::device_hub_url;
use crate::shared::{DevicePlatform, DeviceStreamGrant};

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceEventLogEntry {
    pub id: f64,
    /// ISO-8601, or empty.
    pub timestamp: String,
    pub kind: String,
    pub summary: String,
}

/// Entries kept in the drawer; serve-sim itself keeps 500 per hub.
pub const DEVICE_EVENT_LOG_LIMIT: usize = 500;
/// History requested when the panel opens.
pub const DEVICE_EVENT_LOG_SEED: usize = 100;
const MAX_TEXT: usize = 512;

fn clip(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_owned();
    }
    String::from_utf16_lossy(&text.encode_utf16().take(MAX_TEXT).collect::<Vec<_>>())
}

fn text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(clip).unwrap_or_default()
}

fn to_entry(raw: &Value) -> Option<DeviceEventLogEntry> {
    let id = raw.get("id")?.as_f64().filter(|id| id.is_finite())?;
    let summary = text(raw.get("summary"));
    Some(DeviceEventLogEntry {
        id,
        timestamp: text(raw.get("timestamp")),
        kind: text(raw.get("kind")),
        summary: if summary.is_empty() { text(raw.get("msg")) } else { summary },
    })
}

/// Entries to add, and whether they replace what is there.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceEventBatch {
    pub entries: Vec<DeviceEventLogEntry>,
    pub reset: bool,
}

/// One SSE payload: `{ events: [...] }` seeds (and replaces) the log, `{ event }` appends one entry.
pub fn parse_event_log_payload(data: &Value) -> Option<DeviceEventBatch> {
    if let Some(events) = data.get("events").and_then(Value::as_array) {
        return Some(DeviceEventBatch { entries: events.iter().filter_map(to_entry).collect(), reset: true });
    }
    Some(DeviceEventBatch { entries: vec![to_entry(data.get("event")?)?], reset: false })
}

/// Keeps the newest `limit` entries in id order. serve-sim may re-send an entry after it updates
/// it, so an id already present is replaced in place.
#[derive(Debug, Clone)]
pub struct DeviceEventLogBuffer {
    limit: usize,
    items: Vec<DeviceEventLogEntry>,
    /// Entries at or below this id were cleared by the user and are not shown again.
    cleared_through: f64,
}

impl Default for DeviceEventLogBuffer {
    fn default() -> Self {
        Self::new(DEVICE_EVENT_LOG_LIMIT)
    }
}

impl DeviceEventLogBuffer {
    pub fn new(limit: usize) -> Self {
        Self { limit, items: Vec::new(), cleared_through: f64::NEG_INFINITY }
    }

    pub fn apply(&mut self, batch: DeviceEventBatch) {
        if batch.reset {
            self.items.clear();
        }
        for entry in batch.entries {
            if entry.id <= self.cleared_through {
                continue;
            }
            match self.items.binary_search_by(|item| item.id.total_cmp(&entry.id)) {
                Ok(index) => self.items[index] = entry,
                Err(index) => self.items.insert(index, entry),
            }
        }
        let excess = self.items.len().saturating_sub(self.limit);
        self.items.drain(..excess);
    }

    pub fn clear(&mut self) {
        if let Some(newest) = self.items.last() {
            self.cleared_through = self.cleared_through.max(newest.id);
        }
        self.items.clear();
    }

    pub fn entries(&self) -> &[DeviceEventLogEntry] {
        &self.items
    }
}

/// Case-insensitive match on the summary or kind.
pub fn filter_event_log<'a>(entries: &'a [DeviceEventLogEntry], query: &str) -> Vec<&'a DeviceEventLogEntry> {
    let needle = query.trim().to_lowercase();
    entries
        .iter()
        .filter(|entry| {
            needle.is_empty()
                || entry.summary.to_lowercase().contains(&needle)
                || entry.kind.to_lowercase().contains(&needle)
        })
        .collect()
}

/// Local `HH:MM:SS` from an ISO timestamp (serve-sim sends UTC), or empty when there is none.
/// `utc_offset_ms` is the Mac's offset at that time.
pub fn event_log_time(timestamp: &str, utc_offset_ms: i64) -> String {
    static ISO: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}T(\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(Z|[+-]\d{2}:\d{2})$").ok());
    let Some(parts) = ISO.as_ref().and_then(|iso| iso.captures(timestamp)) else { return String::new() };
    let number = |index: usize| parts.get(index).and_then(|part| part.as_str().parse::<i64>().ok()).unwrap_or(0);
    let zone = parts.get(4).map_or("Z", |zone| zone.as_str());
    let zone_seconds = zone.get(1..3).zip(zone.get(4..6)).map_or(0, |(hours, minutes)| {
        let seconds = hours.parse::<i64>().unwrap_or(0) * 3600 + minutes.parse::<i64>().unwrap_or(0) * 60;
        if zone.starts_with('-') { -seconds } else { seconds }
    });
    let (hours, minutes, seconds) = (number(1), number(2), number(3));
    if hours > 23 || minutes > 59 || seconds > 59 {
        return String::new();
    }
    let local =
        (hours * 3600 + minutes * 60 + seconds - zone_seconds + utc_offset_ms.div_euclid(1000)).rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", local / 3600, local / 60 % 60, local % 60)
}

/// Plain text for the clipboard: one line per entry.
pub fn format_event_log(entries: &[&DeviceEventLogEntry], utc_offset_ms: i64) -> String {
    let line = |entry: &&DeviceEventLogEntry| {
        let parts = [event_log_time(&entry.timestamp, utc_offset_ms), entry.kind.clone(), entry.summary.clone()];
        parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("  ")
    };
    entries.iter().map(line).collect::<Vec<_>>().join("\n")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogcatLine {
    pub pid: u64,
    pub tid: u64,
    pub level: char,
    pub tag: String,
    pub message: String,
}

/// One `-v threadtime` line, or `None` for anything else (buffer banners, adb's own stderr).
pub fn parse_logcat_line(line: &str) -> Option<LogcatLine> {
    static THREADTIME: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"^\d\d-\d\d\s+\d\d:\d\d:\d\d\.\d{3}\s+(\d+)\s+(\d+)\s+([VDIWEFA])\s+(.*?)\s*:(?: (.*))?$").ok()
    });
    let parts = THREADTIME.as_ref()?.captures(line)?;
    Some(LogcatLine {
        pid: parts[1].parse().ok()?,
        tid: parts[2].parse().ok()?,
        level: parts[3].chars().next()?,
        tag: parts[4].trim().to_owned(),
        message: parts.get(5).map_or_else(String::new, |message| message.as_str().to_owned()),
    })
}

/// Ids keep rising across subscriptions, so a cleared log stays cleared when the section reopens.
fn next_logcat_id() -> f64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed) as f64
}

/// One logcat line as an event-log entry: the level as its kind, `L Tag: message` as its summary.
pub fn logcat_entry(line: &str, at: &str) -> DeviceEventLogEntry {
    let parsed = parse_logcat_line(line);
    let kind = match parsed.as_ref().map(|line| line.level) {
        Some('V') => "verbose",
        Some('D') => "debug",
        Some('I') => "info",
        Some('W') => "warning",
        Some('E') => "error",
        Some('F') => "fatal",
        Some('A') => "assert",
        _ => "logcat",
    };
    let summary = parsed.map_or_else(|| line.to_owned(), |p| format!("{} {}: {}", p.level, p.tag, p.message));
    DeviceEventLogEntry { id: next_logcat_id(), timestamp: clip(at), kind: kind.to_owned(), summary: clip(&summary) }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LogcatPayload {
    Entries(Vec<DeviceEventLogEntry>),
    Error(String),
    Closed,
}

/// One serve-emu logcat payload: a `logs` batch becomes entries (with a note when serve-emu dropped
/// lines for a slow reader); `error` and `close` report why the feed ended.
pub fn parse_logcat_payload(data: &Value) -> Option<LogcatPayload> {
    let object = data.as_object()?;
    if let Some(lines) = object.get("lines").and_then(Value::as_array) {
        let mut entries: Vec<_> = lines
            .iter()
            .filter_map(|raw| {
                let at = raw.get("at").and_then(Value::as_str).unwrap_or_default();
                Some(logcat_entry(raw.get("line")?.as_str()?, at))
            })
            .collect();
        let dropped = object.get("dropped").and_then(Value::as_u64).unwrap_or(0);
        if dropped > 0 {
            entries.push(DeviceEventLogEntry {
                id: next_logcat_id(),
                timestamp: entries.last().map(|entry| entry.timestamp.clone()).unwrap_or_default(),
                kind: "logcat".to_owned(),
                summary: if dropped == 1 {
                    "1 line was skipped to keep up.".to_owned()
                } else {
                    format!("{dropped} lines were skipped to keep up.")
                },
            });
        }
        return Some(LogcatPayload::Entries(entries));
    }
    if let Some(error) = object.get("error").and_then(Value::as_str) {
        return Some(LogcatPayload::Error(clip(error)));
    }
    ["reason", "code", "signal"].iter().any(|key| object.contains_key(*key)).then_some(LogcatPayload::Closed)
}

/// An app package as Android names it; anything else is not sent as a filter.
fn is_android_package(name: &str) -> bool {
    let mut parts = name.split('.');
    let first = parts.next().unwrap_or_default();
    let word = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let mut rest = parts.peekable();
    first.starts_with(|c: char| c.is_ascii_alphabetic()) && word(first) && rest.peek().is_some() && rest.all(word)
}

/// The proxied feed: the event log of a simulator, or an emulator's logcat, optionally one app's.
pub fn device_event_feed_url(
    grant: &DeviceStreamGrant,
    host_id: &str,
    platform: DevicePlatform,
    device_id: &str,
    package_name: Option<&str>,
) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("device", device_id);
    let path = if platform == DevicePlatform::Android {
        if let Some(package) = package_name.filter(|name| is_android_package(name)) {
            query.append_pair("package", package);
        }
        "/vendor/serve-emu/api/logcat"
    } else {
        query.append_pair("limit", &DEVICE_EVENT_LOG_SEED.to_string());
        "/vendor/serve-sim/api/event-log/events"
    };
    device_hub_url(grant, &format!("{path}?{}", query.finish()), host_id, false)
}

#[derive(Debug, Clone, PartialEq)]
pub enum DeviceEventFeedUpdate {
    Events(DeviceEventBatch),
    /// The feed is over. Reported once; a plain end carries no error.
    Ended(Option<String>),
}

/// The reading half of `subscribeDeviceEventLog` and `subscribeAndroidLogcat`.
#[derive(Debug, Clone)]
pub struct DeviceEventFeed {
    android: bool,
    parser: SseParser,
    over: bool,
}

impl DeviceEventFeed {
    pub fn new(platform: DevicePlatform) -> Self {
        Self { android: platform == DevicePlatform::Android, parser: SseParser::default(), over: false }
    }

    fn end(&mut self, error: Option<&str>) -> Option<DeviceEventFeedUpdate> {
        (!std::mem::replace(&mut self.over, true)).then(|| DeviceEventFeedUpdate::Ended(error.map(str::to_owned)))
    }

    /// The response's status. `Some` when the hub refused the feed.
    pub fn opened(&mut self, status: u16) -> Option<DeviceEventFeedUpdate> {
        if (200..300).contains(&status) {
            return None;
        }
        self.end(Some(match (self.android, status) {
            (true, 429) => "Too many logcat readers are open for this emulator.",
            (true, _) => "Logcat is unavailable for this emulator.",
            (false, _) => "The event log is unavailable for this simulator.",
        }))
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<DeviceEventFeedUpdate> {
        let mut updates = Vec::new();
        for data in self.parser.push_bytes(chunk) {
            if self.over {
                break;
            }
            let Ok(payload) = serde_json::from_str::<Value>(&data) else { continue };
            if !self.android {
                updates.extend(parse_event_log_payload(&payload).map(DeviceEventFeedUpdate::Events));
                continue;
            }
            match parse_logcat_payload(&payload) {
                Some(LogcatPayload::Entries(entries)) if !entries.is_empty() => {
                    updates.push(DeviceEventFeedUpdate::Events(DeviceEventBatch { entries, reset: false }));
                }
                Some(LogcatPayload::Error(error)) => {
                    updates.extend(self.end(Some(&format!("Logcat stopped: {error}"))))
                }
                Some(LogcatPayload::Closed) => updates.extend(self.end(None)),
                Some(LogcatPayload::Entries(_)) | None => {}
            }
        }
        updates
    }

    /// The body ended, cleanly or not.
    pub fn closed(&mut self, failed: bool) -> Option<DeviceEventFeedUpdate> {
        let error = if self.android { "Logcat disconnected." } else { "The event log disconnected." };
        self.end(failed.then_some(error))
    }

    /// Unsubscribes: nothing more is reported.
    pub fn stop(&mut self) {
        self.over = true;
    }
}
