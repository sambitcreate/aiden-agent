//! Ports `main/services/schedule-store-envelope.ts`.
//!
//! `schedules.json` on disk: `{"version":1,"tasks":[...]}`, shared with the Electron app.
//!
//! - A bare array (older apps) is read too, and written back as the envelope.
//! - Every write starts from the stored records, so a field this app does not know keeps its value,
//!   and a record it cannot read at all is written back unchanged.
//! - A task that uses a schedule option this app cannot run is listed as off and never fires here.
//!   What is stored for it, including whether it is on, stays as the other app left it.
//! - A file that cannot be read is never replaced (see [`VersionedJsonFile`]).

use std::collections::HashMap;
use std::path::Path;

use aiden_fs::{StoreError, VersionedJsonFile, VersionedJsonOptions};
use aiden_json::{Object, Value};

use crate::run_ledger::versioned_records;
use crate::store_validation::check_stored_task;
use crate::trigger::{parse_scheduled_task_precheck, parse_scheduled_task_trigger};
use crate::types::ScheduledTask;

/// `schedules.json`.
pub const SCHEDULE_TASKS_FILE: &str = "schedules.json";
/// `SCHEDULE_TASKS_MAX_BYTES`.
pub const SCHEDULE_TASKS_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Shown on a task that only a newer app can run, and returned when it is edited or turned on here.
pub const TASK_NEEDS_NEWER_APP: &str = "This automation uses an option this version of Aiden can't run yet. It stays off here, and its saved settings are kept.";
/// What a task that can't run as it is stored says before the reason.
pub(crate) const NEEDS_ATTENTION: &str = "Needs attention: ";

/// Shown on a task `aiden serve` has no way to start, and returned when it is edited or turned on there.
pub const TASK_NEEDS_DESKTOP_APP: &str =
    "This automation runs in the desktop app only. It stays off here, and its saved settings are kept.";

/// The program that runs the tasks. A task it can't start stays off there, and unchanged on disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScheduleHost {
    #[default]
    Desktop,
    /// `aiden serve`: schedules, pre-checks and JavaScript watches, but none of the triggers that
    /// need the desktop app's connectors, link receiver or page checks.
    Server,
}

const FILE_OPTIONS: VersionedJsonOptions = VersionedJsonOptions {
    schema_version: 1,
    max_bytes: SCHEDULE_TASKS_MAX_BYTES,
    file_mode: 0o600,
    version_of: |document| if document.is_array() { None } else { document.get("version").and_then(Value::as_i64) },
    is_safe: |document| {
        document.is_array()
            || (document.get("version").and_then(Value::as_i64) == Some(1)
                && document.get("tasks").is_some_and(Value::is_array))
    },
};

/// What is stored for one task.
struct TaskSource {
    /// The stored record, with every field.
    record: Object,
    /// The fields this app read from `record`, before it was checked.
    known: Object,
    /// The task as loaded or last written.
    task: ScheduledTask,
    /// Why this program can't run the task, whatever its owner chose.
    kept_off: Option<&'static str>,
    /// Why the task can't run as it is stored, until somebody saves it again.
    problem: Option<String>,
    /// The task, record and problem the last write replaced, for a save that is undone.
    replaced: Option<(ScheduledTask, Object, Option<String>)>,
}

/// The stored task records, and the file they came from (none for an in-memory store).
#[derive(Default)]
pub(crate) struct TaskFile {
    host: ScheduleHost,
    file: Option<VersionedJsonFile>,
    sources: HashMap<String, TaskSource>,
    /// Stored records no task could be read from.
    unreadable: Vec<Value>,
}

impl TaskFile {
    /// Read `<profile_dir>/schedules.json`.
    pub(crate) fn open(profile_dir: &Path, host: ScheduleHost, now_ms: i64) -> (Self, Vec<ScheduledTask>) {
        let path = profile_dir.join(SCHEDULE_TASKS_FILE);
        let (file, document) = VersionedJsonFile::open(&path, FILE_OPTIONS);
        if let Some(refusal) = file.refusal() {
            eprintln!("aiden: {} could not be read, so scheduled tasks can't be changed: {refusal}", path.display());
        }
        if let Some(version) = file.newer_version() {
            eprintln!(
                "aiden: {} was written by a newer app (schema {version}); scheduled tasks are kept in {} instead",
                path.display(),
                file.active_path().display()
            );
        }
        let mut tasks = Self { host, file: Some(file), ..Self::default() };
        let loaded = tasks.adopt(document, now_ms);
        (tasks, loaded)
    }

    /// Take over the records of a parsed document.
    pub(crate) fn adopt(&mut self, document: Option<Value>, now_ms: i64) -> Vec<ScheduledTask> {
        self.sources.clear();
        self.unreadable.clear();
        let mut tasks = Vec::new();
        for value in document.and_then(|document| versioned_records(document, "tasks")).unwrap_or_default() {
            match read_task(&value, self.host, now_ms) {
                Some((id, source)) if !self.sources.contains_key(&id) => {
                    tasks.push(source.task.clone());
                    self.sources.insert(id, source);
                }
                _ => self.unreadable.push(value),
            }
        }
        tasks
    }

    /// Why the file cannot be written.
    pub(crate) fn refusal(&self) -> Option<StoreError> {
        self.file.as_ref().and_then(VersionedJsonFile::refusal)
    }

    /// The tasks again, when another program changed the file. A file that can no longer be read
    /// keeps the tasks already loaded; writing them is refused.
    pub(crate) fn reload_if_changed(&mut self, now_ms: i64) -> Option<Vec<ScheduledTask>> {
        let file = self.file.as_mut().filter(|file| file.changed_on_disk())?;
        let document = file.reload();
        if file.refusal().is_some() {
            return None;
        }
        Some(self.adopt(document, now_ms))
    }

    /// Why this program can't run the task.
    pub(crate) fn kept_off(&self, id: &str) -> Option<&'static str> {
        self.sources.get(id).and_then(|source| source.kept_off)
    }

    /// Why the task can't be turned on: this program can't run it, or nobody can as it is stored.
    pub(crate) fn why_off(&self, id: &str) -> Option<&str> {
        self.sources.get(id).and_then(|source| source.kept_off.or(source.problem.as_deref()))
    }

    /// Publish `tasks`. `saved` is the one a person saved, if that is what changed.
    pub(crate) fn write(&mut self, tasks: &[ScheduledTask], saved: Option<&str>) -> Result<(), String> {
        let mut records = Vec::with_capacity(tasks.len());
        for task in tasks {
            records.push(self.record_of(task, saved == Some(task.id.as_str()))?);
        }
        if let Some(file) = &mut self.file {
            let stored: Vec<Value> =
                records.iter().cloned().map(Value::Object).chain(self.unreadable.iter().cloned()).collect();
            let document = Object::from_iter([("version", Value::from(1)), ("tasks", Value::Array(stored))]);
            if let Some(folder) = file.active_path().parent() {
                std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
            }
            file.write(&Value::Object(document)).map_err(|error| error.to_string())?;
        }
        let mut previous = std::mem::take(&mut self.sources);
        for (task, record) in tasks.iter().zip(records) {
            let source = match previous.remove(&task.id) {
                Some(source) if source.task == *task => source,
                Some(source) => {
                    let problem = match &source.replaced {
                        Some((replaced, _, problem)) if replaced == task => problem.clone(),
                        _ if saved == Some(task.id.as_str()) => None,
                        _ => source.problem.clone(),
                    };
                    let kept = source.kept_off.is_some() || problem.is_some();
                    TaskSource {
                        known: if kept { source.known } else { known_fields(task)? },
                        record,
                        task: task.clone(),
                        kept_off: source.kept_off,
                        problem,
                        replaced: Some((source.task, source.record, source.problem)),
                    }
                }
                None => TaskSource {
                    known: known_fields(task)?,
                    record,
                    task: task.clone(),
                    kept_off: None,
                    problem: None,
                    replaced: None,
                },
            };
            self.sources.insert(task.id.clone(), source);
        }
        Ok(())
    }

    /// The record to store for `task`: what is stored now, with the fields that changed.
    fn record_of(&self, task: &ScheduledTask, saved: bool) -> Result<Object, String> {
        let Some(source) = self.sources.get(&task.id) else {
            return known_fields(task);
        };
        if source.task == *task {
            return Ok(source.record.clone());
        }
        if let Some((replaced, record, _)) = &source.replaced
            && replaced == task
        {
            return Ok(record.clone());
        }
        // A task that stays off here is compared as shown, so neither "off" nor why is stored for it.
        let kept = source.kept_off.is_some() || (source.problem.is_some() && !saved);
        let before = if kept { known_fields(&source.task)? } else { source.known.clone() };
        let after = known_fields(task)?;
        let mut record = source.record.clone();
        for key in before.keys().filter(|key| !after.contains_key(key)) {
            record.remove(key);
        }
        for (key, value) in after.iter().filter(|(key, value)| before.get(key) != Some(value)) {
            record.insert(key.clone(), value.clone());
        }
        if saved {
            // What could not be read goes once the person saves the task without it.
            for key in START_FIELDS.iter().filter(|key| !after.contains_key(key)) {
                record.remove(key);
            }
        }
        if source.task.prompt != task.prompt {
            // Approved for the old prompt only (TS `normalizeInput`).
            record.remove("approvedReadActions");
        }
        Ok(record)
    }
}

fn known_fields(task: &ScheduledTask) -> Result<Object, String> {
    match aiden_json::to_value(task).map_err(|error| error.to_string())? {
        Value::Object(fields) => Ok(fields),
        _ => Err("A scheduled task could not be saved.".to_owned()),
    }
}

/// The fields that decide when a task runs.
const START_FIELDS: [&str; 4] = ["trigger", "runAt", "expiresAt", "precheck"];

/// Takes out what the strict parsers of main's `normalizeStoredTask` refuse, so the task is still
/// listed (off), and returns why the first one was refused.
fn drop_unreadable_start(record: &mut Object) -> Option<String> {
    let mut problem = None;
    for key in START_FIELDS {
        let Some(value) = record.get(key).filter(|value| !value.is_null()) else { continue };
        let timestamp = |label: &str| match value.as_i64() {
            Some(0..=MAX_SAFE_INTEGER) => Ok(()),
            _ => Err(format!("{label} must be a valid timestamp.")),
        };
        let json = || serde_json::from_str(&aiden_json::to_string(value)).unwrap_or_default();
        let read = match key {
            "trigger" => parse_scheduled_task_trigger(&json()).map(drop),
            "runAt" => timestamp("One-shot run time"),
            "expiresAt" => timestamp("Expiry time"),
            _ => parse_scheduled_task_precheck(&json()).map(drop),
        };
        if let Err(error) = read {
            record.remove(key);
            problem.get_or_insert(error);
        }
    }
    problem
}

/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

fn read_task(value: &Value, host: ScheduleHost, now_ms: i64) -> Option<(String, TaskSource)> {
    let record = value.as_object()?.clone();
    let kept_off = why_kept_off(&record, host);
    let mut readable = record.clone();
    let unreadable = drop_unreadable_start(&mut readable);
    let mut task =
        aiden_json::from_value_ref::<ScheduledTask>(&Value::Object(readable.clone())).ok().or_else(|| {
            // An approval that can't be read is no approval; the task still shows, off if it needs one.
            for key in ["scriptBinding", "codemodeBinding", "precheckBinding"] {
                readable.remove(key);
            }
            aiden_json::from_value(Value::Object(readable)).ok()
        })?;
    if task.id.is_empty() {
        return None;
    }
    let known = known_fields(&task).ok()?;
    crate::bot_routine::sanitize_stored_bot_routine_read_scope(&mut task);
    let problem = match (kept_off, unreadable) {
        (Some(_), _) => None,
        (None, Some(error)) => Some(error),
        (None, None) => check_stored_task(&task, now_ms).err(),
    };
    let problem = problem.map(|error| format!("{NEEDS_ATTENTION}{error}"));
    if let Some(reason) = kept_off.or(problem.as_deref()) {
        task.enabled = false;
        task.next_run_at = None;
        task.last_error = Some(reason.to_owned());
    }
    let id = task.id.clone();
    Some((id, TaskSource { record, known, task, kept_off, problem, replaced: None }))
}

/// Why `host` can't start the task: what decides when it runs is unknown here, or belongs to the desktop app.
fn why_kept_off(record: &Object, host: ScheduleHost) -> Option<&'static str> {
    let trigger = record.get("trigger").filter(|trigger| trigger.is_object())?;
    let source = trigger.get("source").and_then(|source| source.get("type")).and_then(Value::as_str);
    match (trigger.get("kind").and_then(Value::as_str)?, source) {
        ("watch", Some("codemode") | None) => None,
        ("watch", Some("url" | "script")) | ("webhook" | "connector" | "mcp_event", _) => match host {
            ScheduleHost::Desktop => None,
            ScheduleHost::Server => Some(TASK_NEEDS_DESKTOP_APP),
        },
        _ => Some(TASK_NEEDS_NEWER_APP),
    }
}
