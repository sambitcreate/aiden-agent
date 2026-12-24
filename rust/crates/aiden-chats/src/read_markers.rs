//! Durable "last viewed" markers (`main/services/chat-read-markers.ts`).
//!
//! One small document (`userData/chat-read-markers.json`) shared by the sidebar and every paired
//! Aiden Remote device. Markers live outside the chat payload and index, so marking a chat read
//! never bumps its summary revision.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::{Clock, SystemClock};
use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::{Object, Value, json};
use aiden_shared::chat_row_state::{ChatReadMarkersSnapshot, MAX_CHAT_READ_MARKERS, is_chat_unread};
use aiden_shared::js::is_safe_integer;

/// The marker file name.
pub const CHAT_READ_MARKERS_FILENAME: &str = "chat-read-markers.json";
const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// `/^[A-Za-z0-9._:-]{1,160}$/u`.
fn is_safe_chat_id(id: &str) -> bool {
    (1..=160).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b".:_-".contains(&b))
}

fn timestamp(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| is_timestamp(*n))
}

fn is_timestamp(n: f64) -> bool {
    is_safe_integer(n) && n >= 0.0
}

fn empty_file() -> Value {
    json!({ "version": 1, "baselineAt": 0, "readThrough": {} })
}

/// `normalizeFile`.
pub fn normalize_file(value: &Value) -> Value {
    let Some(record) = value.as_object() else { return empty_file() };
    let (Some(1.0), Some(baseline)) =
        (record.get("version").and_then(Value::as_f64), timestamp(record.get("baselineAt")))
    else {
        return empty_file();
    };
    let mut read_through = Object::new();
    if let Some(raw) = record.get("readThrough").and_then(Value::as_object) {
        for (chat_id, at) in raw {
            if let Some(at) = timestamp(Some(at))
                && is_safe_chat_id(chat_id)
            {
                read_through.insert(chat_id.clone(), Value::Number(at));
            }
        }
    }
    let mut sequence = Object::new();
    if let Some(raw) = record.get("readThroughSequence").and_then(Value::as_object) {
        for (id, at) in raw {
            if let Some(at) = timestamp(Some(at))
                && read_through.contains_key(id)
            {
                sequence.insert(id.clone(), Value::Number(at));
            }
        }
    }
    let mut out = Object::new();
    out.insert("version", 1.into());
    out.insert("baselineAt", Value::Number(baseline));
    out.insert("readThrough", Value::Object(read_through));
    out.insert("readThroughSequence", Value::Object(sequence));
    Value::Object(out)
}

/// `pruned`: keep the newest markers when the bounded map would overflow.
fn pruned(read_through: Object) -> Object {
    if read_through.len() <= MAX_CHAT_READ_MARKERS {
        return read_through;
    }
    let mut entries: Vec<(String, Value)> = read_through.into_iter().collect();
    // Array.prototype.sort is stable; ties keep insertion order.
    entries.sort_by(|a, b| {
        let (a, b) = (a.1.as_f64().unwrap_or(0.0), b.1.as_f64().unwrap_or(0.0));
        b.total_cmp(&a)
    });
    entries.truncate(MAX_CHAT_READ_MARKERS);
    entries.into_iter().collect()
}

fn pairs(value: Option<&Value>) -> Vec<(String, f64)> {
    value
        .and_then(Value::as_object)
        .map(|o| o.iter().filter_map(|(k, v)| v.as_f64().map(|n| (k.clone(), n))).collect())
        .unwrap_or_default()
}

/// The fields of a chat row that decide whether it is unread.
#[derive(Debug, Clone, Default)]
pub struct UnreadProbe<'a> {
    /// The chat id.
    pub id: &'a str,
    /// `lastAssistantAt`.
    pub last_assistant_at: Option<f64>,
    /// `lastAssistantSequence`.
    pub last_assistant_sequence: Option<f64>,
}

type OnChange = Arc<dyn Fn(&ChatReadMarkersSnapshot) + Send + Sync>;

/// `ChatReadMarkerStore`.
pub struct ChatReadMarkerStore {
    store: DataStore<Value>,
    clock: Arc<dyn Clock>,
    on_change: Option<OnChange>,
    revision: Mutex<u64>,
    ready: Mutex<bool>,
}

impl ChatReadMarkerStore {
    /// A store over `<root>/chat-read-markers.json`.
    pub fn new(root: impl Into<PathBuf>, clock: Option<Arc<dyn Clock>>, on_change: Option<OnChange>) -> Self {
        let store = DataStore::at(
            CHAT_READ_MARKERS_FILENAME,
            empty_file(),
            root,
            DataStoreOptions {
                normalize: Some(Arc::new(normalize_file)),
                file_mode: Some(0o600),
                max_bytes: Some(MAX_BYTES),
                ..Default::default()
            },
        );
        Self {
            store,
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            on_change,
            revision: Mutex::new(0),
            ready: Mutex::new(false),
        }
    }

    /// Stamp the baseline once so pre-existing output never reads as unread.
    fn initialized(&self) -> Result<(), StoreError> {
        let mut ready = self.ready.lock().unwrap_or_else(PoisonError::into_inner);
        if *ready {
            return Ok(());
        }
        let file = self.store.load()?;
        if timestamp(file.get("baselineAt")).is_some_and(|b| b > 0.0) {
            *ready = true;
            return Ok(());
        }
        let baseline = self.clock.now_ms() as f64;
        self.store.mutate(|draft| {
            if let Some(o) = draft.as_object_mut()
                && o.get("baselineAt").and_then(Value::as_f64) == Some(0.0)
            {
                o.insert("baselineAt", Value::Number(baseline));
            }
            Ok(())
        })?;
        *ready = true;
        Ok(())
    }

    /// `snapshot()`.
    pub fn snapshot(&self) -> Result<ChatReadMarkersSnapshot, StoreError> {
        self.initialized()?;
        let file = self.store.load()?;
        Ok(ChatReadMarkersSnapshot {
            revision: *self.revision.lock().unwrap_or_else(PoisonError::into_inner) as f64,
            baseline_at: timestamp(file.get("baselineAt")).unwrap_or(0.0),
            read_through: pairs(file.get("readThrough")),
            read_through_sequence: Some(pairs(file.get("readThroughSequence"))),
        })
    }

    /// `isUnread(meta)`.
    pub fn is_unread(&self, meta: UnreadProbe<'_>) -> Result<bool, StoreError> {
        let snapshot = self.snapshot()?;
        Ok(is_chat_unread(meta.last_assistant_at, Some(&snapshot), meta.id, meta.last_assistant_sequence))
    }

    /// `markRead(chatId, throughAt, sequence?)`: markers only move forward.
    pub fn mark_read(&self, chat_id: &str, through_at: f64, sequence: Option<f64>) -> Result<bool, StoreError> {
        if !is_safe_chat_id(chat_id) || !is_timestamp(through_at) || sequence.is_some_and(|s| !is_timestamp(s)) {
            return Ok(false);
        }
        self.initialized()?;
        let ahead = |file: &Value| {
            let at = file.get("readThrough").and_then(|r| r.get(chat_id)).and_then(Value::as_f64);
            match at {
                None => true,
                Some(at) if through_at > at => true,
                Some(at) if through_at == at => sequence.is_some_and(|s| {
                    let seen = file.get("readThroughSequence").and_then(|r| r.get(chat_id)).and_then(Value::as_f64);
                    s > seen.unwrap_or(-1.0)
                }),
                Some(_) => false,
            }
        };
        if !ahead(self.store.load_shared()?.as_ref()) {
            return Ok(false);
        }
        let changed = self.store.mutate(|draft| {
            if !ahead(draft) {
                return Ok(false);
            }
            let Some(o) = draft.as_object_mut() else { return Ok(false) };
            let mut read_through = o.get("readThrough").and_then(Value::as_object).cloned().unwrap_or_default();
            read_through.insert(chat_id, Value::Number(through_at));
            let read_through = pruned(read_through);
            let mut sequences = o.get("readThroughSequence").and_then(Value::as_object).cloned().unwrap_or_default();
            match sequence {
                Some(s) => {
                    sequences.insert(chat_id, Value::Number(s));
                }
                None => {
                    sequences.remove(chat_id);
                }
            }
            sequences.retain(|id, _| read_through.contains_key(id));
            o.insert("readThrough", Value::Object(read_through));
            o.insert("readThroughSequence", Value::Object(sequences));
            Ok(true)
        })?;
        if changed {
            self.publish()?;
        }
        Ok(changed)
    }

    /// `remove(chatId)`.
    pub fn remove(&self, chat_id: &str) -> Result<(), StoreError> {
        if self.store.load_shared()?.get("readThrough").and_then(|r| r.get(chat_id)).is_none() {
            return Ok(());
        }
        self.store.mutate(|draft| {
            if let Some(o) = draft.as_object_mut() {
                for key in ["readThrough", "readThroughSequence"] {
                    if let Some(map) = o.get_mut(key).and_then(Value::as_object_mut) {
                        map.remove(chat_id);
                    }
                }
            }
            Ok(())
        })?;
        self.publish()
    }

    fn publish(&self) -> Result<(), StoreError> {
        *self.revision.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        if let Some(on_change) = &self.on_change {
            on_change(&self.snapshot()?);
        }
        Ok(())
    }
}

fn is_visible(message: &Value) -> bool {
    matches!(message.get("role").and_then(Value::as_str), Some("user" | "assistant"))
}

/// `latestReadableMessageId(messages)`: the newest persisted user/assistant message id, which is
/// exactly what the viewer has rendered. Streaming output is not persisted yet, so the marker can
/// only ever cover output the person could actually see.
pub fn latest_readable_message_id(messages: Option<&[Value]>) -> Option<String> {
    latest_readable_message_id_by(
        messages?,
        |message| message.get("role").and_then(Value::as_str),
        |message| message.get("id").and_then(Value::as_str),
    )
}

/// [`latest_readable_message_id`] over any message type, given how to read a message's role and
/// id (the window's typed transcript uses this, so it never re-reads the chat to decide).
pub fn latest_readable_message_id_by<T>(
    messages: &[T],
    role: impl Fn(&T) -> Option<&str>,
    id: impl Fn(&T) -> Option<&str>,
) -> Option<String> {
    let newest = messages.iter().rev().find(|message| matches!(role(message), Some("user" | "assistant")))?;
    id(newest).map(str::to_owned)
}

/// `chatReadThroughAt(chat, throughMessageId?)`: the viewed message's time, or the newest visible
/// message's; unknown ids resolve to `None` so a client never advances past unseen output.
pub fn chat_read_through_at(messages: &[Value], through_message_id: Option<&str>) -> Option<f64> {
    let visible = messages.iter().filter(|m| is_visible(m));
    let created = |m: &Value| timestamp(m.get("createdAt"));
    if let Some(id) = through_message_id {
        return visible.rev().find(|m| m.get("id").and_then(Value::as_str) == Some(id)).and_then(created);
    }
    visible.filter_map(created).fold(None, |max, at| match max {
        Some(max) if at <= max => Some(max),
        _ => Some(at),
    })
}

/// `markChatReadThrough(markers, chat, throughMessageId?)`.
///
/// Returns whether the stored marker moved; an already-read chat returns `false` so callers can skip a redraw.
pub fn mark_chat_read_through(
    markers: &ChatReadMarkerStore,
    chat: Option<(&str, &[Value])>,
    through_message_id: Option<&str>,
) -> Result<bool, StoreError> {
    let Some((id, messages)) = chat else { return Ok(false) };
    let Some(through_at) = chat_read_through_at(messages, through_message_id) else { return Ok(false) };
    let sequence = match through_message_id {
        // TS: messages.length - 1 - reversed.findIndex(visible); -1 when none (unreachable here).
        None => messages.iter().rposition(is_visible).map(|i| i as f64),
        Some(wanted) => {
            messages.iter().rposition(|m| m.get("id").and_then(Value::as_str) == Some(wanted)).map(|i| i as f64)
        }
    };
    markers.mark_read(id, through_at, sequence)
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use super::*;

    #[test]
    fn mark_chat_read_through_returns_false_when_already_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let markers = ChatReadMarkerStore::new(dir.path(), None, None);
        let messages = vec![
            json!({ "id": "m1", "role": "user", "createdAt": 1000 }),
            json!({ "id": "m2", "role": "assistant", "createdAt": 2000 }),
        ];
        assert!(mark_chat_read_through(&markers, Some(("c1", &messages)), Some("m2")).expect("first mark"));
        assert!(
            !mark_chat_read_through(&markers, Some(("c1", &messages)), Some("m2")).expect("repeat mark"),
            "already-read chat must report false so warm switches skip redundant sync/redraw"
        );
    }
}
