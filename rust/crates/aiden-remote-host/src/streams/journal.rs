//! The stream journal: finished streams in `<name>.json` and running ones in `<name>-live.json`,
//! written finished first. Snapshot validation, merging, and revoked-device removal.

use std::collections::HashSet;
use std::sync::Arc;

use aiden_fs::store::DataStoreOptions;
use aiden_json::guards::has_exact_keys;
use aiden_json::{Object, Value};

use super::project::StreamState;
use crate::error::{HostError, HostResult};
use crate::util::safe_timestamp;

/// `MAX_STREAMS`.
pub const MAX_STREAMS: usize = 256;
/// `MAX_EVENTS_PER_STREAM`.
pub const MAX_EVENTS_PER_STREAM: usize = 4_096;
/// `MAX_STREAM_EVENT_BYTES`.
pub const MAX_STREAM_EVENT_BYTES: usize = 8 * 1_024 * 1_024;
/// `MAX_AIDEN_REMOTE_STREAM_SNAPSHOT_BYTES`.
pub const MAX_SNAPSHOT_BYTES: usize = 16 * 1_024 * 1_024;
/// The desktop's stream journal (`main/services/aiden-remote-service-main.ts`).
pub const DESKTOP_JOURNAL_FILE: &str = "aiden-remote-streams-v1.json";
/// `aiden serve`'s stream journal (`packages/cli/src/remote-chats.ts`).
pub const SERVER_JOURNAL_FILE: &str = "remote-streams.json";

/// `AidenRemoteStreamJournalWrite`: the archive (when changed) is written before the live file.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalWrite {
    /// Non-terminal streams plus the turn index.
    pub live: Value,
    /// Terminal streams, only when they changed since the last write.
    pub archive: Option<Value>,
}

fn invalid() -> HostError {
    HostError::msg("Invalid Aiden Remote stream snapshot.")
}

/// `normalizeLegacyTimelineEvent`: an older build stored a `timeline` event's payload as
/// `{ label }`. Normalize that one known local-storage shape without accepting it on the current
/// wire contract or relaxing validation for any other field.
fn normalize_legacy_timeline_event(value: &Value) -> Value {
    let Some(event) = value.as_object() else { return value.clone() };
    if event.get("type").and_then(Value::as_str) != Some("timeline") {
        return value.clone();
    }
    let Some(payload) = event.get("payload").and_then(Value::as_object) else { return value.clone() };
    if !payload.contains_key("label") {
        return value.clone();
    }
    let label = payload.get("label").and_then(Value::as_str).unwrap_or_default();
    let other_key = payload.keys().find(|key| !matches!(key.as_str(), "label" | "timeline"));
    if other_key.is_some() || label.is_empty() || label.encode_utf16().count() > 120 {
        return value.clone();
    }
    if let Some(timeline) = payload.get("timeline") {
        let mut out = event.clone();
        let mut normalized = Object::new();
        normalized.insert("timeline", timeline.clone());
        out.insert("payload", Value::Object(normalized));
        return Value::Object(out);
    }
    let (Some(stream_id), Some(sequence), Some(timestamp)) = (
        event.get("streamId").and_then(Value::as_str),
        safe_timestamp(event.get("sequence")),
        event.get("timestamp").and_then(Value::as_str),
    ) else {
        return value.clone();
    };
    if sequence < 1 {
        return value.clone();
    }
    let Ok(millis) = aiden_remote_proto::time::parse_rfc3339(timestamp, "timestamp") else {
        return value.clone();
    };
    let step = if label == "Thinking" {
        aiden_json::json!({
            "id": format!("think-{sequence}"),
            "order": 0,
            "kind": "thinking",
            "startedAt": millis,
            "updatedAt": millis,
        })
    } else {
        aiden_json::json!({
            "id": format!("tool-{sequence}"),
            "order": 0,
            "kind": "tool",
            "toolCallId": format!("call-{sequence}"),
            "toolName": "legacy_activity",
            "label": label,
            "status": "running",
            "startedAt": millis,
            "updatedAt": millis,
        })
    };
    let mut out = event.clone();
    let mut normalized = Object::new();
    normalized.insert(
        "timeline",
        aiden_json::json!({
            "version": 2,
            "generationId": stream_id,
            "status": "running",
            "startedAt": millis,
            "steps": [step],
        }),
    );
    out.insert("payload", Value::Object(normalized));
    Value::Object(out)
}

/// `/^[A-Za-z0-9._:-]{1,128}$/`.
pub fn is_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn id_at(record: &Object, key: &str) -> HostResult<String> {
    record.get(key).and_then(Value::as_str).filter(|v| is_identifier(v)).map(str::to_owned).ok_or_else(invalid)
}

fn parse_event(raw: &Value, stream_id: &str, previous: u64) -> HostResult<Value> {
    let normalized = normalize_legacy_timeline_event(raw);
    let raw = &normalized;
    let event = raw.as_object().ok_or_else(invalid)?;
    let sequence = safe_timestamp(event.get("sequence")).ok_or_else(invalid)?;
    let sequence = u64::try_from(sequence).map_err(|_| invalid())?;
    let ordered = if previous == 0 { sequence >= 1 } else { sequence == previous + 1 };
    let event_type = event.get("type").and_then(Value::as_str).unwrap_or_default();
    if event.get("payload").and_then(Value::as_object).is_none()
        || event.get("protocolVersion").and_then(Value::as_f64) != Some(1.0)
        || event.get("streamId").and_then(Value::as_str) != Some(stream_id)
        || !ordered
        || event
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|t| aiden_remote_proto::time::parse_rfc3339(t, "timestamp").ok())
            .is_none()
        || event_type.is_empty()
        || event_type.encode_utf16().count() > 80
        || event.get("terminal").and_then(Value::as_bool).is_none()
    {
        return Err(invalid());
    }
    // A payload the wire reader refuses names the offending field, as the TS parser does.
    match aiden_remote_proto::sse::parse_stream_event(raw) {
        Ok(Some(_)) => {}
        Ok(None) => return Err(invalid()),
        Err(error) => return Err(HostError::msg(error.message())),
    }
    Ok(normalized)
}

/// `parseSnapshot` / `normalizeAidenRemoteStreamSnapshot`: validated, with `turnIndex` present.
pub fn parse_snapshot(value: &Value) -> HostResult<Value> {
    let record = value.as_object().ok_or_else(invalid)?;
    let streams = record.get("streams").and_then(Value::as_array).ok_or_else(invalid)?;
    if record.get("version").and_then(Value::as_f64) != Some(1.0)
        || streams.len() > MAX_STREAMS
        || aiden_json::to_string(value).len() > MAX_SNAPSHOT_BYTES
    {
        return Err(invalid());
    }
    let mut ids = HashSet::new();
    let mut out_streams = Vec::with_capacity(streams.len());
    for raw in streams {
        let stream = raw.as_object().ok_or_else(invalid)?;
        if !has_exact_keys(stream, ["streamId", "chatId", "turnId", "deviceId", "state", "updatedAt", "events"], []) {
            return Err(invalid());
        }
        let stream_id = id_at(stream, "streamId")?;
        let chat_id = id_at(stream, "chatId")?;
        let turn_id = id_at(stream, "turnId")?;
        let device_id = stream
            .get("deviceId")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty() && d.encode_utf16().count() <= 128)
            .ok_or_else(invalid)?;
        let state = stream.get("state").and_then(Value::as_str).and_then(StreamState::parse).ok_or_else(invalid)?;
        let updated_at = safe_timestamp(stream.get("updatedAt")).ok_or_else(invalid)?;
        let events = stream
            .get("events")
            .and_then(Value::as_array)
            .filter(|e| e.len() <= MAX_EVENTS_PER_STREAM)
            .ok_or_else(invalid)?;
        if !ids.insert(stream_id.clone()) {
            return Err(invalid());
        }
        let mut previous = 0;
        let mut parsed_events = Vec::with_capacity(events.len());
        for raw_event in events {
            let event = parse_event(raw_event, &stream_id, previous)?;
            previous = event.get("sequence").and_then(Value::as_f64).unwrap_or_default() as u64;
            parsed_events.push(event);
        }
        out_streams.push(stream_value(&stream_id, &chat_id, &turn_id, device_id, state, updated_at, parsed_events));
    }
    let mut turn_index = Vec::new();
    if let Some(raw) = record.get("turnIndex") {
        let entries = raw.as_array().filter(|e| e.len() <= MAX_STREAMS * 4).ok_or_else(invalid)?;
        let mut indexed = HashSet::new();
        for raw_entry in entries {
            let entry = raw_entry.as_object().ok_or_else(invalid)?;
            if !has_exact_keys(entry, [], ["streamId", "chatId", "turnId"]) {
                return Err(invalid());
            }
            let stream_id = id_at(entry, "streamId")?;
            if !indexed.insert(stream_id.clone()) {
                return Err(invalid());
            }
            turn_index.push(turn_entry(&stream_id, &id_at(entry, "chatId")?, &id_at(entry, "turnId")?));
        }
    }
    Ok(snapshot_value(out_streams, turn_index))
}

/// One stream entry in snapshot key order.
pub fn stream_value(
    stream_id: &str,
    chat_id: &str,
    turn_id: &str,
    device_id: &str,
    state: StreamState,
    updated_at: i64,
    events: Vec<Value>,
) -> Value {
    let mut o = Object::new();
    o.insert("streamId", stream_id.into());
    o.insert("chatId", chat_id.into());
    o.insert("turnId", turn_id.into());
    o.insert("deviceId", device_id.into());
    o.insert("state", state.as_str().into());
    o.insert("updatedAt", updated_at.into());
    o.insert("events", Value::Array(events));
    Value::Object(o)
}

/// One turn-index entry.
pub fn turn_entry(stream_id: &str, chat_id: &str, turn_id: &str) -> Value {
    let mut o = Object::new();
    o.insert("streamId", stream_id.into());
    o.insert("chatId", chat_id.into());
    o.insert("turnId", turn_id.into());
    Value::Object(o)
}

/// `{ version: 1, streams, turnIndex }`.
pub fn snapshot_value(streams: Vec<Value>, turn_index: Vec<Value>) -> Value {
    let mut o = Object::new();
    o.insert("version", 1.into());
    o.insert("streams", Value::Array(streams));
    o.insert("turnIndex", Value::Array(turn_index));
    Value::Object(o)
}

/// An empty snapshot.
pub fn empty_snapshot() -> Value {
    snapshot_value(Vec::new(), Vec::new())
}

fn streams_of(snapshot: &Value) -> Vec<Value> {
    snapshot.get("streams").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn index_of(snapshot: &Value) -> Vec<Value> {
    snapshot.get("turnIndex").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn last_sequence(stream: &Value) -> f64 {
    stream
        .get("events")
        .and_then(Value::as_array)
        .and_then(|e| e.last())
        .and_then(|e| e.get("sequence"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

fn id_of(entry: &Value) -> String {
    entry.get("streamId").and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// `mergeAidenRemoteStreamJournal(archive, live)`: live wins when it is further along.
pub fn merge_journal(archive: &Value, live: &Value) -> HostResult<Value> {
    let archive = parse_snapshot(archive)?;
    let live = parse_snapshot(live)?;
    let mut streams: indexmap::IndexMap<String, Value> =
        streams_of(&archive).into_iter().map(|s| (id_of(&s), s)).collect();
    for stream in streams_of(&live) {
        let id = id_of(&stream);
        if streams.get(&id).is_none_or(|archived| last_sequence(&stream) > last_sequence(archived)) {
            streams.insert(id, stream);
        }
    }
    let mut index: indexmap::IndexMap<String, Value> = indexmap::IndexMap::new();
    for entry in index_of(&archive).into_iter().chain(index_of(&live)) {
        let id = id_of(&entry);
        index.shift_remove(&id);
        index.insert(id, entry);
    }
    let tail = |values: Vec<Value>, keep: usize| -> Vec<Value> {
        let skip = values.len().saturating_sub(keep);
        values.into_iter().skip(skip).collect()
    };
    parse_snapshot(&snapshot_value(
        tail(streams.into_values().collect(), MAX_STREAMS),
        tail(index.into_values().collect(), MAX_STREAMS * 4),
    ))
}

/// `removeRevokedDeviceStreams(snapshot, revokedDeviceIds)`.
pub fn remove_revoked_device_streams(value: &Value, revoked: &HashSet<String>) -> HostResult<Value> {
    let snapshot = parse_snapshot(value)?;
    let kept = streams_of(&snapshot)
        .into_iter()
        .filter(|s| !s.get("deviceId").and_then(Value::as_str).is_some_and(|d| revoked.contains(d)))
        .collect();
    Ok(snapshot_value(kept, index_of(&snapshot)))
}

/// `aidenRemoteStreamStoreOptions()`.
pub fn stream_store_options() -> DataStoreOptions<Value> {
    DataStoreOptions {
        max_bytes: Some(MAX_SNAPSHOT_BYTES as u64 + 1),
        file_mode: Some(0o600),
        compact: true,
        // A journal this build cannot read loads as corrupt: defaults now, a rescue copy and a
        // fresh journal on the next write, never a refusal of every later write.
        try_normalize: Some(Arc::new(|value: &Value| {
            parse_snapshot(value).map_err(|e| aiden_fs::StoreError::other(e.to_string()))
        })),
        is_safe: Some(Arc::new(|value: &Value| parse_snapshot(value).is_ok())),
        reject_unsafe_write: true,
        ..DataStoreOptions::default()
    }
}

/// `AidenRemoteStreamJournal`: the durable journal as two files, so a streaming turn rewrites
/// only its own events. The archive keeps the established file name; the live file is
/// `<name>-live.json`.
pub struct StreamJournal {
    archive: aiden_fs::DataStore<Value>,
    live: aiden_fs::DataStore<Value>,
}

impl StreamJournal {
    /// The journal named `file_name` under `root`.
    pub fn new(file_name: &str, root: impl Into<std::path::PathBuf>) -> Self {
        let root = root.into();
        let live_name = match file_name.strip_suffix(".json") {
            Some(stem) => format!("{stem}-live.json"),
            None => format!("{file_name}-live"),
        };
        Self {
            archive: aiden_fs::DataStore::at(file_name, empty_snapshot(), root.clone(), stream_store_options()),
            live: aiden_fs::DataStore::at(live_name, empty_snapshot(), root, stream_store_options()),
        }
    }

    /// `load()`: the merged journal. A torn pair keeps the finished history.
    pub fn load(&self) -> HostResult<Value> {
        let archive = self.archive.load().map_err(|e| HostError::msg(e.to_string()))?;
        let live = self.live.load().map_err(|e| HostError::msg(e.to_string()))?;
        merge_journal(&archive, &live).or_else(|_| parse_snapshot(&archive))
    }

    /// `save(write)`: archive first, so a stream that just finished is found finished.
    pub fn save(&self, write: JournalWrite) -> HostResult<()> {
        if let Some(archive) = write.archive {
            self.archive.save(archive, &|| true).map_err(|e| HostError::msg(e.to_string()))?;
        }
        self.live.save(write.live, &|| true).map_err(|e| HostError::msg(e.to_string()))
    }

    /// `replace(snapshot)`: the whole journal, for example after startup revocation cleanup.
    pub fn replace(&self, snapshot: &Value) -> HostResult<()> {
        self.save(JournalWrite {
            archive: Some(snapshot_value(streams_of(snapshot), Vec::new())),
            live: snapshot_value(Vec::new(), index_of(snapshot)),
        })
    }

    /// Writes the service's changes, off the async threads.
    pub fn writer(self: Arc<Self>) -> super::service::PersistJournal {
        Arc::new(move |write| {
            let journal = Arc::clone(&self);
            Box::pin(async move {
                let saved = tokio::task::spawn_blocking(move || journal.save(write))
                    .await
                    .unwrap_or_else(|error| Err(HostError::msg(error.to_string())));
                saved.inspect_err(|error| eprintln!("aiden: could not save the Remote stream journal: {error}"))
            })
        })
    }

    /// The streams of a starting host: everything saved but what an unpaired device ran, which is
    /// dropped from disk as well (`aiden-remote-service-main.ts:712-722`).
    pub fn restore(&self, revoked: &HashSet<String>) -> HostResult<Value> {
        let loaded = self.load()?;
        let kept = remove_revoked_device_streams(&loaded, revoked)?;
        if self.archive.loaded_from_corrupt_file().unwrap_or(false)
            || self.live.loaded_from_corrupt_file().unwrap_or(false)
            || streams_of(&kept).len() != streams_of(&loaded).len()
        {
            self.replace(&kept)?;
        }
        Ok(kept)
    }
}
