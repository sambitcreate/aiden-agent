//! What `aiden serve` remembers for its tasks' checks: the JSON a check returned, how often it ran
//! and when it last woke its task, for pre-checks and watches alike (`schedule-codemode-state.json`,
//! `createCliCodemodeStateStore` and `createCliCodemodeWakeLimiter` in `packages/cli/src/schedules.ts`).

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use aiden_fs::{VersionedJsonFile, VersionedJsonOptions};
use aiden_json::{Object, Value};
use aiden_schedule::notification_gate::local_day_key;
use aiden_schedule::trigger::{TRIGGER_MIN_GAP_MS, TRIGGER_PER_DAY_LIMIT};
use aiden_schedule::tz::system_timezone;

pub const CODEMODE_STATE_FILE: &str = "schedule-codemode-state.json";

const FILE_OPTIONS: VersionedJsonOptions = VersionedJsonOptions {
    schema_version: 1,
    max_bytes: 4 * 1024 * 1024,
    file_mode: 0o600,
    version_of: |document| document.get("version").and_then(Value::as_i64),
    is_safe: |document| {
        let Some(document) = document.as_object() else { return false };
        match document.get("version") {
            Some(version) => version.as_i64() == Some(1) && document.get("entries").is_some_and(Value::is_object),
            // The unversioned file earlier releases wrote: one record per task.
            None => document.values().all(Value::is_object),
        }
    },
};

/// What one check starts from.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SavedCheck {
    pub(crate) state: Option<serde_json::Value>,
    pub(crate) runs: u64,
}

/// A wake written down before it is delivered, so a crash can't deliver it twice.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WakeReservation {
    now_ms: i64,
    /// What the record held before: its day, that day's count and its last wake.
    before: [Option<Value>; 3],
}

const LIMIT_KEYS: [&str; 3] = ["dayKey", "runsToday", "lastWakeAt"];

pub(crate) struct CliCodemodeState {
    file: Mutex<(VersionedJsonFile, Object)>,
}

fn entries_of(document: Option<Value>) -> Object {
    match document {
        Some(Value::Object(mut document)) if document.contains_key("version") => match document.remove("entries") {
            Some(Value::Object(entries)) => entries,
            _ => Object::new(),
        },
        Some(Value::Object(entries)) => entries,
        _ => Object::new(),
    }
}

impl CliCodemodeState {
    /// Reads the file. One that can't be read is kept, and no state is saved over it.
    pub(crate) fn open(agent_dir: &Path) -> Self {
        let path = agent_dir.join(CODEMODE_STATE_FILE);
        let (file, document) = VersionedJsonFile::open(&path, FILE_OPTIONS);
        if let Some(refusal) = file.refusal() {
            eprintln!("aiden: {} could not be read, so checks can't save their state: {refusal}", path.display());
        }
        if let Some(version) = file.newer_version() {
            eprintln!(
                "aiden: detected newer codemode state schema v{version} at {} (supports v1); isolating reads and writes to {}",
                path.display(),
                file.active_path().display()
            );
        }
        Self { file: Mutex::new((file, entries_of(document))) }
    }

    /// Reads or changes the records; a change that can't be written is undone.
    fn with_entries<T>(&self, change: impl FnOnce(&mut Object) -> T) -> Result<T, String> {
        let mut guard = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let (file, entries) = &mut *guard;
        if file.changed_on_disk() {
            let document = file.reload();
            if file.refusal().is_none() {
                *entries = entries_of(document);
            }
        }
        let mut next = entries.clone();
        let result = change(&mut next);
        if next != *entries {
            let document = Object::from_iter([("version", Value::from(1)), ("entries", Value::Object(next.clone()))]);
            file.write(&Value::Object(document)).map_err(|error| error.to_string())?;
            *entries = next;
        }
        Ok(result)
    }

    pub(crate) fn saved(&self, task_id: &str) -> SavedCheck {
        self.with_entries(|entries| {
            let Some(record) = entries.get(task_id) else { return SavedCheck::default() };
            SavedCheck {
                state: record.get("state").and_then(|state| serde_json::from_str(&aiden_json::to_string(state)).ok()),
                runs: record.get("runs").and_then(counted).unwrap_or_default(),
            }
        })
        .unwrap_or_default()
    }

    /// A finished check: `state` replaces what was saved, `None` keeps it.
    pub(crate) fn commit(&self, task_id: &str, state: Option<&serde_json::Value>, now_ms: i64) -> Result<(), String> {
        self.with_entries(|entries| {
            edit_record(entries, task_id, now_ms, |record| {
                if let Some(state) = state.and_then(|state| aiden_json::parse(&state.to_string()).ok()) {
                    record.insert("state".to_owned(), state);
                }
                let runs = record.get("runs").and_then(counted).unwrap_or_default();
                record.insert("runs".to_owned(), count(runs.saturating_add(1)));
                record.insert("updatedAt".to_owned(), Value::from(now_ms));
            });
        })
    }

    /// `reserve`: at most one wake every five minutes and 48 a day; `None` when that is used up.
    pub(crate) fn reserve_wake(&self, task_id: &str, now_ms: i64) -> Result<Option<WakeReservation>, String> {
        let today = local_day_key(now_ms, &system_timezone());
        self.with_entries(|entries| {
            let before = LIMIT_KEYS.map(|key| entries.get(task_id).and_then(|record| record.get(key)).cloned());
            let same_day = before[0].as_ref().and_then(Value::as_str) == Some(today.as_str());
            let woken = before[1].as_ref().and_then(counted).filter(|_| same_day).unwrap_or_default();
            let too_soon =
                before[2].as_ref().and_then(Value::as_i64).is_some_and(|at| now_ms - at < TRIGGER_MIN_GAP_MS);
            if too_soon || woken >= TRIGGER_PER_DAY_LIMIT as u64 {
                return None;
            }
            edit_record(entries, task_id, now_ms, |record| {
                record.insert("dayKey".to_owned(), Value::from(today));
                record.insert("runsToday".to_owned(), count(woken + 1));
                record.insert("lastWakeAt".to_owned(), Value::from(now_ms));
            });
            Some(WakeReservation { now_ms, before })
        })
    }

    /// `refund`: a wake that never reached the model doesn't use up the task's share.
    pub(crate) fn refund_wake(&self, task_id: &str, reservation: WakeReservation) -> Result<(), String> {
        self.with_entries(|entries| {
            let Some(Value::Object(record)) = entries.get_mut(task_id) else { return };
            if record.get("lastWakeAt").and_then(Value::as_i64) != Some(reservation.now_ms) {
                return;
            }
            for (key, before) in LIMIT_KEYS.into_iter().zip(reservation.before) {
                match before {
                    Some(value) => drop(record.insert(key.to_owned(), value)),
                    None => drop(record.remove(key)),
                }
            }
        })
    }

    /// A removed task leaves no record.
    pub(crate) fn remove(&self, task_id: &str) -> Result<(), String> {
        self.with_entries(|entries| drop(entries.remove(task_id)))
    }
}

fn counted(value: &Value) -> Option<u64> {
    value.as_i64().and_then(|value| u64::try_from(value).ok())
}

fn count(value: u64) -> Value {
    Value::from(i64::try_from(value).unwrap_or(i64::MAX))
}

/// Changes a task's record, or starts one.
fn edit_record(entries: &mut Object, task_id: &str, now_ms: i64, change: impl FnOnce(&mut Object)) {
    let mut record = match entries.get(task_id) {
        Some(Value::Object(record)) => record.clone(),
        _ => Object::from_iter([("runs", Value::from(0)), ("updatedAt", Value::from(now_ms))]),
    };
    change(&mut record);
    entries.insert(task_id.to_owned(), Value::Object(record));
}
