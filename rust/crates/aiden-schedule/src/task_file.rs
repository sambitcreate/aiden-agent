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
    /// The task and record the last write replaced, for a save that is undone.
    replaced: Option<(ScheduledTask, Object)>,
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
                    known: if source.kept_off.is_some() { source.known } else { known_fields(task)? },
                    record,
                    task: task.clone(),
                    kept_off: source.kept_off,
                    replaced: Some((source.task, source.record)),
                },
                None => TaskSource {
                    known: known_fields(task)?,
                    record,
                    task: task.clone(),
                    kept_off: None,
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
        let before = if source.kept_off.is_some() { known_fields(&source.task)? } else { source.known.clone() };
        let after = known_fields(task)?;
        let mut record = source.record.clone();
        for key in before.keys().filter(|key| !after.contains_key(key)) {
            record.remove(key);
        }
        for (key, value) in after.iter().filter(|(key, value)| before.get(key) != Some(value)) {
            record.insert(key.clone(), value.clone());
        }
        if source.kept_off.is_none() && task.trigger.is_none() {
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

fn read_task(value: &Value, host: ScheduleHost, now_ms: i64) -> Option<(String, TaskSource)> {
    let record = value.as_object()?.clone();
    let kept_off = why_kept_off(&record, host);
    let mut unreadable = None;
    let parsed = match aiden_json::from_value_ref::<ScheduledTask>(value) {
        Ok(task) => task,
        Err(_) => {
            // Drop an unreadable trigger or pre-check so the task stays listed (off) while preserving disk bytes.
            let mut fallback = record.clone();
            let trigger = fallback.remove("trigger");
            let precheck = fallback.remove("precheck");
            unreadable = match (&trigger, &precheck) {
                (None, None) => return None,
                (Some(_), _) => Some(TRIGGER_UNREADABLE.to_owned()),
                (None, Some(precheck)) => Some(precheck_problem(precheck)),
            };
            aiden_json::from_value(Value::Object(fallback)).ok()?
        }
    };
    if parsed.id.is_empty() {
        return None;
    }
    let known = known_fields(&parsed).ok()?;
    let mut task = parsed;
    crate::bot_routine::sanitize_stored_bot_routine_read_scope(&mut task);
    let problem = kept_off.map(str::to_owned).or(unreadable).or_else(|| check_stored_task(&task, now_ms));
    if let Some(problem) = problem {
        task.enabled = false;
        task.next_run_at = None;
        task.last_error = Some(problem);
    }
    let id = task.id.clone();
    Some((id, TaskSource { record, known, task, kept_off, replaced: None }))
}

fn precheck_problem(precheck: &Value) -> String {
    let precheck = serde_json::from_str(&aiden_json::to_string(precheck)).unwrap_or_default();
    let error = crate::trigger::parse_scheduled_task_precheck(&precheck).err();
    format!("Needs attention: {}", error.as_deref().unwrap_or("its pre-check could not be read."))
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
