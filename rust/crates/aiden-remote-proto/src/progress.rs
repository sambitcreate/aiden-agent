//! Public chat task progress (contract revision 12, `chat-tasks-v1`): the bounded, renderer-safe
//! projection of the Mac-owned durable todo view. Never a transcript, private journal or
//! child-history channel.
//!
//! Ported from `parseAidenRemoteChatTaskProgress` / `parseAidenRemoteChatTask`.

use aiden_json::{Object, Value};

use crate::error::{ProtoError, fail};
use crate::private_fields::assert_no_private_child_fields;
use crate::text::scalar_len;
use crate::time::parse_rfc3339;

/// `AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION`.
pub const CHAT_TASK_PROGRESS_VERSION: f64 = 1.0;
/// `AIDEN_REMOTE_CHAT_PROGRESS_EPOCH_MAX_LENGTH`.
pub const CHAT_PROGRESS_EPOCH_MAX_LENGTH: usize = 64;
/// `AIDEN_REMOTE_CHAT_MAX_TASKS`.
pub const CHAT_MAX_TASKS: usize = 256;
/// `AIDEN_REMOTE_CHAT_TASK_MAX_SUBJECT_CHARACTERS`.
pub const CHAT_TASK_MAX_SUBJECT_CHARACTERS: usize = 512;
/// `AIDEN_REMOTE_CHAT_TASK_MAX_ACTIVE_FORM_CHARACTERS`.
pub const CHAT_TASK_MAX_ACTIVE_FORM_CHARACTERS: usize = 512;

/// `AIDEN_REMOTE_CHAT_TASK_STATUSES`.
pub const CHAT_TASK_STATUSES: [&str; 4] = ["pending", "in_progress", "completed", "deleted"];
/// `AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS`.
pub const CHAT_TASK_UNAVAILABLE_REASONS: [&str; 3] = ["storage_not_enabled", "invalid_snapshot", "unsupported"];

/// `AidenRemoteChatTask`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatTask {
    pub id: f64,
    pub subject: String,
    pub status: String,
    pub active_form: Option<String>,
    pub blocked_by: Option<Vec<f64>>,
}

impl ChatTask {
    /// The wire object in field order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("id", self.id.into());
        out.insert("subject", self.subject.as_str().into());
        out.insert("status", self.status.as_str().into());
        if let Some(active_form) = &self.active_form {
            out.insert("activeForm", active_form.as_str().into());
        }
        if let Some(blocked_by) = &self.blocked_by {
            out.insert("blockedBy", Value::Array(blocked_by.iter().map(|id| (*id).into()).collect()));
        }
        Value::Object(out)
    }
}

/// `AidenRemoteChatTaskProgress`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatTaskProgress {
    pub chat_id: String,
    pub availability: String,
    pub unavailable_reason: Option<String>,
    pub epoch: String,
    /// A positive integer.
    pub revision: f64,
    pub updated_at: String,
    pub tasks: Vec<ChatTask>,
}

impl ChatTaskProgress {
    /// The wire object in field order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("version", CHAT_TASK_PROGRESS_VERSION.into());
        out.insert("chatId", self.chat_id.as_str().into());
        out.insert("availability", self.availability.as_str().into());
        if let Some(reason) = &self.unavailable_reason {
            out.insert("unavailableReason", reason.as_str().into());
        }
        out.insert("epoch", self.epoch.as_str().into());
        out.insert("revision", self.revision.into());
        out.insert("updatedAt", self.updated_at.as_str().into());
        out.insert("tasks", Value::Array(self.tasks.iter().map(ChatTask::to_value).collect()));
        Value::Object(out)
    }
}

fn exact_keys(record: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    match record.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => fail(format!("{label} contains unsupported field {key}.")),
        None => Ok(()),
    }
}

fn bounded_string(record: &Object, key: &str, maximum: usize, label: &str) -> Result<String, ProtoError> {
    match record.get(key) {
        Some(Value::String(text)) if !text.is_empty() && scalar_len(text) <= maximum => Ok(text.to_string()),
        _ => fail(format!("{label} field {key} must be a non-empty bounded string.")),
    }
}

fn safe_integer(record: &Object, key: &str) -> Result<f64, ProtoError> {
    match record.get(key).and_then(Value::as_f64) {
        Some(number)
            if number.is_finite() && number.fract() == 0.0 && number.abs() <= crate::MAX_SAFE_INTEGER as f64 =>
        {
            Ok(number)
        }
        _ => fail(format!("Aiden Remote fixture field {key} must be a safe integer.")),
    }
}

fn progress_identifier(record: &Object, key: &str, label: &str, maximum: usize) -> Result<String, ProtoError> {
    let value = bounded_string(record, key, maximum, label)?;
    if !value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')) {
        return fail(format!("{label} {key} must use the safe identifier grammar."));
    }
    Ok(value)
}

fn progress_timestamp(record: &Object, key: &str, label: &str) -> Result<String, ProtoError> {
    let value = bounded_string(record, key, 128, label)?;
    parse_rfc3339(&value, &format!("{label} {key}"))?;
    Ok(value)
}

fn member<'a>(value: Option<&'a Value>, values: &[&str], label: &str) -> Result<&'a str, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(text) if values.contains(&text) => Ok(text),
        _ => fail(format!("{label} is invalid.")),
    }
}

fn parse_chat_task(value: Option<&Value>, label: &str) -> Result<ChatTask, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} task must be an object."));
    };
    exact_keys(record, &["id", "subject", "status", "activeForm", "blockedBy"], &format!("{label} task"))?;
    let id = safe_integer(record, "id")?;
    if id < 1.0 {
        return fail(format!("{label} task id must be a positive integer."));
    }
    let subject = bounded_string(record, "subject", CHAT_TASK_MAX_SUBJECT_CHARACTERS, &format!("{label} task"))?;
    let status = member(record.get("status"), &CHAT_TASK_STATUSES, &format!("{label} task status"))?.to_owned();
    let active_form = match record.get("activeForm") {
        None => None,
        Some(Value::String(text)) if !text.is_empty() && scalar_len(text) <= CHAT_TASK_MAX_ACTIVE_FORM_CHARACTERS => {
            Some(text.to_string())
        }
        Some(_) => return fail(format!("{label} task activeForm is invalid.")),
    };
    let blocked_by = match record.get("blockedBy") {
        None => None,
        Some(Value::Array(entries)) => {
            let mut ids = Vec::with_capacity(entries.len());
            for entry in entries {
                let Some(id) = entry.as_f64() else {
                    return fail(format!("{label} task blockedBy must be unique positive integers."));
                };
                if !id.is_finite() || id.fract() != 0.0 || id < 1.0 || id > crate::MAX_SAFE_INTEGER as f64 {
                    return fail(format!("{label} task blockedBy must be unique positive integers."));
                }
                if ids.contains(&id) {
                    return fail(format!("{label} task blockedBy must be unique positive integers."));
                }
                ids.push(id);
            }
            if ids.len() > CHAT_MAX_TASKS {
                return fail(format!("{label} task blockedBy must be unique positive integers."));
            }
            Some(ids)
        }
        Some(_) => return fail(format!("{label} task blockedBy must be unique positive integers.")),
    };
    Ok(ChatTask { id, subject, status, active_form, blocked_by })
}

/// `parseAidenRemoteChatTaskProgress`.
pub fn parse_task_progress(value: Option<&Value>, label: &str) -> Result<ChatTaskProgress, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    assert_no_private_child_fields(value.unwrap_or(&Value::Null), label)?;
    exact_keys(
        record,
        &["version", "chatId", "availability", "unavailableReason", "epoch", "revision", "updatedAt", "tasks"],
        label,
    )?;
    if record.get("version").and_then(Value::as_f64) != Some(CHAT_TASK_PROGRESS_VERSION) {
        return fail(format!("{label} has an unsupported version."));
    }
    let chat_id = bounded_string(record, "chatId", crate::MAX_IDENTIFIER_LENGTH, label)?;
    let availability = member(record.get("availability"), &["ready", "unavailable"], &format!("{label} availability"))?;
    let epoch = progress_identifier(record, "epoch", label, CHAT_PROGRESS_EPOCH_MAX_LENGTH)?;
    let revision = safe_integer(record, "revision")?;
    if revision < 1.0 {
        return fail(format!("{label} revision must be a positive integer."));
    }
    let updated_at = progress_timestamp(record, "updatedAt", label)?;
    let Some(entries) = record.get("tasks").and_then(Value::as_array).filter(|tasks| tasks.len() <= CHAT_MAX_TASKS)
    else {
        return fail(format!("{label} tasks must be a bounded array."));
    };
    let tasks = entries.iter().map(|task| parse_chat_task(Some(task), label)).collect::<Result<Vec<_>, _>>()?;
    let ids: Vec<f64> = tasks.iter().map(|task| task.id).collect();
    if ids.iter().enumerate().any(|(index, id)| ids[..index].contains(id)) {
        return fail(format!("{label} task ids must be unique."));
    }
    if tasks.iter().filter(|task| task.status == "in_progress").count() > 1 {
        return fail(format!("{label} may contain at most one in_progress task."));
    }
    for task in &tasks {
        for dependency in task.blocked_by.iter().flatten() {
            if *dependency == task.id || !ids.contains(dependency) {
                return fail(format!("{label} task blockedBy must reference a distinct listed task."));
            }
        }
    }
    // Depth-first search over the dependencies for a cycle.
    fn visit(
        id: f64,
        tasks: &[ChatTask],
        visiting: &mut Vec<f64>,
        visited: &mut Vec<f64>,
        label: &str,
    ) -> Result<(), ProtoError> {
        if visiting.contains(&id) {
            return fail(format!("{label} task blockedBy relationships must be acyclic."));
        }
        if visited.contains(&id) {
            return Ok(());
        }
        visiting.push(id);
        if let Some(task) = tasks.iter().find(|task| task.id == id) {
            for dependency in task.blocked_by.iter().flatten() {
                visit(*dependency, tasks, visiting, visited, label)?;
            }
        }
        visiting.retain(|value| *value != id);
        visited.push(id);
        Ok(())
    }
    let (mut visiting, mut visited) = (Vec::new(), Vec::new());
    for task in &tasks {
        visit(task.id, &tasks, &mut visiting, &mut visited, label)?;
    }
    if availability == "ready" {
        if record.contains_key("unavailableReason") {
            return fail(format!("{label} unavailableReason is only valid when unavailable."));
        }
        return Ok(ChatTaskProgress {
            chat_id,
            availability: availability.to_owned(),
            unavailable_reason: None,
            epoch,
            revision,
            updated_at,
            tasks,
        });
    }
    let reason =
        member(record.get("unavailableReason"), &CHAT_TASK_UNAVAILABLE_REASONS, &format!("{label} unavailableReason"))?
            .to_owned();
    if !tasks.is_empty() {
        return fail(format!("{label} tasks must be empty when unavailable."));
    }
    Ok(ChatTaskProgress {
        chat_id,
        availability: "unavailable".to_owned(),
        unavailable_reason: Some(reason),
        epoch,
        revision,
        updated_at,
        tasks: Vec::new(),
    })
}
