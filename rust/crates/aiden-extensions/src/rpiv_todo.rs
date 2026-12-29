//! Port of `main/services/rpiv-todo/{contract,reducer,replay,snapshot,diagnostics,extension}.ts`
//! and `renderer/shared/todo.ts`.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_agent_runtime::RuntimeExtension;
use aiden_generation_core::runtime_events::{PiRuntimeAgentEvent, PiRuntimeEventEnvelope, PiRuntimeEventPayload};
use aiden_json::schema::literals;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::Content;
use aiden_shared::js::is_safe_integer;
use aiden_tools::seam::ReplayPolicy;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// `TODO_TOOL_NAME`.
pub const TODO_TOOL_NAME: &str = "todo";
/// `TODO_EXTENSION_ID`.
pub const TODO_EXTENSION_ID: &str = "aiden.productivity.todo";
/// `TODO_DETAILS_KIND`.
pub const TODO_DETAILS_KIND: &str = "aiden.todo.snapshot";
/// `TODO_SNAPSHOT_VERSION`.
pub const TODO_SNAPSHOT_VERSION: u32 = 1;
/// `TODO_VIEW_VERSION`.
pub const TODO_VIEW_VERSION: u32 = 1;

/// `MAX_TODO_TASKS`.
pub const MAX_TODO_TASKS: usize = 256;
/// `MAX_TODO_SUBJECT_CODE_POINTS`.
pub const MAX_TODO_SUBJECT_CODE_POINTS: usize = 240;
/// `MAX_TODO_DESCRIPTION_BYTES`.
pub const MAX_TODO_DESCRIPTION_BYTES: usize = 4 * 1024;
/// `MAX_TODO_LABEL_CODE_POINTS`.
pub const MAX_TODO_LABEL_CODE_POINTS: usize = 160;
/// `MAX_TODO_METADATA_BYTES`.
pub const MAX_TODO_METADATA_BYTES: usize = 8 * 1024;
/// `MAX_TODO_SNAPSHOT_BYTES`.
pub const MAX_TODO_SNAPSHOT_BYTES: usize = 256 * 1024;
/// `MAX_TODO_JSON_DEPTH`.
pub const MAX_TODO_JSON_DEPTH: usize = 16;
/// `MAX_TODO_JSON_NODES`.
pub const MAX_TODO_JSON_NODES: usize = 2_048;
const MAX_TODO_STATE_BYTES: usize = MAX_TODO_SNAPSHOT_BYTES - 2 * 1024;

/// `TodoAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TodoAction {
    /// `create`.
    Create,
    /// `update`.
    Update,
    /// `list`.
    List,
    /// `get`.
    Get,
    /// `delete`.
    Delete,
    /// `clear`.
    Clear,
}

impl TodoAction {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::List => "list",
            Self::Get => "get",
            Self::Delete => "delete",
            Self::Clear => "clear",
        }
    }

    /// Parses a wire string.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "create" => Some(Self::Create),
            "update" => Some(Self::Update),
            "list" => Some(Self::List),
            "get" => Some(Self::Get),
            "delete" => Some(Self::Delete),
            "clear" => Some(Self::Clear),
            _ => None,
        }
    }
}

/// `TodoStatus`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    /// `pending`.
    #[default]
    Pending,
    /// `in_progress`.
    InProgress,
    /// `completed`.
    Completed,
    /// `deleted`.
    Deleted,
}

impl TodoStatus {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Deleted => "deleted",
        }
    }

    /// Parses a wire string.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            "deleted" => Some(Self::Deleted),
            _ => None,
        }
    }

    fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Pending | Self::InProgress => true,
            Self::Completed => matches!(next, Self::Completed | Self::Deleted),
            Self::Deleted => matches!(next, Self::Deleted),
        }
    }
}

/// `TodoTask`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoTask {
    /// Positive monotonic id.
    pub id: u64,
    /// Task subject.
    pub subject: String,
    /// Status.
    pub status: TodoStatus,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional active form label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
    /// Optional dependency task ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<Vec<u64>>,
    /// Optional owner label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Optional bounded JSON metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, Value>>,
}

/// `TodoState`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoState {
    /// Ordered task list.
    pub tasks: Vec<TodoTask>,
    /// Next id to assign (strictly greater than max task id, >= 1).
    pub next_id: u64,
}

impl Default for TodoState {
    fn default() -> Self {
        Self { tasks: Vec::new(), next_id: 1 }
    }
}

/// `TodoToolDetailsV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoToolDetailsV1 {
    /// Always `TODO_DETAILS_KIND`.
    pub kind: String,
    /// Always `TODO_SNAPSHOT_VERSION`.
    pub version: u32,
    /// Action performed.
    pub action: TodoAction,
    /// Complete task snapshot.
    pub tasks: Vec<TodoTask>,
    /// Next id.
    pub next_id: u64,
    /// In-band error message if the action was rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `TodoSnapshotError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TodoSnapshotError(pub String);

impl TodoSnapshotError {
    /// Default snapshot error.
    pub fn invalid() -> Self {
        Self("The durable todo snapshot is invalid or unsupported.".to_owned())
    }
}

fn is_bidi_control(c: char) -> bool {
    matches!(c as u32, 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069)
}

/// `sanitizeTodoText`: strips ANSI CSI/OSC/escape sequences, replaces `\n`/`\r`/`\t`/U+2028/U+2029
/// with spaces, and strips remaining C0/C1 control chars and bidi overrides.
pub fn sanitize_todo_text(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let cp = c as u32;
        // CSI: ESC [ ... [@-~] or 0x9b ... [@-~]
        if (c == '\x1b' && i + 1 < chars.len() && chars[i + 1] == '[') || cp == 0x9b {
            i += if c == '\x1b' { 2 } else { 1 };
            while i < chars.len() && (0x30..=0x3f).contains(&(chars[i] as u32)) {
                i += 1;
            }
            while i < chars.len() && (0x20..=0x2f).contains(&(chars[i] as u32)) {
                i += 1;
            }
            if i < chars.len() && (0x40..=0x7e).contains(&(chars[i] as u32)) {
                i += 1;
            }
            continue;
        }
        // OSC: ESC ] ... (BEL | 0x9c | ESC \) or 0x9d ...
        if (c == '\x1b' && i + 1 < chars.len() && chars[i + 1] == ']') || cp == 0x9d {
            i += if c == '\x1b' { 2 } else { 1 };
            while i < chars.len() && !matches!(chars[i] as u32, 0x07 | 0x9c | 0x1b) {
                i += 1;
            }
            if i < chars.len() {
                if chars[i] == '\x1b' && i + 1 < chars.len() && chars[i + 1] == '\\' {
                    i += 2;
                } else if matches!(chars[i] as u32, 0x07 | 0x9c) {
                    i += 1;
                }
            }
            continue;
        }
        // Other 2-byte ESC sequence
        if c == '\x1b' && i + 1 < chars.len() {
            i += 2;
            continue;
        }
        if matches!(cp, 0x2028 | 0x2029) || matches!(c, '\n' | '\r' | '\t') {
            out.push(' ');
            i += 1;
            continue;
        }
        if (cp <= 0x1f) || (0x7f..=0x9f).contains(&cp) || is_bidi_control(c) {
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

fn check_todo_json(value: &Value, nodes: &mut usize, depth: usize) -> Result<Value, TodoSnapshotError> {
    if depth > MAX_TODO_JSON_DEPTH {
        return Err(TodoSnapshotError::invalid());
    }
    *nodes += 1;
    if *nodes > MAX_TODO_JSON_NODES {
        return Err(TodoSnapshotError::invalid());
    }
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => Ok(value.clone()),
        Value::Number(n) => {
            if !n.is_finite() {
                return Err(TodoSnapshotError::invalid());
            }
            Ok(value.clone())
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(check_todo_json(item, nodes, depth + 1)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Object::new();
            for k in keys {
                if let Some(val) = map.get(k) {
                    out.insert(k.clone(), check_todo_json(val, nodes, depth + 1)?);
                }
            }
            Ok(Value::Object(out))
        }
    }
}

/// `parseTodoMetadata`.
pub fn parse_todo_metadata(value: Option<&Value>) -> Result<Option<BTreeMap<String, Value>>, TodoSnapshotError> {
    let Some(val) = value else {
        return Ok(None);
    };
    let Some(obj) = val.as_object() else {
        return Err(TodoSnapshotError("Todo metadata must be a plain JSON object.".to_owned()));
    };
    let mut nodes = 0usize;
    let checked = check_todo_json(&Value::Object(obj.clone()), &mut nodes, 0)?;
    let Value::Object(map) = checked else {
        return Err(TodoSnapshotError("Todo metadata must be a plain JSON object.".to_owned()));
    };
    let serialized = aiden_json::to_string(&Value::Object(map.clone()));
    if serialized.len() > MAX_TODO_METADATA_BYTES {
        return Err(TodoSnapshotError("Todo metadata exceeds the per-task limit.".to_owned()));
    }
    Ok(Some(map.into_iter().collect()))
}

fn parse_positive_id(val: Option<&Value>) -> Result<u64, TodoSnapshotError> {
    let n = val.and_then(Value::as_f64).ok_or_else(TodoSnapshotError::invalid)?;
    if !is_safe_integer(n) || n < 1.0 {
        return Err(TodoSnapshotError::invalid());
    }
    Ok(n as u64)
}

fn parse_stored_text(val: Option<&Value>, kind: &str) -> Result<String, TodoSnapshotError> {
    let s = val.and_then(Value::as_str).ok_or_else(TodoSnapshotError::invalid)?;
    if sanitize_todo_text(s) != s {
        return Err(TodoSnapshotError::invalid());
    }
    match kind {
        "subject" => {
            if s.trim().is_empty() || s.chars().count() > MAX_TODO_SUBJECT_CODE_POINTS {
                return Err(TodoSnapshotError::invalid());
            }
        }
        "description" => {
            if s.len() > MAX_TODO_DESCRIPTION_BYTES {
                return Err(TodoSnapshotError::invalid());
            }
        }
        _ => {
            if s.chars().count() > MAX_TODO_LABEL_CODE_POINTS {
                return Err(TodoSnapshotError::invalid());
            }
        }
    }
    Ok(s.to_owned())
}

fn assert_task_graph(tasks: &[TodoTask]) -> Result<(), TodoSnapshotError> {
    let mut by_id: BTreeMap<u64, &TodoTask> = BTreeMap::new();
    let mut in_progress = 0usize;
    for task in tasks {
        if by_id.insert(task.id, task).is_some() {
            return Err(TodoSnapshotError::invalid());
        }
        if task.status == TodoStatus::InProgress {
            in_progress += 1;
        }
    }
    if in_progress > 1 {
        return Err(TodoSnapshotError::invalid());
    }
    for task in tasks {
        if let Some(deps) = &task.blocked_by {
            for &dep in deps {
                if dep == task.id || !by_id.contains_key(&dep) {
                    return Err(TodoSnapshotError::invalid());
                }
            }
        }
    }
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    fn visit(
        id: u64,
        by_id: &BTreeMap<u64, &TodoTask>,
        visiting: &mut BTreeSet<u64>,
        visited: &mut BTreeSet<u64>,
    ) -> Result<(), TodoSnapshotError> {
        if visiting.contains(&id) {
            return Err(TodoSnapshotError::invalid());
        }
        if visited.contains(&id) {
            return Ok(());
        }
        visiting.insert(id);
        if let Some(deps) = by_id.get(&id).and_then(|t| t.blocked_by.as_ref()) {
            for &dep in deps {
                visit(dep, by_id, visiting, visited)?;
            }
        }
        visiting.remove(&id);
        visited.insert(id);
        Ok(())
    }
    for &id in by_id.keys() {
        visit(id, &by_id, &mut visiting, &mut visited)?;
    }
    Ok(())
}

fn parse_todo_task_value(val: &Value) -> Result<TodoTask, TodoSnapshotError> {
    let obj = val.as_object().ok_or_else(TodoSnapshotError::invalid)?;
    let required = ["id", "subject", "status"];
    let allowed = ["id", "subject", "status", "description", "activeForm", "blockedBy", "owner", "metadata"];
    if !required.iter().all(|k| obj.contains_key(k)) || !obj.keys().all(|k| allowed.contains(&k.as_str())) {
        return Err(TodoSnapshotError::invalid());
    }
    let id = parse_positive_id(obj.get("id"))?;
    let subject = parse_stored_text(obj.get("subject"), "subject")?;
    let status =
        obj.get("status").and_then(Value::as_str).and_then(TodoStatus::parse).ok_or_else(TodoSnapshotError::invalid)?;
    let description = match obj.get("description") {
        None => None,
        Some(v) => Some(parse_stored_text(Some(v), "description")?),
    };
    let active_form = match obj.get("activeForm") {
        None => None,
        Some(v) => Some(parse_stored_text(Some(v), "label")?),
    };
    let owner = match obj.get("owner") {
        None => None,
        Some(v) => Some(parse_stored_text(Some(v), "label")?),
    };
    let blocked_by = match obj.get("blockedBy") {
        None => None,
        Some(v) => {
            let arr = v.as_array().ok_or_else(TodoSnapshotError::invalid)?;
            if arr.is_empty() || arr.len() > MAX_TODO_TASKS {
                return Err(TodoSnapshotError::invalid());
            }
            let mut ids = Vec::with_capacity(arr.len());
            let mut seen = BTreeSet::new();
            for item in arr {
                let dep = parse_positive_id(Some(item))?;
                if !seen.insert(dep) {
                    return Err(TodoSnapshotError::invalid());
                }
                ids.push(dep);
            }
            Some(ids)
        }
    };
    let metadata = parse_todo_metadata(obj.get("metadata"))?;
    Ok(TodoTask { id, subject, status, description, active_form, blocked_by, owner, metadata })
}

/// `validateTodoState` from a wire JSON value.
pub fn validate_todo_state_value(value: &Value) -> Result<TodoState, TodoSnapshotError> {
    let obj = value.as_object().ok_or_else(TodoSnapshotError::invalid)?;
    if obj.len() != 2 || !obj.contains_key("tasks") || !obj.contains_key("nextId") {
        return Err(TodoSnapshotError::invalid());
    }
    let arr = obj.get("tasks").and_then(Value::as_array).ok_or_else(TodoSnapshotError::invalid)?;
    if arr.len() > MAX_TODO_TASKS {
        return Err(TodoSnapshotError::invalid());
    }
    let mut tasks = Vec::with_capacity(arr.len());
    for item in arr {
        tasks.push(parse_todo_task_value(item)?);
    }
    let next_id = parse_positive_id(obj.get("nextId"))?;
    let max_id = tasks.iter().map(|t| t.id).max().unwrap_or(0);
    if next_id <= max_id {
        return Err(TodoSnapshotError::invalid());
    }
    assert_task_graph(&tasks)?;
    let state = TodoState { tasks, next_id };
    let bytes = serde_json::to_string(&state).map_err(|_| TodoSnapshotError::invalid())?;
    if bytes.len() > MAX_TODO_STATE_BYTES {
        return Err(TodoSnapshotError::invalid());
    }
    Ok(state)
}

/// Validates a typed [`TodoState`].
pub fn validate_todo_state(state: &TodoState) -> Result<TodoState, TodoSnapshotError> {
    let val = aiden_json::to_value(state).map_err(|_| TodoSnapshotError::invalid())?;
    validate_todo_state_value(&val)
}

/// `parseTodoToolDetails`.
pub fn parse_todo_tool_details(value: &Value) -> Result<TodoToolDetailsV1, TodoSnapshotError> {
    let obj = value.as_object().ok_or_else(TodoSnapshotError::invalid)?;
    let required = ["kind", "version", "action", "tasks", "nextId"];
    let allowed = ["kind", "version", "action", "tasks", "nextId", "error"];
    if !required.iter().all(|k| obj.contains_key(k)) || !obj.keys().all(|k| allowed.contains(&k.as_str())) {
        return Err(TodoSnapshotError::invalid());
    }
    if obj.get("kind").and_then(Value::as_str) != Some(TODO_DETAILS_KIND) {
        return Err(TodoSnapshotError::invalid());
    }
    if obj.get("version").and_then(Value::as_f64) != Some(TODO_SNAPSHOT_VERSION as f64) {
        return Err(TodoSnapshotError::invalid());
    }
    let action =
        obj.get("action").and_then(Value::as_str).and_then(TodoAction::parse).ok_or_else(TodoSnapshotError::invalid)?;
    let error = match obj.get("error") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or_else(TodoSnapshotError::invalid)?;
            if s.is_empty() || s.len() > 512 {
                return Err(TodoSnapshotError::invalid());
            }
            Some(s.to_owned())
        }
    };
    let state_val = json!({
        "tasks": obj.get("tasks").cloned().unwrap_or(Value::Null),
        "nextId": obj.get("nextId").cloned().unwrap_or(Value::Null),
    });
    let state = validate_todo_state_value(&state_val)?;
    let details = TodoToolDetailsV1 {
        kind: TODO_DETAILS_KIND.to_owned(),
        version: TODO_SNAPSHOT_VERSION,
        action,
        tasks: state.tasks,
        next_id: state.next_id,
        error,
    };
    let bytes = serde_json::to_string(&details).map_err(|_| TodoSnapshotError::invalid())?;
    if bytes.len() > MAX_TODO_SNAPSHOT_BYTES {
        return Err(TodoSnapshotError::invalid());
    }
    Ok(details)
}

/// `TodoApplyResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct TodoApplyResult {
    /// Updated (or unchanged) state.
    pub state: TodoState,
    /// Complete versioned details envelope.
    pub details: TodoToolDetailsV1,
    /// Model-facing text response.
    pub content: String,
}

fn make_details(action: TodoAction, state: &TodoState, error: Option<String>) -> Result<TodoToolDetailsV1, String> {
    let details = TodoToolDetailsV1 {
        kind: TODO_DETAILS_KIND.to_owned(),
        version: TODO_SNAPSHOT_VERSION,
        action,
        tasks: state.tasks.clone(),
        next_id: state.next_id,
        error,
    };
    let bytes = serde_json::to_string(&details).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_TODO_SNAPSHOT_BYTES {
        return Err("The todo snapshot exceeds its durable size limit.".to_owned());
    }
    Ok(details)
}

fn failure(action: TodoAction, state: TodoState, error: impl Into<String>) -> TodoApplyResult {
    let msg = error.into();
    let details = make_details(action, &state, Some(msg.clone())).unwrap_or_else(|_| TodoToolDetailsV1 {
        kind: TODO_DETAILS_KIND.to_owned(),
        version: TODO_SNAPSHOT_VERSION,
        action,
        tasks: state.tasks.clone(),
        next_id: state.next_id,
        error: Some(msg.clone()),
    });
    TodoApplyResult { state, details, content: format!("Error: {msg}") }
}

fn parse_text_field(val: Option<&Value>, kind: &str) -> Result<String, String> {
    let Some(s) = val.and_then(Value::as_str) else {
        return Err(format!("{kind} must be a string"));
    };
    let sanitized = sanitize_todo_text(s);
    match kind {
        "subject" => {
            let trimmed = sanitized.trim();
            if trimmed.is_empty() {
                return Err("subject required".to_owned());
            }
            if trimmed.chars().count() > MAX_TODO_SUBJECT_CODE_POINTS {
                return Err(format!("subject exceeds {MAX_TODO_SUBJECT_CODE_POINTS} Unicode code points"));
            }
            Ok(trimmed.to_owned())
        }
        "description" => {
            if sanitized.len() > MAX_TODO_DESCRIPTION_BYTES {
                return Err(format!("description exceeds {MAX_TODO_DESCRIPTION_BYTES} UTF-8 bytes"));
            }
            Ok(sanitized)
        }
        _ => {
            if sanitized.chars().count() > MAX_TODO_LABEL_CODE_POINTS {
                return Err(format!("{kind} exceeds {MAX_TODO_LABEL_CODE_POINTS} Unicode code points"));
            }
            Ok(sanitized)
        }
    }
}

fn parse_dep_list(val: &Value, field: &str) -> Result<Vec<u64>, String> {
    let Some(arr) = val.as_array() else {
        return Err(format!("{field} must be an array"));
    };
    if arr.len() > MAX_TODO_TASKS {
        return Err(format!("{field} has too many ids"));
    }
    let mut ids = Vec::with_capacity(arr.len());
    let mut seen = BTreeSet::new();
    for item in arr {
        let Some(n) = item.as_f64() else {
            return Err(format!("{field} ids must be safe positive integers"));
        };
        if !is_safe_integer(n) || n < 1.0 {
            return Err(format!("{field} ids must be safe positive integers"));
        }
        let id = n as u64;
        if !seen.insert(id) {
            return Err(format!("{field} ids must be unique"));
        }
        ids.push(id);
    }
    Ok(ids)
}

fn validate_deps(tasks: &[TodoTask], task_id: u64, deps: &[u64], field: &str) -> Option<String> {
    for &dep in deps {
        if dep == task_id {
            return Some(format!("cannot block #{task_id} on itself"));
        }
        let Some(target) = tasks.iter().find(|t| t.id == dep) else {
            return Some(format!("{field}: #{dep} not found"));
        };
        if target.status == TodoStatus::Deleted {
            return Some(format!("{field}: #{dep} is deleted"));
        }
    }
    None
}

fn format_task(task: &TodoTask) -> String {
    let active = match (task.status, &task.active_form) {
        (TodoStatus::InProgress, Some(af)) if !af.is_empty() => format!(" ({af})"),
        _ => String::new(),
    };
    let deps = match &task.blocked_by {
        Some(list) if !list.is_empty() => {
            let joined = list.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(", ");
            format!(" · blocked by {joined}")
        }
        _ => String::new(),
    };
    format!("[{}] #{} {}{active}{deps}", task.status.as_str(), task.id, task.subject)
}

fn commit_or_fail(action: TodoAction, previous: TodoState, candidate: TodoState, content: String) -> TodoApplyResult {
    match validate_todo_state(&candidate).ok().and_then(|s| make_details(action, &s, None).ok().map(|d| (s, d))) {
        Some((state, details)) => TodoApplyResult { state, details, content },
        None => failure(action, previous, "the requested change exceeds the durable todo limits"),
    }
}

/// `applyTodo`: pure reducer applying one `todo` tool call to `state_input`.
pub fn apply_todo(state_input: &TodoState, params: &Object) -> TodoApplyResult {
    let state = validate_todo_state(state_input).unwrap_or_else(|_| state_input.clone());
    let Some(action) = params.get("action").and_then(Value::as_str).and_then(TodoAction::parse) else {
        return failure(TodoAction::List, state, "action must be create, update, list, get, delete, or clear");
    };
    match action {
        TodoAction::Create => {
            if state.tasks.len() >= MAX_TODO_TASKS {
                return failure(action, state, "task limit reached");
            }
            let subject = match parse_text_field(params.get("subject"), "subject") {
                Ok(s) => s,
                Err(e) => return failure(action, state, e),
            };
            let blocked_by = if let Some(val) = params.get("blockedBy") {
                let deps = match parse_dep_list(val, "blockedBy") {
                    Ok(d) => d,
                    Err(e) => return failure(action, state, e),
                };
                if let Some(err) = validate_deps(&state.tasks, state.next_id, &deps, "blockedBy") {
                    return failure(action, state, err);
                }
                if deps.is_empty() { None } else { Some(deps) }
            } else {
                None
            };
            let description = match params.get("description") {
                None => None,
                Some(v) => match parse_text_field(Some(v), "description") {
                    Ok(s) => Some(s),
                    Err(e) => return failure(action, state, e),
                },
            };
            let active_form = match params.get("activeForm") {
                None => None,
                Some(v) => match parse_text_field(Some(v), "label") {
                    Ok(s) => Some(s),
                    Err(e) => return failure(action, state, e),
                },
            };
            let owner = match params.get("owner") {
                None => None,
                Some(v) => match parse_text_field(Some(v), "label") {
                    Ok(s) => Some(s),
                    Err(e) => return failure(action, state, e),
                },
            };
            let metadata = match params.get("metadata") {
                None => None,
                Some(v) => match parse_todo_metadata(Some(v)) {
                    Ok(Some(m)) if !m.is_empty() => Some(m),
                    Ok(_) => None,
                    Err(e) => return failure(action, state, e.0),
                },
            };
            let task = TodoTask {
                id: state.next_id,
                subject: subject.clone(),
                status: TodoStatus::Pending,
                description,
                active_form,
                blocked_by,
                owner,
                metadata,
            };
            let mut next_tasks = state.tasks.clone();
            next_tasks.push(task);
            let id = state.next_id;
            commit_or_fail(
                action,
                state,
                TodoState { tasks: next_tasks, next_id: id + 1 },
                format!("Created #{id}: {subject} (pending)"),
            )
        }
        TodoAction::List => {
            let status_filter = match params.get("status") {
                None => None,
                Some(v) => match v.as_str().and_then(TodoStatus::parse) {
                    Some(st) => Some(st),
                    None => return failure(action, state, "status filter is invalid"),
                },
            };
            let include_deleted = params.get("includeDeleted").and_then(Value::as_bool) == Some(true);
            let tasks: Vec<&TodoTask> = state
                .tasks
                .iter()
                .filter(|t| include_deleted || t.status != TodoStatus::Deleted)
                .filter(|t| status_filter.is_none_or(|f| t.status == f))
                .collect();
            let content = if tasks.is_empty() {
                "No tasks".to_owned()
            } else {
                tasks.iter().map(|t| format_task(t)).collect::<Vec<_>>().join("\n")
            };
            let Ok(details) = make_details(action, &state, None) else {
                return failure(action, state, "Invalid todo snapshot");
            };
            TodoApplyResult { state, details, content }
        }
        TodoAction::Clear => {
            let count = state.tasks.len();
            commit_or_fail(action, state, TodoState::default(), format!("Cleared {count} tasks"))
        }
        TodoAction::Get | TodoAction::Delete | TodoAction::Update => {
            let id = match params.get("id").and_then(Value::as_f64) {
                Some(n) if is_safe_integer(n) && n >= 1.0 => n as u64,
                _ => return failure(action, state, format!("id required for {}", action.as_str())),
            };
            let Some(pos) = state.tasks.iter().position(|t| t.id == id) else {
                return failure(action, state, format!("#{id} not found"));
            };
            let current = state.tasks[pos].clone();
            if action == TodoAction::Get {
                let blocks: Vec<u64> = state
                    .tasks
                    .iter()
                    .filter(|t| t.blocked_by.as_ref().is_some_and(|b| b.contains(&id)))
                    .map(|t| t.id)
                    .collect();
                let suffix = if blocks.is_empty() {
                    String::new()
                } else {
                    let joined = blocks.iter().map(|b| format!("#{b}")).collect::<Vec<_>>().join(", ");
                    format!("\n  blocks: {joined}")
                };
                let Ok(details) = make_details(action, &state, None) else {
                    return failure(action, state, "Invalid todo snapshot");
                };
                return TodoApplyResult { state, details, content: format!("{}{suffix}", format_task(&current)) };
            }
            if action == TodoAction::Delete {
                if current.status == TodoStatus::Deleted {
                    return failure(action, state, format!("#{id} is already deleted"));
                }
                let mut next_tasks = state.tasks.clone();
                next_tasks[pos].status = TodoStatus::Deleted;
                let next_id = state.next_id;
                return commit_or_fail(
                    action,
                    state,
                    TodoState { tasks: next_tasks, next_id },
                    format!("Deleted #{id}: {}", current.subject),
                );
            }
            // Update
            let mutable_keys = [
                "subject",
                "description",
                "activeForm",
                "status",
                "owner",
                "metadata",
                "addBlockedBy",
                "removeBlockedBy",
            ];
            if !mutable_keys.iter().any(|k| params.contains_key(k)) {
                return failure(action, state, "update requires at least one mutable field");
            }
            let mut updated = current.clone();
            if let Some(v) = params.get("subject") {
                match parse_text_field(Some(v), "subject") {
                    Ok(s) => updated.subject = s,
                    Err(e) => return failure(action, state, e),
                }
            }
            if let Some(v) = params.get("description") {
                match parse_text_field(Some(v), "description") {
                    Ok(s) => updated.description = Some(s),
                    Err(e) => return failure(action, state, e),
                }
            }
            if let Some(v) = params.get("activeForm") {
                match parse_text_field(Some(v), "label") {
                    Ok(s) => updated.active_form = Some(s),
                    Err(e) => return failure(action, state, e),
                }
            }
            if let Some(v) = params.get("owner") {
                match parse_text_field(Some(v), "label") {
                    Ok(s) => updated.owner = Some(s),
                    Err(e) => return failure(action, state, e),
                }
            }
            if let Some(v) = params.get("status") {
                let Some(next_status) = v.as_str().and_then(TodoStatus::parse) else {
                    return failure(action, state, "status is invalid");
                };
                if !current.status.can_transition_to(next_status) {
                    return failure(
                        action,
                        state,
                        format!("illegal transition {} → {}", current.status.as_str(), next_status.as_str()),
                    );
                }
                if next_status == TodoStatus::InProgress
                    && state.tasks.iter().any(|t| t.id != id && t.status == TodoStatus::InProgress)
                {
                    return failure(action, state, "another task is already in_progress");
                }
                updated.status = next_status;
            }
            let mut deps = current.blocked_by.clone().unwrap_or_default();
            if let Some(v) = params.get("removeBlockedBy") {
                let removed = match parse_dep_list(v, "removeBlockedBy") {
                    Ok(d) => d,
                    Err(e) => return failure(action, state, e),
                };
                let set: BTreeSet<u64> = removed.into_iter().collect();
                deps.retain(|d| !set.contains(d));
            }
            if let Some(v) = params.get("addBlockedBy") {
                let added = match parse_dep_list(v, "addBlockedBy") {
                    Ok(d) => d,
                    Err(e) => return failure(action, state, e),
                };
                if let Some(err) = validate_deps(&state.tasks, id, &added, "addBlockedBy") {
                    return failure(action, state, err);
                }
                for dep in added {
                    if !deps.contains(&dep) {
                        deps.push(dep);
                    }
                }
            }
            updated.blocked_by = if deps.is_empty() { None } else { Some(deps) };
            if let Some(v) = params.get("metadata") {
                let patch = match parse_todo_metadata(Some(v)) {
                    Ok(Some(m)) => m,
                    Ok(None) => BTreeMap::new(),
                    Err(e) => return failure(action, state, e.0),
                };
                let mut merged = current.metadata.clone().unwrap_or_default();
                for (k, val) in patch {
                    if val.is_null() {
                        merged.remove(&k);
                    } else {
                        merged.insert(k, val);
                    }
                }
                let merged_val = Value::Object(merged.into_iter().collect());
                match parse_todo_metadata(Some(&merged_val)) {
                    Ok(Some(m)) if !m.is_empty() => updated.metadata = Some(m),
                    Ok(_) => updated.metadata = None,
                    Err(e) => return failure(action, state, e.0),
                }
            }
            let mut next_tasks = state.tasks.clone();
            next_tasks[pos] = updated.clone();
            if assert_task_graph(&next_tasks).is_err() {
                return failure(action, state, "addBlockedBy would create a cycle");
            }
            let changed = current != updated;
            let transition = if current.status == updated.status {
                String::new()
            } else {
                format!(" ({} → {})", current.status.as_str(), updated.status.as_str())
            };
            let content = if changed {
                format!("Updated #{id}{transition}")
            } else {
                format!("No change: #{id} already matches the requested values")
            };
            let next_id = state.next_id;
            commit_or_fail(action, state, TodoState { tasks: next_tasks, next_id }, content)
        }
    }
}

/// Renderer projection of one task (`TodoTaskViewV1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoTaskViewV1 {
    /// Task id.
    pub id: u64,
    /// Subject.
    pub subject: String,
    /// Status.
    pub status: TodoStatus,
    /// Optional active form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
    /// Optional dependencies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<Vec<u64>>,
}

/// `TodoSnapshotViewV1.availability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TodoAvailability {
    /// `ready`.
    Ready,
    /// `unavailable`.
    Unavailable,
}

/// `TodoSnapshotViewV1.unavailableReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoUnavailableReason {
    /// `storage_not_enabled`.
    StorageNotEnabled,
    /// `invalid_snapshot`.
    InvalidSnapshot,
}

/// `TodoSnapshotViewV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoSnapshotViewV1 {
    /// Always 1.
    pub version: u32,
    /// Chat id.
    pub chat_id: String,
    /// Availability.
    pub availability: TodoAvailability,
    /// Reason when unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<TodoUnavailableReason>,
    /// Tasks.
    pub tasks: Vec<TodoTaskViewV1>,
}

/// `todoSnapshotForRenderer`.
pub fn todo_snapshot_for_renderer(chat_id: &str, state: &TodoState) -> TodoSnapshotViewV1 {
    TodoSnapshotViewV1 {
        version: TODO_VIEW_VERSION,
        chat_id: chat_id.to_owned(),
        availability: TodoAvailability::Ready,
        unavailable_reason: None,
        tasks: state
            .tasks
            .iter()
            .map(|t| TodoTaskViewV1 {
                id: t.id,
                subject: t.subject.clone(),
                status: t.status,
                active_form: t.active_form.clone(),
                blocked_by: t.blocked_by.clone(),
            })
            .collect(),
    }
}

/// `unavailableTodoSnapshot`.
pub fn unavailable_todo_snapshot(chat_id: &str, reason: Option<TodoUnavailableReason>) -> TodoSnapshotViewV1 {
    TodoSnapshotViewV1 {
        version: TODO_VIEW_VERSION,
        chat_id: chat_id.to_owned(),
        availability: TodoAvailability::Unavailable,
        unavailable_reason: reason,
        tasks: Vec::new(),
    }
}

/// Closed diagnostic event for `todoSnapshotDiagnostic`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TodoDiagnosticEvent {
    /// Log level (`"info"` or `"warn"`).
    pub level: &'static str,
    /// Diagnostic area (`"generation"`).
    pub area: &'static str,
    /// Event name (`"todo-storage-disabled"` or `"todo-snapshot-invalid"`).
    pub event: &'static str,
    /// Outcome (`None` or `Some("failed")`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<&'static str>,
    /// Code (`None` or `Some("corrupt-data")`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
}

/// `todoSnapshotDiagnostic`: closed availability evidence without chat or task data.
pub fn todo_snapshot_diagnostic(snapshot: &TodoSnapshotViewV1) -> Option<TodoDiagnosticEvent> {
    if snapshot.availability != TodoAvailability::Unavailable {
        return None;
    }
    match snapshot.unavailable_reason {
        Some(TodoUnavailableReason::StorageNotEnabled) => Some(TodoDiagnosticEvent {
            level: "info",
            area: "generation",
            event: "todo-storage-disabled",
            outcome: None,
            code: None,
        }),
        Some(TodoUnavailableReason::InvalidSnapshot) => Some(TodoDiagnosticEvent {
            level: "warn",
            area: "generation",
            event: "todo-snapshot-invalid",
            outcome: Some("failed"),
            code: Some("corrupt-data"),
        }),
        None => None,
    }
}

/// Error returned by [`replay_todo_state`] distinguishing snapshot corruption from storage I/O.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TodoReplayError {
    /// The newest non-error todo tool result had invalid details.
    #[error(transparent)]
    InvalidSnapshot(#[from] TodoSnapshotError),
    /// Underlying branch read/iteration failed.
    #[error("{0}")]
    Storage(String),
}

/// `replayTodoState`: replays the newest non-error `todo` toolResult on the branch.
pub fn replay_todo_state_entries(entries: &[Value]) -> Result<TodoState, TodoSnapshotError> {
    let mut latest: Option<&Object> = None;
    for entry_val in entries {
        let Some(entry) = entry_val.as_object() else { continue };
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(msg) = entry.get("message").and_then(Value::as_object) else { continue };
        if msg.get("role").and_then(Value::as_str) != Some("toolResult")
            || msg.get("toolName").and_then(Value::as_str) != Some(TODO_TOOL_NAME)
        {
            continue;
        }
        if msg.get("isError").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        latest = Some(msg);
    }
    let Some(msg) = latest else {
        return Ok(TodoState::default());
    };
    let details_val = msg.get("details").ok_or_else(TodoSnapshotError::invalid)?;
    let details = parse_todo_tool_details(details_val)?;
    Ok(TodoState { tasks: details.tasks, next_id: details.next_id })
}

/// Async branch source (`TodoReplaySession`).
#[async_trait]
pub trait TodoReplaySession: Send + Sync {
    /// Returns branch entries in oldest-to-newest order.
    async fn get_branch(&self) -> Result<Vec<Value>, String>;
}

/// `replayTodoState`.
pub async fn replay_todo_state(session: &dyn TodoReplaySession) -> Result<TodoState, TodoReplayError> {
    let branch = session.get_branch().await.map_err(TodoReplayError::Storage)?;
    replay_todo_state_entries(&branch).map_err(TodoReplayError::InvalidSnapshot)
}

/// `loadDurableTodoSnapshot`.
pub async fn load_durable_todo_snapshot(
    chat_id: &str,
    durable_session: Option<&dyn TodoReplaySession>,
) -> Result<(TodoSnapshotViewV1, Option<TodoState>), String> {
    let Some(session) = durable_session else {
        return Ok((unavailable_todo_snapshot(chat_id, Some(TodoUnavailableReason::StorageNotEnabled)), None));
    };
    match replay_todo_state(session).await {
        Ok(state) => {
            let view = todo_snapshot_for_renderer(chat_id, &state);
            Ok((view, Some(state)))
        }
        Err(TodoReplayError::InvalidSnapshot(_)) => {
            Ok((unavailable_todo_snapshot(chat_id, Some(TodoUnavailableReason::InvalidSnapshot)), None))
        }
        Err(TodoReplayError::Storage(err)) => Err(err),
    }
}

/// `TodoExtensionScope`.
#[derive(Debug, Clone, Default)]
pub struct TodoExtensionScope {
    /// Usage source (`"chat"`).
    pub usage_source: Option<String>,
    /// Interaction surface (`"desktop"`, `"telegram"`, etc.).
    pub interaction_surface: Option<String>,
    /// Assistant mode.
    pub assistant_mode: bool,
    /// Bot chat.
    pub bot_bound: bool,
    /// Desktop renderer owner.
    pub renderer_owner: bool,
    /// Remote paired owner.
    pub remote_owner: bool,
    /// Explicit Bot task tracking capability.
    pub bot_task_tracking_allowed: bool,
    /// Excluded tool.
    pub excluded: bool,
}

/// `shouldEnableTodoExtension`.
pub fn should_enable_todo_extension(scope: &TodoExtensionScope) -> bool {
    scope.usage_source.as_deref() == Some("chat")
        && scope.interaction_surface.as_deref() != Some("telegram")
        && !scope.assistant_mode
        && (!scope.bot_bound || scope.bot_task_tracking_allowed)
        && (scope.renderer_owner || scope.remote_owner)
        && !scope.excluded
}

const TODO_SYSTEM_PROMPT: &str = "\
Use the todo tool only for longer-running work with at least three distinct, verifiable checkpoints whose progress benefits from a durable plan. An explicit request for tracking or a checklist still qualifies only when the work is substantive and meets this same threshold.
Normally skip todo for questions, explanations, quick lookups, one-shot commands, routine diagnostics, small edits, and work that merely happens to use multiple tools. Request type or file count alone does not decide eligibility: research or a single-file change qualifies only when it is genuinely longer-running and has at least three distinct, verifiable checkpoints. If the work can be completed directly without a meaningful checkpoint plan, skip todo.
When todo is warranted, create a concise checkpoint list near the start of the work and update it only when checkpoint state changes. Do not turn individual tool calls or implementation details into tasks.
Keep at most one task in_progress. Mark it in_progress immediately before beginning and completed immediately after verified completion. Never mark partial or failing work completed.
Use blockedBy for dependencies. Create starts pending; completed tasks cannot be reopened; deleted is a tombstone. Use list or get to inspect state after uncertainty.";

/// Callback invoked when a durable `toolResult` journal event settles.
pub type OnDurableTodoSnapshotFn = Arc<dyn Fn(TodoState) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

struct TodoTool {
    state: Arc<Mutex<TodoState>>,
    parameters: Value,
}

#[async_trait]
impl AgentTool for TodoTool {
    fn name(&self) -> &str {
        TODO_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Todo"
    }
    fn description(&self) -> &str {
        "Manage a durable checkpoint list for substantive, longer-running work. Use only for plans with at least three distinct verifiable checkpoints, not ordinary requests or individual tool calls. Actions: create, update, list, get, delete (tombstone), and clear. Use status pending, in_progress, completed, or deleted; use blockedBy dependencies to sequence work."
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Safe)
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        if signal.is_cancelled() {
            return Err(ToolFailure("Todo operation was cancelled.".to_owned()));
        }
        let (content, details_val) = {
            let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let applied = apply_todo(&guard, &arguments);
            let details_val = aiden_json::to_value(&applied.details).map_err(|e| ToolFailure(e.to_string()))?;
            // Enforce the reader contract before mutating generation-local state.
            parse_todo_tool_details(&details_val).map_err(|e| ToolFailure(e.0))?;
            *guard = applied.state;
            (applied.content, details_val)
        };
        Ok(AgentToolResult {
            content: vec![Content::text(content)],
            details: Some(details_val),
            is_error: None,
            structured_content: None,
            terminate: None,
            usage: None,
        })
    }
}

struct TodoExtension {
    tool: Arc<dyn AgentTool>,
    state: Arc<Mutex<TodoState>>,
    on_durable_snapshot: Option<OnDurableTodoSnapshotFn>,
}

#[async_trait]
impl RuntimeExtension for TodoExtension {
    fn id(&self) -> &str {
        TODO_EXTENSION_ID
    }
    fn system_prompt(&self) -> Option<String> {
        Some(TODO_SYSTEM_PROMPT.to_owned())
    }
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        vec![self.tool.clone()]
    }
    fn observes_runtime_events(&self) -> bool {
        self.on_durable_snapshot.is_some()
    }
    async fn on_runtime_event(&self, event: PiRuntimeEventEnvelope, _signal: CancelSignal) -> Result<(), AgentError> {
        let Some(cb) = &self.on_durable_snapshot else {
            return Ok(());
        };
        if let PiRuntimeEventPayload::AgentEvent {
            durable: true,
            event: PiRuntimeAgentEvent::MessageEnd { message_role: role, .. },
            ..
        } = &event.payload
            && role == "toolResult"
        {
            let snap = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            cb(snap).await;
        }
        Ok(())
    }
}

/// `TodoExtensionRuntime`.
pub struct TodoExtensionRuntime {
    /// The `RuntimeExtension`.
    pub extension: Arc<dyn RuntimeExtension>,
    state: Arc<Mutex<TodoState>>,
}

impl TodoExtensionRuntime {
    /// Returns a cloned validated snapshot of the current generation-local todo state.
    pub fn snapshot(&self) -> TodoState {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

/// `createTodoExtensionRuntime`.
pub fn create_todo_extension_runtime(
    initial_state: TodoState,
    on_durable_snapshot: Option<OnDurableTodoSnapshotFn>,
) -> Result<TodoExtensionRuntime, TodoSnapshotError> {
    let validated = validate_todo_state(&initial_state)?;
    let state = Arc::new(Mutex::new(validated));
    let parameters = json!({
        "type": "object",
        "properties": {
            "action": literals(&["create", "update", "list", "get", "delete", "clear"]),
            "subject": { "type": "string", "minLength": 1, "maxLength": MAX_TODO_SUBJECT_CODE_POINTS * 2 },
            "description": { "type": "string", "maxLength": MAX_TODO_DESCRIPTION_BYTES },
            "activeForm": { "type": "string", "maxLength": MAX_TODO_LABEL_CODE_POINTS * 2 },
            "status": literals(&["pending", "in_progress", "completed", "deleted"]),
            "blockedBy": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "maxItems": MAX_TODO_TASKS, "uniqueItems": true },
            "addBlockedBy": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "maxItems": MAX_TODO_TASKS, "uniqueItems": true },
            "removeBlockedBy": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "maxItems": MAX_TODO_TASKS, "uniqueItems": true },
            "owner": { "type": "string", "maxLength": MAX_TODO_LABEL_CODE_POINTS * 2 },
            "metadata": { "type": "object", "patternProperties": { "^.*$": {} } },
            "id": { "type": "integer", "minimum": 1 },
            "includeDeleted": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    let tool: Arc<dyn AgentTool> = Arc::new(TodoTool { state: state.clone(), parameters });
    let extension: Arc<dyn RuntimeExtension> =
        Arc::new(TodoExtension { tool, state: state.clone(), on_durable_snapshot });
    Ok(TodoExtensionRuntime { extension, state })
}
