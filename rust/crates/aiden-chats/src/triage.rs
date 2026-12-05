//! Inbox triage: Pin, Done and Snooze (`main/services/chat-triage.ts`).
//!
//! One small document (`userData/chat-triage.json`) shared by the sidebar and paired devices.
//! Each field is last-writer-wins; every write bumps the chat's triage `revision`, which a writer
//! can pass back as `if_revision` so Undo lands only when nothing else changed the chat.
//!
//! v0.1 ports the document (normalization, pruning, reads and writes). The snooze wake timer
//! (`start`, `checkSnoozes`, the 60 s wake check) and the run-attention wakers are v0.2.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::{Clock, SystemClock};
use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::{Object, Value, json};
use aiden_shared::js::is_safe_integer;

/// The triage file name.
pub const CHAT_TRIAGE_FILENAME: &str = "chat-triage.json";
/// `MAX_CHAT_TRIAGE_ENTRIES`.
pub const MAX_CHAT_TRIAGE_ENTRIES: usize = 5_000;
/// `MAX_SNOOZE_AHEAD_MS`.
pub const MAX_SNOOZE_AHEAD_MS: f64 = 366.0 * 24.0 * 60.0 * 60.0 * 1_000.0;
/// `SNOOZE_WAKE_CHECK_MS`.
pub const SNOOZE_WAKE_CHECK_MS: u64 = 60_000;

fn is_safe_chat_id(id: &str) -> bool {
    (1..=160).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b".:_-".contains(&b))
}

fn timestamp(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| is_safe_integer(*n) && *n >= 0.0)
}

/// `ChatTriageEntry`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TriageEntry {
    /// Bumped by every write to this chat; at least 1.
    pub revision: f64,
    /// When the entry last changed.
    pub updated_at: f64,
    /// Pinned since.
    pub pinned_at: Option<f64>,
    /// Marked done at.
    pub done_at: Option<f64>,
    /// Snoozed until.
    pub snoozed_until: Option<f64>,
}

impl TriageEntry {
    fn parse(value: &Value) -> Option<Self> {
        let record = value.as_object()?;
        let revision = timestamp(record.get("revision")).filter(|r| *r >= 1.0)?;
        let updated_at = timestamp(record.get("updatedAt"))?;
        Some(Self {
            revision,
            updated_at,
            pinned_at: timestamp(record.get("pinnedAt")),
            done_at: timestamp(record.get("doneAt")),
            snoozed_until: timestamp(record.get("snoozedUntil")).filter(|s| *s > 0.0),
        })
    }

    /// The stored JSON shape.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("revision", Value::Number(self.revision));
        o.insert("updatedAt", Value::Number(self.updated_at));
        for (key, value) in
            [("pinnedAt", self.pinned_at), ("doneAt", self.done_at), ("snoozedUntil", self.snoozed_until)]
        {
            if let Some(v) = value {
                o.insert(key, Value::Number(v));
            }
        }
        Value::Object(o)
    }

    fn is_empty(&self) -> bool {
        self.pinned_at.is_none() && self.done_at.is_none() && self.snoozed_until.is_none()
    }

    /// 0 holds something the person still sees, 1 a Done mark or passed snooze, 2 nothing.
    fn prune_tier(&self, now: f64) -> u8 {
        if self.is_empty() {
            2
        } else if self.pinned_at.is_some() || self.snoozed_until.is_some_and(|s| s > now) {
            0
        } else {
            1
        }
    }
}

/// `triageRevision(entry)`.
pub fn triage_revision(entry: Option<&TriageEntry>) -> f64 {
    entry.map_or(0.0, |e| e.revision)
}

fn entries_of(file: &Value) -> Vec<(String, TriageEntry)> {
    file.get("chats")
        .and_then(Value::as_object)
        .map(|chats| chats.iter().filter_map(|(id, e)| TriageEntry::parse(e).map(|e| (id.clone(), e))).collect())
        .unwrap_or_default()
}

fn file_of(entries: Vec<(String, TriageEntry)>) -> Value {
    let chats: Object = entries.into_iter().map(|(id, e)| (id, e.to_value())).collect();
    json!({ "version": 1, "chats": Value::Object(chats) })
}

/// `pruned`: empty entries go first, then Done marks and passed snoozes, then pins and live
/// snoozes; within each, the least recently changed. `keep` is never dropped.
fn pruned(mut entries: Vec<(String, TriageEntry)>, now: f64, keep: Option<&str>) -> Vec<(String, TriageEntry)> {
    if entries.len() <= MAX_CHAT_TRIAGE_ENTRIES {
        return entries;
    }
    entries.sort_by(|(id_a, a), (id_b, b)| {
        if Some(id_a.as_str()) == keep {
            return std::cmp::Ordering::Less;
        }
        if Some(id_b.as_str()) == keep {
            return std::cmp::Ordering::Greater;
        }
        a.prune_tier(now).cmp(&b.prune_tier(now)).then(b.updated_at.total_cmp(&a.updated_at))
    });
    entries.truncate(MAX_CHAT_TRIAGE_ENTRIES);
    entries
}

/// `normalizeFile(value, now)`.
pub fn normalize_file(value: &Value, now: f64) -> Value {
    let valid =
        value.get("version").and_then(Value::as_f64) == Some(1.0) && value.get("chats").is_some_and(Value::is_object);
    if !valid {
        return file_of(Vec::new());
    }
    let entries = entries_of(value).into_iter().filter(|(id, _)| is_safe_chat_id(id)).collect();
    file_of(pruned(entries, now, None))
}

/// `ChatTriagePatch`: each named field is set and the others kept.
#[derive(Debug, Clone, Default)]
pub struct TriagePatch {
    /// Pin or unpin.
    pub pinned: Option<bool>,
    /// Mark or clear Done.
    pub done: Option<bool>,
    /// `Some(Some(t))` snoozes until `t`; `Some(None)` clears the snooze.
    pub snooze_until: Option<Option<f64>>,
    /// Undo of a Done: the original time (needs `done: true` and `if_revision`).
    pub restore_done_at: Option<f64>,
}

impl TriagePatch {
    fn is_empty(&self) -> bool {
        self.pinned.is_none() && self.done.is_none() && self.snooze_until.is_none() && self.restore_done_at.is_none()
    }
}

/// `ChatTriageResult`.
#[derive(Debug, Clone, PartialEq)]
pub enum TriageResult {
    /// The write landed.
    Ok(TriageEntry),
    /// `{ ok: false, code: "invalid" }`.
    Invalid,
    /// `{ ok: false, code: "revision_conflict", entry, currentRevision }`.
    RevisionConflict {
        /// The chat's current entry.
        entry: Option<TriageEntry>,
        /// Its revision (0 when none).
        current_revision: f64,
    },
}

/// A triage snapshot: the store revision and every chat's entry, in file order.
#[derive(Debug, Clone, PartialEq)]
pub struct TriageSnapshot {
    /// Bumped on every published change.
    pub revision: u64,
    /// Chat id to entry.
    pub chats: Vec<(String, TriageEntry)>,
}

type OnChange = Arc<dyn Fn(&TriageSnapshot) + Send + Sync>;

/// `ChatTriageStore`.
pub struct ChatTriageStore {
    store: DataStore<Value>,
    clock: Arc<dyn Clock>,
    on_change: Option<OnChange>,
    revision: Mutex<u64>,
}

impl ChatTriageStore {
    /// A store over `<root>/chat-triage.json`.
    pub fn new(root: impl Into<PathBuf>, clock: Option<Arc<dyn Clock>>, on_change: Option<OnChange>) -> Self {
        let clock: Arc<dyn Clock> = clock.unwrap_or_else(|| Arc::new(SystemClock::new()));
        let normalize_clock = clock.clone();
        let store = DataStore::at(
            CHAT_TRIAGE_FILENAME,
            file_of(Vec::new()),
            root,
            DataStoreOptions {
                normalize: Some(Arc::new(move |v| normalize_file(v, normalize_clock.now_ms() as f64))),
                file_mode: Some(0o600),
                max_bytes: Some(2 * 1024 * 1024),
                ..Default::default()
            },
        );
        Self { store, clock, on_change, revision: Mutex::new(0) }
    }

    fn now(&self) -> f64 {
        self.clock.now_ms() as f64
    }

    /// `snapshot()`.
    pub fn snapshot(&self) -> Result<TriageSnapshot, StoreError> {
        Ok(TriageSnapshot {
            revision: *self.revision.lock().unwrap_or_else(PoisonError::into_inner),
            chats: entries_of(&self.store.load()?),
        })
    }

    /// `get(chatId)`.
    pub fn get(&self, chat_id: &str) -> Result<Option<TriageEntry>, StoreError> {
        Ok(entries_of(&self.store.load()?).into_iter().find(|(id, _)| id == chat_id).map(|(_, e)| e))
    }

    /// `set(chatId, patch, { ifRevision })`.
    pub fn set(
        &self,
        chat_id: &str,
        patch: &TriagePatch,
        if_revision: Option<f64>,
    ) -> Result<TriageResult, StoreError> {
        let now = self.now();
        let is_ts = |n: f64| is_safe_integer(n) && n >= 0.0;
        if !is_safe_chat_id(chat_id) || patch.is_empty() {
            return Ok(TriageResult::Invalid);
        }
        if let Some(restore) = patch.restore_done_at
            && (patch.done != Some(true) || if_revision.is_none() || !is_ts(restore) || restore > now)
        {
            return Ok(TriageResult::Invalid);
        }
        if let Some(Some(until)) = patch.snooze_until
            && (!is_ts(until) || until <= 0.0 || until > now + MAX_SNOOZE_AHEAD_MS)
        {
            return Ok(TriageResult::Invalid);
        }
        if if_revision.is_some_and(|r| !is_ts(r)) {
            return Ok(TriageResult::Invalid);
        }
        let result = self.store.mutate(|draft| {
            let mut entries = entries_of(draft);
            let current = entries.iter().find(|(id, _)| id == chat_id).map(|(_, e)| e.clone());
            if let Some(expected) = if_revision
                && expected != triage_revision(current.as_ref())
            {
                return Ok(TriageResult::RevisionConflict {
                    current_revision: triage_revision(current.as_ref()),
                    entry: current,
                });
            }
            let mut next = current.clone().unwrap_or_default();
            next.revision = triage_revision(current.as_ref()) + 1.0;
            next.updated_at = now;
            match patch.pinned {
                Some(true) => next.pinned_at = Some(current.as_ref().and_then(|c| c.pinned_at).unwrap_or(now)),
                Some(false) => next.pinned_at = None,
                None => {}
            }
            match patch.done {
                Some(true) => next.done_at = Some(patch.restore_done_at.unwrap_or(now)),
                Some(false) => next.done_at = None,
                None => {}
            }
            match patch.snooze_until {
                Some(Some(until)) if until > now => next.snoozed_until = Some(until),
                Some(_) => next.snoozed_until = None,
                None => {}
            }
            match entries.iter_mut().find(|(id, _)| id == chat_id) {
                Some(slot) => slot.1 = next.clone(),
                None => entries.push((chat_id.to_owned(), next.clone())),
            }
            *draft = file_of(pruned(entries, now, Some(chat_id)));
            Ok(TriageResult::Ok(next))
        })?;
        if matches!(result, TriageResult::Ok(_)) {
            self.publish()?;
        }
        Ok(result)
    }

    /// `wake(chatId)`: clear only the snooze, now.
    pub fn wake(&self, chat_id: &str) -> Result<bool, StoreError> {
        if self.get(chat_id)?.and_then(|e| e.snoozed_until).is_none() {
            return Ok(false);
        }
        let now = self.now();
        let changed = self.store.mutate(|draft| {
            let mut entries = entries_of(draft);
            let Some((_, entry)) = entries.iter_mut().find(|(id, _)| id == chat_id) else { return Ok(false) };
            if entry.snoozed_until.is_none() {
                return Ok(false);
            }
            entry.snoozed_until = None;
            entry.revision += 1.0;
            entry.updated_at = now;
            *draft = file_of(entries);
            Ok(true)
        })?;
        if changed {
            self.publish()?;
        }
        Ok(changed)
    }

    /// `remove(chatId)`.
    pub fn remove(&self, chat_id: &str) -> Result<(), StoreError> {
        if self.get(chat_id)?.is_none() {
            return Ok(());
        }
        self.store.mutate(|draft| {
            if let Some(chats) = draft.as_object_mut().and_then(|o| o.get_mut("chats")).and_then(Value::as_object_mut) {
                chats.remove(chat_id);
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
