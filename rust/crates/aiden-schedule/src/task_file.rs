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
use crate::types::ScheduledTask;

/// `schedules.json`.
pub const SCHEDULE_TASKS_FILE: &str = "schedules.json";
/// `SCHEDULE_TASKS_MAX_BYTES`.
pub const SCHEDULE_TASKS_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Shown on a task that only a newer app can run, and returned when it is edited or turned on here.
pub const TASK_NEEDS_NEWER_APP: &str = "This automation uses an option this version of Aiden can't run yet. It stays off here, and its saved settings are kept.";
const TRIGGER_UNREADABLE: &str = "Needs attention: its trigger could not be read. Pick a schedule or a new trigger.";

/// Top-level task options that decide when a task runs and that this app does not run end-to-end yet.
const UNSUPPORTED_OPTIONS: [&str; 1] = ["precheck"];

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
    needs_newer_app: bool,
    /// The task and record the last write replaced, for a save that is undone.
    replaced: Option<(ScheduledTask, Object)>,
}

/// The stored task records, and the file they came from (none for an in-memory store).
#[derive(Default)]
pub(crate) struct TaskFile {
    file: Option<VersionedJsonFile>,
    sources: HashMap<String, TaskSource>,
    /// Stored records no task could be read from.
    unreadable: Vec<Value>,
}

impl TaskFile {
    /// Read `<profile_dir>/schedules.json`.
    pub(crate) fn open(profile_dir: &Path, now_ms: i64) -> (Self, Vec<ScheduledTask>) {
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
        let mut tasks = Self { file: Some(file), ..Self::default() };
        let loaded = tasks.adopt(document, now_ms);
        (tasks, loaded)
    }

    /// Take over the records of a parsed document.
    pub(crate) fn adopt(&mut self, document: Option<Value>, now_ms: i64) -> Vec<ScheduledTask> {
        self.sources.clear();
        self.unreadable.clear();
        let mut tasks = Vec::new();
        for value in document.and_then(|document| versioned_records(document, "tasks")).unwrap_or_default() {
            match read_task(&value, now_ms) {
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

    /// Whether only a newer app can run this task.
    pub(crate) fn needs_newer_app(&self, id: &str) -> bool {
        self.sources.get(id).is_some_and(|source| source.needs_newer_app)
    }

    /// Publish `tasks`.
    pub(crate) fn write(&mut self, tasks: &[ScheduledTask]) -> Result<(), String> {
        let mut records = Vec::with_capacity(tasks.len());
        for task in tasks {
            records.push(self.record_of(task)?);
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
                Some(source) => TaskSource {
                    known: if source.needs_newer_app { source.known } else { known_fields(task)? },
                    record,
                    task: task.clone(),
                    needs_newer_app: source.needs_newer_app,
                    replaced: Some((source.task, source.record)),
                },
                None => TaskSource {
                    known: known_fields(task)?,
                    record,
                    task: task.clone(),
                    needs_newer_app: false,
                    replaced: None,
                },
            };
            self.sources.insert(task.id.clone(), source);
        }
        Ok(())
    }

    /// The record to store for `task`: what is stored now, with the fields that changed.
    fn record_of(&self, task: &ScheduledTask) -> Result<Object, String> {
        let Some(source) = self.sources.get(&task.id) else {
            return known_fields(task);
        };
        if source.task == *task {
            return Ok(source.record.clone());
        }
        if let Some((replaced, record)) = &source.replaced
            && replaced == task
        {
            return Ok(record.clone());
        }
        // A task this app keeps off is compared as shown here, so "off" is never stored for it.
        let before = if source.needs_newer_app { known_fields(&source.task)? } else { source.known.clone() };
        let after = known_fields(task)?;
        let mut record = source.record.clone();
        for key in before.keys().filter(|key| !after.contains_key(key)) {
            record.remove(key);
        }
        for (key, value) in after.iter().filter(|(key, value)| before.get(key) != Some(value)) {
            record.insert(key.clone(), value.clone());
        }
        if !source.needs_newer_app && task.trigger.is_none() {
            // A trigger that could not be read goes once the person saves the task another way.
            record.remove("trigger");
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

fn read_task(value: &Value, now_ms: i64) -> Option<(String, TaskSource)> {
    let record = value.as_object()?.clone();
    let needs_newer_app = uses_unsupported_option(&record);
    let mut trigger_error = None;
    let parsed = match aiden_json::from_value_ref::<ScheduledTask>(value) {
        Ok(task) => task,
        Err(_) => {
            // Drop unreadable trigger/precheck so the task stays listed (off) while preserving disk bytes.
            let mut fallback = record.clone();
            let removed_trigger = fallback.remove("trigger").is_some();
            let removed_precheck = needs_newer_app && fallback.remove("precheck").is_some();
            if !removed_trigger && !removed_precheck {
                return None;
            }
            if removed_trigger && !needs_newer_app {
                trigger_error = Some(TRIGGER_UNREADABLE);
            }
            aiden_json::from_value(Value::Object(fallback)).ok()?
        }
    };
    if parsed.id.is_empty() {
        return None;
    }
    let known = known_fields(&parsed).ok()?;
    let mut task = parsed;
    crate::bot_routine::sanitize_stored_bot_routine_read_scope(&mut task);
    let problem = if needs_newer_app {
        Some(TASK_NEEDS_NEWER_APP.to_owned())
    } else if let Some(error) = trigger_error {
        Some(error.to_owned())
    } else {
        check_stored_task(&task, now_ms)
    };
    if let Some(problem) = problem {
        task.enabled = false;
        task.next_run_at = None;
        task.last_error = Some(problem);
    }
    let id = task.id.clone();
    Some((id, TaskSource { record, known, task, needs_newer_app, replaced: None }))
}

/// Whether the record decides when it runs with something this app does not run end-to-end yet.
fn uses_unsupported_option(record: &Object) -> bool {
    let set = |value: Option<&Value>| value.is_some_and(|value| !value.is_null());
    if UNSUPPORTED_OPTIONS.iter().any(|option| set(record.get(option))) {
        return true;
    }
    let Some(trigger) = record.get("trigger").filter(|trigger| trigger.is_object()) else { return false };
    let kind = trigger.get("kind").and_then(Value::as_str);
    let source = trigger.get("source").and_then(|source| source.get("type")).and_then(Value::as_str);
    match kind {
        Some("watch") => source.is_some_and(|source| !matches!(source, "url" | "script")),
        Some("webhook" | "connector") => false,
        _ => kind.is_some(),
    }
}
