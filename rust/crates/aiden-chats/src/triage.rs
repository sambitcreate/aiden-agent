//! Inbox triage: Pin, Done and Snooze (`main/services/chat-triage.ts`).
//!
//! One small document (`userData/chat-triage.json`) shared by the sidebar and paired devices.
//! Each field is last-writer-wins; every write bumps the chat's triage `revision`, which a writer
//! can pass back as `if_revision` so Undo lands only when nothing else changed the chat.
//!
//! v0.1 ports the document (normalization, pruning, reads and writes). The snooze wake timer
//! (`start`, `checkSnoozes`, the 60 s wake check) and the run-attention wakers are v0.2.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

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

    /// The JSON shape a renderer sends (`ChatTriagePatch`), or `None` when it is not one.
    pub fn parse(value: &Value) -> Option<Self> {
        let record = value.as_object()?;
        if record.is_empty()
            || record.keys().any(|k| !matches!(k.as_str(), "pinned" | "done" | "snoozeUntil" | "restoreDoneAt"))
        {
            return None;
        }
        let optional_bool = |key: &str| -> Option<Option<bool>> {
            match record.get(key) {
                None => Some(None),
                Some(Value::Bool(v)) => Some(Some(*v)),
                Some(_) => None,
            }
        };
        let pinned = optional_bool("pinned")?;
        let done = optional_bool("done")?;
        let restore_done_at = match record.get("restoreDoneAt") {
            None => None,
            Some(v) => {
                let at = timestamp(Some(v))?;
                if done != Some(true) {
                    return None;
                }
                Some(at)
            }
        };
        let snooze_until = match record.get("snoozeUntil") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(v) => Some(Some(timestamp(Some(v)).filter(|n| *n > 0.0)?)),
        };
        Some(Self { pinned, done, snooze_until, restore_done_at })
    }

    /// The stored JSON shape of a patch (only the fields it names).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        if let Some(pinned) = self.pinned {
            o.insert("pinned", Value::Bool(pinned));
        }
        if let Some(done) = self.done {
            o.insert("done", Value::Bool(done));
        }
        if let Some(restore) = self.restore_done_at {
            o.insert("restoreDoneAt", Value::Number(restore));
        }
        if let Some(snooze) = self.snooze_until {
            o.insert("snoozeUntil", snooze.map_or(Value::Null, Value::Number));
        }
        Value::Object(o)
    }
}

/// `isChatTriagePatch(value)`.
pub fn is_chat_triage_patch(value: &Value) -> bool {
    TriagePatch::parse(value).is_some()
}

/// `inverseTriagePatch(before, patch, lastAssistantAt)`.
pub fn inverse_triage_patch(
    before: Option<&TriageEntry>,
    patch: &TriagePatch,
    last_assistant_at: Option<f64>,
) -> TriagePatch {
    let mut inverse = TriagePatch::default();
    if patch.pinned.is_some() {
        inverse.pinned = Some(before.is_some_and(|b| b.pinned_at.is_some()));
    }
    if patch.done.is_some() {
        let done = before.is_some_and(|b| b.done_at.is_some_and(|d| last_assistant_at.is_none_or(|last| last <= d)));
        inverse.done = Some(done);
        if done && let Some(before) = before {
            inverse.restore_done_at = before.done_at;
        }
    }
    if patch.snooze_until.is_some() {
        inverse.snooze_until = Some(before.and_then(|b| b.snoozed_until));
    }
    inverse
}

/// `SnoozePreset`.
pub const SNOOZE_PRESET_LABELS: [(&str, &str); 4] =
    [("hour", "1 hour"), ("evening", "This evening"), ("tomorrow", "Tomorrow"), ("next_week", "Next week")];

/// `SnoozeOption`.
#[derive(Debug, Clone, PartialEq)]
pub struct SnoozeOption {
    /// `hour`, `evening`, `tomorrow` or `next_week`.
    pub preset: &'static str,
    /// The label the sidebar shows.
    pub label: &'static str,
    /// Epoch ms, in the acting device's time zone.
    pub until: f64,
}

const SNOOZE_HOUR_MS: i64 = 60 * 60 * 1_000;
const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

/// Days since 1970-01-01 for a civil date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `snoozeOptions(now)` with an explicit local offset (ms east of UTC).
///
/// The window and the sidebar share this; the host passes its own offset, because
/// `Date` reads the device's local clock and a process-wide local offset is not sound to
/// query from library code.
pub fn snooze_options(now_ms: i64, local_offset_ms: i64) -> Vec<SnoozeOption> {
    let local = now_ms + local_offset_ms;
    let days = local.div_euclid(DAY_MS);
    // 1970-01-01 was a Thursday; JS `getDay` counts Sunday as 0.
    let weekday = (4 + days).rem_euclid(7);
    let at_local = |day_offset: i64, hour: i64| -> f64 {
        ((days + day_offset) * DAY_MS + hour * 3_600_000 - local_offset_ms) as f64
    };
    let hour = now_ms + SNOOZE_HOUR_MS;
    let mut options = vec![SnoozeOption { preset: "hour", label: SNOOZE_PRESET_LABELS[0].1, until: hour as f64 }];
    let evening = at_local(0, 18);
    if evening > hour as f64 {
        options.push(SnoozeOption { preset: "evening", label: SNOOZE_PRESET_LABELS[1].1, until: evening });
    }
    options.push(SnoozeOption { preset: "tomorrow", label: SNOOZE_PRESET_LABELS[2].1, until: at_local(1, 9) });
    // Monday is day 1. The next Monday strictly after tomorrow.
    let next_monday = (8 - weekday).rem_euclid(7);
    let next_monday = if next_monday == 0 { 7 } else { next_monday };
    let days_to_monday = if next_monday < 2 { next_monday + 7 } else { next_monday };
    options.push(SnoozeOption {
        preset: "next_week",
        label: SNOOZE_PRESET_LABELS[3].1,
        until: at_local(days_to_monday, 9),
    });
    options
}

/// The epoch ms of a local wall-clock time, for callers holding a `Date`-shaped value.
pub fn local_epoch_ms(year: i64, month: i64, day: i64, hour: i64, minute: i64, local_offset_ms: i64) -> i64 {
    days_from_civil(year, month, day) * DAY_MS + hour * 3_600_000 + minute * 60_000 - local_offset_ms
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

/// A fallible change listener: `Err` is logged, never passed back to the writer.
pub type OnChangeResult = Arc<dyn Fn(&TriageSnapshot) -> Result<(), String> + Send + Sync>;
/// `logError(message, error)`.
pub type TriageLogError = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// A run-registry listener (`onChange`).
pub type AttentionListener = Arc<dyn Fn(&AttentionRun, bool) + Send + Sync>;

/// The timer the snooze wake-up arms (`setTimer`/`clearTimer`).
pub trait TriageTimer: Send + Sync {
    /// Run `callback` after `ms`; returns a handle for [`Self::clear`].
    fn set(&self, callback: Arc<dyn Fn() + Send + Sync>, ms: u64) -> u64;
    /// Cancel a timer that has not fired.
    fn clear(&self, handle: u64);
}

/// The process-wide timer (`setTimeout(...).unref()`): a detached thread per timer that waits
/// on a channel, so [`TriageTimer::clear`] cancels it at once instead of leaving it asleep.
#[derive(Default)]
pub struct SystemTriageTimer {
    next: AtomicU64,
    live: Arc<Mutex<HashMap<u64, std::sync::mpsc::Sender<()>>>>,
}

impl TriageTimer for SystemTriageTimer {
    fn set(&self, callback: Arc<dyn Fn() + Send + Sync>, ms: u64) -> u64 {
        let handle = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        // The sender stays in `live` until the timer fires or is cleared: dropping it early
        // would end the wait at once (`Disconnected`) and fire the timer immediately.
        let (cancel, cancelled) = std::sync::mpsc::channel::<()>();
        self.live.lock().unwrap_or_else(PoisonError::into_inner).insert(handle, cancel);
        let live = self.live.clone();
        std::thread::spawn(move || {
            let waited = cancelled.recv_timeout(Duration::from_millis(ms));
            // Only a full wait fires; a clear (message or dropped sender) cancels.
            let fired = matches!(waited, Err(std::sync::mpsc::RecvTimeoutError::Timeout))
                && live.lock().unwrap_or_else(PoisonError::into_inner).remove(&handle).is_some();
            if fired {
                callback();
            }
        });
        handle
    }

    fn clear(&self, handle: u64) {
        if let Some(cancel) = self.live.lock().unwrap_or_else(PoisonError::into_inner).remove(&handle) {
            cancel.send(()).ok();
        }
    }
}

impl Drop for SystemTriageTimer {
    /// Nothing can clear or want these timers any more: their threads end without firing.
    fn drop(&mut self) {
        self.live.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

/// `ChatTriageStoreOptions`.
#[derive(Default, Clone)]
pub struct ChatTriageStoreOptions {
    /// The clock.
    pub clock: Option<Arc<dyn Clock>>,
    /// A listener for every committed change.
    pub on_change: Option<OnChange>,
    /// A listener that can fail; a failure is logged and the write still stands.
    pub on_change_result: Option<OnChangeResult>,
    /// `logError(message, error)`.
    pub log_error: Option<TriageLogError>,
    /// The snooze timer.
    pub timer: Option<Arc<dyn TriageTimer>>,
}

/// `ChatTriageStore`.
///
/// The store is shared through an `Arc` internally so a snooze timer can wake it without the
/// caller having to hold one.
pub struct ChatTriageStore {
    inner: Arc<Inner>,
}

struct Inner {
    store: DataStore<Value>,
    clock: Arc<dyn Clock>,
    on_change: Option<OnChange>,
    on_change_result: Option<OnChangeResult>,
    log_error: Option<TriageLogError>,
    timer: Arc<dyn TriageTimer>,
    revision: Mutex<u64>,
    started: Mutex<bool>,
    timer_handle: Mutex<Option<u64>>,
    self_ref: std::sync::Weak<Inner>,
}

impl ChatTriageStore {
    /// A store over `<root>/chat-triage.json`.
    pub fn new(root: impl Into<PathBuf>, clock: Option<Arc<dyn Clock>>, on_change: Option<OnChange>) -> Self {
        Self::with_options(root, ChatTriageStoreOptions { clock, on_change, ..Default::default() })
    }

    /// A store with timers and listeners.
    pub fn with_options(root: impl Into<PathBuf>, options: ChatTriageStoreOptions) -> Self {
        let clock: Arc<dyn Clock> = options.clock.unwrap_or_else(|| Arc::new(SystemClock::new()));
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
        let inner = Arc::new_cyclic(|self_ref| Inner {
            store,
            clock,
            on_change: options.on_change,
            on_change_result: options.on_change_result,
            log_error: options.log_error,
            timer: options.timer.unwrap_or_else(|| Arc::new(SystemTriageTimer::default())),
            revision: Mutex::new(0),
            started: Mutex::new(false),
            timer_handle: Mutex::new(None),
            self_ref: self_ref.clone(),
        });
        Self { inner }
    }

    /// `snapshot()`.
    pub fn snapshot(&self) -> Result<TriageSnapshot, StoreError> {
        self.inner.snapshot()
    }

    /// `get(chatId)`.
    pub fn get(&self, chat_id: &str) -> Result<Option<TriageEntry>, StoreError> {
        self.inner.get(chat_id)
    }

    /// `set(chatId, patch, { ifRevision })`.
    pub fn set(
        &self,
        chat_id: &str,
        patch: &TriagePatch,
        if_revision: Option<f64>,
    ) -> Result<TriageResult, StoreError> {
        self.inner.set(chat_id, patch, if_revision)
    }

    /// `wake(chatId)`: clear only the snooze, now.
    pub fn wake(&self, chat_id: &str) -> Result<bool, StoreError> {
        self.inner.wake(chat_id)
    }

    /// `remove(chatId)`.
    pub fn remove(&self, chat_id: &str) -> Result<(), StoreError> {
        self.inner.remove(chat_id)
    }

    /// `start()`: clear snoozes that passed while the app was closed and arm the timer.
    /// Safe to call more than once.
    pub fn start(&self) -> Result<(), StoreError> {
        self.inner.start()
    }

    /// `checkSnoozes()`: clear every passed snooze and re-arm, after a resume or unlock.
    /// Does nothing before [`Self::start`].
    pub fn check_snoozes(&self) -> Result<(), StoreError> {
        self.inner.check_snoozes()
    }

    /// `dispose()`: stop the timer.
    pub fn dispose(&self) {
        self.inner.dispose();
    }
}

impl Inner {
    fn now(&self) -> f64 {
        self.clock.now_ms() as f64
    }

    fn snapshot(&self) -> Result<TriageSnapshot, StoreError> {
        Ok(TriageSnapshot {
            revision: *self.revision.lock().unwrap_or_else(PoisonError::into_inner),
            chats: entries_of(&self.store.load()?),
        })
    }

    fn get(&self, chat_id: &str) -> Result<Option<TriageEntry>, StoreError> {
        Ok(entries_of(&self.store.load()?).into_iter().find(|(id, _)| id == chat_id).map(|(_, e)| e))
    }

    fn set(&self, chat_id: &str, patch: &TriagePatch, if_revision: Option<f64>) -> Result<TriageResult, StoreError> {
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
            self.publish_then_arm()?;
        }
        Ok(result)
    }

    fn wake(&self, chat_id: &str) -> Result<bool, StoreError> {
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
            self.publish_then_arm()?;
        }
        Ok(changed)
    }

    fn remove(&self, chat_id: &str) -> Result<(), StoreError> {
        if self.get(chat_id)?.is_none() {
            return Ok(());
        }
        self.store.mutate(|draft| {
            if let Some(chats) = draft.as_object_mut().and_then(|o| o.get_mut("chats")).and_then(Value::as_object_mut) {
                chats.remove(chat_id);
            }
            Ok(())
        })?;
        self.publish_then_arm()
    }

    fn start(&self) -> Result<(), StoreError> {
        *self.started.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.expire()
    }

    fn check_snoozes(&self) -> Result<(), StoreError> {
        if !*self.started.lock().unwrap_or_else(PoisonError::into_inner) {
            return Ok(());
        }
        self.expire()
    }

    fn dispose(&self) {
        *self.started.lock().unwrap_or_else(PoisonError::into_inner) = false;
        self.clear_timer();
    }

    fn clear_timer(&self) {
        let handle = self.timer_handle.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(handle) = handle {
            self.timer.clear(handle);
        }
    }

    /// Clear every passed snooze, then arm the timer for the next one. The timer is re-armed even
    /// when the clear fails, so one failed write never stops later snoozes.
    fn expire(&self) -> Result<(), StoreError> {
        let result = (|| -> Result<(), StoreError> {
            let now = self.now();
            let due =
                entries_of(&self.store.load()?).iter().any(|(_, entry)| entry.snoozed_until.is_some_and(|s| s <= now));
            if !due {
                return Ok(());
            }
            let changed = self.store.mutate(|draft| {
                let mut entries = entries_of(draft);
                let mut any = false;
                for (_, entry) in &mut entries {
                    if entry.snoozed_until.is_some_and(|s| s <= now) {
                        entry.snoozed_until = None;
                        entry.revision += 1.0;
                        entry.updated_at = now;
                        any = true;
                    }
                }
                if any {
                    *draft = file_of(entries);
                }
                Ok(any)
            })?;
            if !changed {
                return Ok(());
            }
            if let Err(error) = self.publish() {
                self.log("Could not announce a chat's snooze ending.", &error);
            }
            Ok(())
        })();
        if result.is_err() {
            // The cached deadline is still in the past when its durable clear fails.
            self.schedule(SNOOZE_WAKE_CHECK_MS as f64);
            return result;
        }
        self.arm();
        Ok(())
    }

    fn log(&self, message: &str, error: &dyn std::fmt::Display) {
        if let Some(log) = &self.log_error {
            log(message, &error.to_string());
        }
    }

    fn arm(&self) {
        self.clear_timer();
        if !*self.started.lock().unwrap_or_else(PoisonError::into_inner) {
            return;
        }
        match self.store.load() {
            Ok(file) => {
                let now = self.now();
                let next = entries_of(&file)
                    .iter()
                    .filter_map(|(_, entry)| entry.snoozed_until)
                    .fold(None::<f64>, |next, until| Some(next.map_or(until, |n: f64| n.min(until))));
                if let Some(next) = next {
                    self.schedule((next - now).max(0.0));
                }
            }
            // An unreadable store retries on the next check rather than never.
            Err(_) => self.schedule(SNOOZE_WAKE_CHECK_MS as f64),
        }
    }

    fn schedule(&self, delay: f64) {
        if !*self.started.lock().unwrap_or_else(PoisonError::into_inner) {
            return;
        }
        self.clear_timer();
        let ms = delay.min(SNOOZE_WAKE_CHECK_MS as f64).max(0.0) as u64;
        let weak = self.self_ref.clone();
        let callback: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(inner) = weak.upgrade() {
                *inner.timer_handle.lock().unwrap_or_else(PoisonError::into_inner) = None;
                inner.expire().ok();
            }
        });
        let handle = self.timer.set(callback, ms);
        *self.timer_handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
    }

    /// Tell listeners about a committed write (a failing listener is logged, never passed back),
    /// then re-arm the wake timer.
    fn publish_then_arm(&self) -> Result<(), StoreError> {
        if let Err(error) = self.publish() {
            self.log("Could not announce a chat triage change.", &error);
        }
        self.arm();
        Ok(())
    }

    fn publish(&self) -> Result<(), StoreError> {
        *self.revision.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        let snapshot = self.snapshot()?;
        if let Some(on_change) = &self.on_change {
            on_change(&snapshot);
        }
        if let Some(on_change) = &self.on_change_result
            && let Err(error) = on_change(&snapshot)
        {
            return Err(StoreError::other(error));
        }
        Ok(())
    }
}

/// A parsed `chats:setTriage` request.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatTriageRequest {
    /// The chat.
    pub chat_id: String,
    /// Only the known fields the renderer named.
    pub patch: Value,
    /// The revision the writer last saw.
    pub if_revision: Option<f64>,
}

/// `parseChatTriageRequest(id, patch, ifRevision)`.
pub fn parse_chat_triage_request(
    id: &Value,
    patch: &Value,
    if_revision: Option<&Value>,
) -> Result<ChatTriageRequest, String> {
    let Some(id) = id.as_str().filter(|id| is_safe_chat_id(id)) else {
        return Err("Expected a chat id for \"id\".".to_owned());
    };
    let Some(parsed) = TriagePatch::parse(patch) else {
        return Err("Expected a triage change with pinned, done or snoozeUntil.".to_owned());
    };
    let if_revision = match if_revision {
        None => None,
        Some(Value::Number(n)) if is_safe_integer(*n) && *n >= 0.0 => Some(*n),
        Some(_) => return Err("Expected a whole number for \"ifRevision\".".to_owned()),
    };
    Ok(ChatTriageRequest { chat_id: id.to_owned(), patch: parsed.to_value(), if_revision })
}

/// `setChatTriageFromRenderer`: refuse a chat this host does not list, a Bot's chat and a
/// feature-owned chat before the store keeps an entry nothing lists.
pub fn set_chat_triage_from_renderer(
    chats: &[Object],
    triage: &ChatTriageStore,
    id: &Value,
    patch: &Value,
    if_revision: Option<&Value>,
) -> Result<TriageResult, String> {
    let request = parse_chat_triage_request(id, patch, if_revision)?;
    let Some(chat) = chats.iter().find(|chat| chat.get("id").and_then(Value::as_str) == Some(&request.chat_id)) else {
        return Err("This chat no longer exists.".to_owned());
    };
    if !matches!(crate::contracts::chat_surface(chat), "regular" | "assistant") {
        return Err("This chat no longer exists.".to_owned());
    }
    let parsed = TriagePatch::parse(&request.patch).ok_or_else(|| "Expected a triage change.".to_owned())?;
    triage.set(&request.chat_id, &parsed, request.if_revision).map_err(|error| error.to_string())
}

/// One run summary as the host publishes it (`HostRunSummary`), narrowed to the triage signal.
#[derive(Debug, Clone, PartialEq)]
pub struct AttentionRun {
    /// The run.
    pub run_id: String,
    /// The chat it belongs to.
    pub chat_id: String,
    /// `working`, `needs_approval`, `needs_input`, `failed`, `done`, ...
    pub state: String,
    /// Approvals it is waiting on.
    pub pending_approval_ids: Vec<String>,
    /// Questions it is waiting on.
    pub pending_question_ids: Vec<String>,
}

/// The run registry (`HostRunRegistry.onChange`).
pub trait AttentionRunSource: Send + Sync {
    /// Listen until the returned subscription is dropped.
    fn on_change(&self, listener: AttentionListener) -> crate::store::Subscription;
}

/// Run states that need the person, by class: an approval and a question are both a wait on the
/// person, so a run that moves from one to the other is still the same wait.
fn waking_class(state: &str) -> Option<&'static str> {
    match state {
        "needs_approval" | "needs_input" => Some("waiting"),
        "failed" => Some("failed"),
        _ => None,
    }
}

/// `wakeTriageOnAttention`: wake a snoozed chat when one of its runs starts waiting on the person,
/// asks a new thing, or fails. Other notifications about a run already waiting leave the snooze.
pub fn wake_triage_on_attention(
    runs: Arc<dyn AttentionRunSource>,
    triage: Arc<ChatTriageStore>,
) -> crate::store::Subscription {
    #[derive(Clone)]
    struct Seen {
        state: String,
        prompts: HashSet<String>,
    }
    let seen: Arc<Mutex<HashMap<String, Seen>>> = Arc::default();
    let listener_seen = seen.clone();
    runs.on_change(Arc::new(move |summary, removed| {
        let mut seen = listener_seen.lock().unwrap_or_else(PoisonError::into_inner);
        if removed {
            seen.remove(&summary.run_id);
            return;
        }
        let before = seen.get(&summary.run_id).cloned();
        let prompts: HashSet<String> =
            summary.pending_approval_ids.iter().chain(summary.pending_question_ids.iter()).cloned().collect();
        seen.insert(summary.run_id.clone(), Seen { state: summary.state.clone(), prompts: prompts.clone() });
        let Some(waking) = waking_class(&summary.state) else { return };
        let entered = before.as_ref().is_none_or(|b| waking_class(&b.state) != Some(waking));
        let asked = prompts.iter().any(|id| before.as_ref().is_none_or(|b| !b.prompts.contains(id)));
        if !entered && !asked {
            return;
        }
        triage.wake(&summary.chat_id).ok();
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_process_timer_waits_its_full_delay_fires_once_and_can_be_cleared() {
        let timer = SystemTriageTimer::default();
        let (fired, fires) = std::sync::mpsc::channel::<&'static str>();
        let late = fired.clone();
        let cleared = fired.clone();
        let quick = fired.clone();
        timer.set(Arc::new(move || late.send("late").unwrap_or(())), 60_000);
        let handle = timer.set(Arc::new(move || cleared.send("cleared").unwrap_or(())), 30);
        timer.clear(handle);
        timer.set(Arc::new(move || quick.send("quick").unwrap_or(())), 30);
        drop(fired);
        assert_eq!(fires.recv_timeout(Duration::from_secs(10)), Ok("quick"));
        // Neither the long timer nor the cleared one fires early.
        assert_eq!(fires.recv_timeout(Duration::from_millis(300)), Err(std::sync::mpsc::RecvTimeoutError::Timeout));
        // Its thread ends with the timer, well before the minute is up, and without firing.
        drop(timer);
        assert_eq!(fires.recv_timeout(Duration::from_secs(10)), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
    }
}
