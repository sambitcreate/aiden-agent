//! `renderer/shared/todo.ts`: the renderer's view of a chat's task list.

use std::collections::BTreeSet;

use aiden_json::{Value, json};
use aiden_shared::js::is_safe_integer;

/// Wire version of [`TodoSnapshotView`].
pub const TODO_VIEW_VERSION: u32 = 1;
/// At most this many tasks cross to the renderer.
pub const MAX_TODO_VIEW_TASKS: usize = 256;

/// `TodoViewStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TodoViewStatus {
    /// Not started.
    Pending,
    /// Being worked on.
    InProgress,
    /// Done.
    Completed,
    /// Removed.
    Deleted,
}

impl TodoViewStatus {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Deleted => "deleted",
        }
    }

    /// Parse a wire name.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            "deleted" => Some(Self::Deleted),
            _ => None,
        }
    }
}

/// `TodoTaskViewV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoTaskView {
    /// Positive safe integer id.
    pub id: u64,
    /// One-line subject.
    pub subject: String,
    /// Status.
    pub status: TodoViewStatus,
    /// Present-tense label while in progress.
    pub active_form: Option<String>,
    /// Ids this task waits on.
    pub blocked_by: Option<Vec<u64>>,
}

/// Why the list is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TodoUnavailableReason {
    /// Task storage is off.
    StorageNotEnabled,
    /// The stored snapshot did not parse.
    InvalidSnapshot,
}

impl TodoUnavailableReason {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StorageNotEnabled => "storage_not_enabled",
            Self::InvalidSnapshot => "invalid_snapshot",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "storage_not_enabled" => Some(Self::StorageNotEnabled),
            "invalid_snapshot" => Some(Self::InvalidSnapshot),
            _ => None,
        }
    }
}

/// `TodoSnapshotViewV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoSnapshotView {
    /// Chat id.
    pub chat_id: String,
    /// `ready` (true) or `unavailable` (false).
    pub ready: bool,
    /// Why it is unavailable.
    pub unavailable_reason: Option<TodoUnavailableReason>,
    /// Tasks in order.
    pub tasks: Vec<TodoTaskView>,
}

impl TodoSnapshotView {
    /// The wire JSON, with optional fields omitted.
    pub fn to_value(&self) -> Value {
        let tasks: Vec<Value> = self
            .tasks
            .iter()
            .map(|task| {
                let mut value =
                    json!({"id": task.id as f64, "subject": task.subject.as_str(), "status": task.status.as_str()});
                if let Some(object) = value.as_object_mut() {
                    if let Some(active) = &task.active_form {
                        object.insert("activeForm", Value::from(active.as_str()));
                    }
                    if let Some(blocked) = &task.blocked_by {
                        let ids: Vec<Value> = blocked.iter().map(|id| Value::Number(*id as f64)).collect();
                        object.insert("blockedBy", Value::Array(ids));
                    }
                }
                value
            })
            .collect();
        let mut value = json!({
            "version": TODO_VIEW_VERSION as f64,
            "chatId": self.chat_id.as_str(),
            "availability": if self.ready { "ready" } else { "unavailable" },
        });
        if let Some(object) = value.as_object_mut() {
            if let Some(reason) = self.unavailable_reason {
                object.insert("unavailableReason", Value::from(reason.as_str()));
            }
            object.insert("tasks", Value::Array(tasks));
        }
        value
    }
}

/// A pending initial journal read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoSnapshotReadTicket {
    /// The chat read.
    pub chat_id: String,
    /// The fence revision at the start of the read.
    pub revision: u64,
}

/// Keeps an initial journal read from replacing a snapshot the active generation delivered
/// while that read was pending.
#[derive(Debug, Clone, Default)]
pub struct TodoSnapshotReadFence {
    active_chat_id: Option<String>,
    revision: u64,
}

impl TodoSnapshotReadFence {
    /// A fence for no chat.
    pub fn new() -> Self {
        Self::default()
    }

    /// The pane switched to `chat_id`.
    pub fn reset(&mut self, chat_id: &str) {
        self.active_chat_id = Some(chat_id.to_owned());
        self.revision += 1;
    }

    /// Start the initial read.
    pub fn begin_initial_read(&self, chat_id: &str) -> TodoSnapshotReadTicket {
        TodoSnapshotReadTicket { chat_id: chat_id.to_owned(), revision: self.revision }
    }

    /// A live snapshot arrived; true when it is for the active chat.
    pub fn mark_live(&mut self, chat_id: &str) -> bool {
        if self.active_chat_id.as_deref() != Some(chat_id) {
            return false;
        }
        self.revision += 1;
        true
    }

    /// Whether the initial read may still be applied.
    pub fn can_apply_initial(&self, ticket: &TodoSnapshotReadTicket) -> bool {
        self.active_chat_id.as_deref() == Some(ticket.chat_id.as_str()) && ticket.revision == self.revision
    }
}

fn safe_id(value: &Value) -> Option<u64> {
    let n = value.as_f64()?;
    (is_safe_integer(n) && n > 0.0).then_some(n as u64)
}

fn js_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn parse_task(value: &Value, seen: &BTreeSet<u64>) -> Option<TodoTaskView> {
    let task = value.as_object()?;
    let id = safe_id(task.get("id")?)?;
    if seen.contains(&id) {
        return None;
    }
    let subject = task.get("subject")?.as_str()?;
    if subject.is_empty() || js_len(subject) > 480 {
        return None;
    }
    let status = TodoViewStatus::parse(task.get("status")?.as_str()?)?;
    let active_form = match task.get("activeForm") {
        None => None,
        Some(value) => {
            let text = value.as_str()?;
            if js_len(text) > 320 {
                return None;
            }
            Some(text.to_owned())
        }
    };
    let blocked_by = match task.get("blockedBy") {
        None => None,
        Some(value) => {
            let items = value.as_array()?;
            if items.len() > MAX_TODO_VIEW_TASKS {
                return None;
            }
            let ids: Vec<u64> = items.iter().map(safe_id).collect::<Option<_>>()?;
            if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
                return None;
            }
            Some(ids)
        }
    };
    Some(TodoTaskView { id, subject: subject.to_owned(), status, active_form, blocked_by })
}

/// `parseTodoSnapshotView`: validate untrusted wire data.
pub fn parse_todo_snapshot_view(value: &Value) -> Option<TodoSnapshotView> {
    let snapshot = value.as_object()?;
    if snapshot.get("version")?.as_f64()? != f64::from(TODO_VIEW_VERSION) {
        return None;
    }
    let chat_id = snapshot.get("chatId")?.as_str()?;
    if chat_id.is_empty() || js_len(chat_id) > 200 {
        return None;
    }
    let ready = match snapshot.get("availability")?.as_str()? {
        "ready" => true,
        "unavailable" => false,
        _ => return None,
    };
    let unavailable_reason = match snapshot.get("unavailableReason") {
        None => None,
        Some(value) => {
            if ready {
                return None;
            }
            Some(TodoUnavailableReason::parse(value.as_str()?)?)
        }
    };
    let raw_tasks = snapshot.get("tasks")?.as_array()?;
    if raw_tasks.len() > MAX_TODO_VIEW_TASKS {
        return None;
    }
    let mut ids = BTreeSet::new();
    let mut tasks = Vec::with_capacity(raw_tasks.len());
    for raw in raw_tasks {
        let task = parse_task(raw, &ids)?;
        ids.insert(task.id);
        tasks.push(task);
    }
    if tasks
        .iter()
        .any(|task| task.blocked_by.as_ref().is_some_and(|blocked| blocked.iter().any(|id| !ids.contains(id))))
    {
        return None;
    }
    if !ready && !tasks.is_empty() {
        return None;
    }
    Some(TodoSnapshotView { chat_id: chat_id.to_owned(), ready, unavailable_reason, tasks })
}

/// The renderer projection was invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("The todo renderer projection is invalid.")]
pub struct InvalidTodoProjection;

/// A task as main stores it (only display fields are read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoStateTask {
    /// Id.
    pub id: u64,
    /// Subject.
    pub subject: String,
    /// Status.
    pub status: TodoViewStatus,
    /// Present-tense label.
    pub active_form: Option<String>,
    /// Dependencies.
    pub blocked_by: Option<Vec<u64>>,
}

/// `todoSnapshotForRenderer`: allowlist the display fields and validate them.
pub fn todo_snapshot_for_renderer(
    chat_id: &str,
    tasks: &[TodoStateTask],
) -> Result<TodoSnapshotView, InvalidTodoProjection> {
    let view = TodoSnapshotView {
        chat_id: chat_id.to_owned(),
        ready: true,
        unavailable_reason: None,
        tasks: tasks
            .iter()
            .map(|task| TodoTaskView {
                id: task.id,
                subject: task.subject.clone(),
                status: task.status,
                active_form: task.active_form.clone(),
                blocked_by: task.blocked_by.clone(),
            })
            .collect(),
    };
    parse_todo_snapshot_view(&view.to_value()).ok_or(InvalidTodoProjection)
}

/// `unavailableTodoSnapshot`.
pub fn unavailable_todo_snapshot(chat_id: &str, reason: Option<TodoUnavailableReason>) -> TodoSnapshotView {
    TodoSnapshotView { chat_id: chat_id.to_owned(), ready: false, unavailable_reason: reason, tasks: Vec::new() }
}
