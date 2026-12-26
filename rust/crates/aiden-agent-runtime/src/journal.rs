//! Pi 0.87.1 v4 JSONL sessions (`@aiden/pi-legacy-harness` `harness/session/jsonl`, plan D11 /
//! `storage.md`): a header line, then one committed transaction per line, each holding entries
//! (with `seq`) and scalar values. Branch tips are `pi.branch.tip/<lane>` values. A torn final
//! line is dropped and the committed prefix rewritten; the journal's private mode is 0600 and its
//! directory 0700.
//!
//! The chat store and compaction port (`aiden-compaction`) create, scan, quarantine and delete
//! these journals; the in-memory [`MemorySession`](crate::session::MemorySession) stays the test
//! double.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, IdSource};
use aiden_json::{Object, Value};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::OpenOptionsExt;

use crate::session::{
    CompactionAppend, EntryKind, SessionContext, SessionEntry, SessionError, SessionPort, root_to_leaf,
};

/// `JSONL_FORMAT_VERSION`.
pub const JSONL_FORMAT_VERSION: f64 = 4.0;
/// `JSONL_STORAGE_VERSION`.
pub const JSONL_STORAGE_VERSION: f64 = 1.0;
/// The `aiden` metadata value namespace/key.
pub const AIDEN_METADATA_NAMESPACE: &str = "aiden";
/// The `aiden` metadata value key.
pub const AIDEN_METADATA_KEY: &str = "session-metadata";
/// The branch-tip value namespace.
pub const BRANCH_TIP_NAMESPACE: &str = "pi.branch.tip";
/// The default lane.
pub const MAIN_LANE: &str = "main";

/// The current-format header a journal starts with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalHeader {
    /// `v` (4).
    pub v: f64,
    /// `header`.
    pub kind: String,
    /// Chat/session id.
    pub id: String,
    /// `storageVersion` (1).
    pub storage_version: f64,
    /// Creation time.
    pub created_at: f64,
    /// Working directory.
    pub cwd: String,
    /// Next write sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_seq: Option<f64>,
    /// Parent session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    /// Legacy parent path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_parent_session_path: Option<String>,
}

impl JournalHeader {
    fn is_current(value: &Value) -> bool {
        value.get("kind").and_then(Value::as_str) == Some("header")
            && value.get("v").and_then(Value::as_f64) == Some(JSONL_FORMAT_VERSION)
            && value.get("storageVersion").and_then(Value::as_f64) == Some(JSONL_STORAGE_VERSION)
            && value.get("id").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
            && value.get("cwd").and_then(Value::as_str).is_some()
            && value.get("createdAt").and_then(Value::as_f64).is_some()
    }
}

/// `parseOldPiV4Header`: Pi 0.84.4's `{kind:"header",version:4,...}` header.
#[derive(Debug, Clone, PartialEq)]
pub struct OldV4Header {
    /// `id`.
    pub id: String,
    /// `createdAt`.
    pub created_at: f64,
    /// `cwd`.
    pub cwd: String,
    /// `parentSessionId`.
    pub parent_session_id: Option<String>,
    /// `legacyParentSessionPath`.
    pub legacy_parent_session_path: Option<String>,
    /// `metadata`.
    pub metadata: Option<Value>,
}

/// Parse an old-format header line.
pub fn parse_old_pi_v4_header(line: &str) -> Option<OldV4Header> {
    let value = aiden_json::parse(line).ok()?;
    let record = value.as_object()?;
    if record.get("kind").and_then(Value::as_str) != Some("header")
        || record.get("version").and_then(Value::as_f64) != Some(4.0)
    {
        return None;
    }
    let id = record.get("id").and_then(Value::as_str).filter(|id| !id.is_empty())?.to_owned();
    let cwd = record.get("cwd").and_then(Value::as_str)?.to_owned();
    let created_at = record.get("createdAt").and_then(Value::as_f64)?;
    if !created_at.is_finite() || created_at < 0.0 {
        return None;
    }
    let optional = |key: &str, target: &mut Option<String>| -> bool {
        match record.get(key) {
            None => true,
            Some(Value::String(s)) => {
                *target = Some(s.to_string());
                true
            }
            Some(_) => false,
        }
    };
    let mut parent_session_id = None;
    let mut legacy_parent_session_path = None;
    if !optional("parentSessionId", &mut parent_session_id)
        || !optional("legacyParentSessionPath", &mut legacy_parent_session_path)
    {
        return None;
    }
    let metadata = record.get("metadata").filter(|m| m.is_object()).cloned();
    Some(OldV4Header { id, created_at, cwd, parent_session_id, legacy_parent_session_path, metadata })
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write_error(error: std::io::Error) -> SessionError {
    SessionError(error.to_string())
}

#[derive(Debug, Default)]
struct JournalState {
    entries: Vec<SessionEntry>,
    values: BTreeMap<(String, String), Value>,
    next_seq: f64,
    leaf_id: Option<String>,
}

impl JournalState {
    fn branch(&self) -> Vec<SessionEntry> {
        root_to_leaf(&self.entries, self.leaf_id.as_deref())
    }
}

/// A file-backed Pi v4 session.
pub struct JournalSession {
    id: String,
    path: PathBuf,
    created_at: f64,
    cwd: String,
    parent_session_id: Option<String>,
    legacy_parent_session_path: Option<String>,
    state: Mutex<JournalState>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
}

/// Pi's committed entry write (`commitWrite`): `{kind:"entry", ...entry, seq, timestamp}` with
/// the entry's own keys in the order Aiden's TS session port builds them
/// (`appendToBranch` for messages/custom entries, `appendCompaction`/`appendBranchSummary`).
fn entry_to_value(seq: f64, entry: &SessionEntry) -> Result<Value, SessionError> {
    let mut object = Object::new();
    object.insert("kind", Value::from("entry"));
    let parent = entry.parent_id.clone().map(|id| Value::String(id.into())).unwrap_or(Value::Null);
    match &entry.kind {
        EntryKind::Message { message } => {
            object.insert("id", Value::from(entry.id.as_str()));
            object.insert("parentId", parent);
            object.insert("type", Value::from("message"));
            object.insert("message", to_value(message)?);
        }
        EntryKind::Custom { custom_type, data } => {
            object.insert("id", Value::from(entry.id.as_str()));
            object.insert("parentId", parent);
            object.insert("type", Value::from("custom"));
            object.insert("customType", Value::from(custom_type.as_str()));
            object.insert("data", data.clone());
        }
        EntryKind::Compaction { summary, retained_tail, tokens_before, details, usage, from_hook } => {
            object.insert("type", Value::from("compaction"));
            object.insert("id", Value::from(entry.id.as_str()));
            object.insert("parentId", parent);
            object.insert("summary", Value::from(summary.as_str()));
            object.insert("retainedTail", to_value(retained_tail)?);
            object.insert("tokensBefore", Value::Number(*tokens_before));
            if let Some(details) = details {
                object.insert("details", details.clone());
            }
            if let Some(usage) = usage {
                object.insert("usage", to_value(usage)?);
            }
            object.insert("fromHook", Value::Bool(*from_hook));
        }
        EntryKind::BranchSummary { summary, from_id, details, from_hook } => {
            object.insert("type", Value::from("branch_summary"));
            object.insert("id", Value::from(entry.id.as_str()));
            object.insert("parentId", parent);
            object.insert("fromId", if from_id.is_empty() { Value::Null } else { Value::from(from_id.as_str()) });
            object.insert("summary", Value::from(summary.as_str()));
            if let Some(details) = details {
                object.insert("details", details.clone());
            }
            object.insert("fromHook", Value::Bool(*from_hook));
        }
    }
    object.insert("seq", Value::Number(seq));
    object.insert("timestamp", Value::Number(entry.timestamp));
    Ok(Value::Object(object))
}

fn to_value<T: Serialize>(value: &T) -> Result<Value, SessionError> {
    aiden_json::to_value(value).map_err(|e| SessionError(e.to_string()))
}

/// Pi's committed scalar write: `{kind:"value", op:"set", seq, namespace, key, value}`.
fn value_write(seq: f64, namespace: &str, key: &str, value: Value) -> Value {
    let mut object = Object::new();
    object.insert("kind", Value::from("value"));
    object.insert("op", Value::from("set"));
    object.insert("seq", Value::Number(seq));
    object.insert("namespace", Value::from(namespace));
    object.insert("key", Value::from(key));
    object.insert("value", value);
    Value::Object(object)
}

/// `serializeJsonlTransaction`: one write alone, several as an array, one line each.
fn transaction_line(writes: Vec<Value>) -> String {
    let mut line = if writes.len() == 1 {
        aiden_json::to_string(&writes[0])
    } else {
        aiden_json::to_string(&Value::Array(writes))
    };
    line.push('\n');
    line
}

impl std::fmt::Debug for JournalSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JournalSession").field("id", &self.id).field("path", &self.path).finish_non_exhaustive()
    }
}

impl JournalSession {
    /// Create a new journal at `path` with the chat ownership metadata.
    pub fn create(
        path: impl Into<PathBuf>,
        id: impl Into<String>,
        cwd: impl Into<String>,
        created_at: f64,
        metadata: Option<Value>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdSource>,
    ) -> Result<Self, SessionError> {
        let path = path.into();
        let id = id.into();
        let cwd = cwd.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(write_error)?;
            set_mode(parent, 0o700)?;
        }
        let header = JournalHeader {
            v: JSONL_FORMAT_VERSION,
            kind: "header".into(),
            id: id.clone(),
            storage_version: JSONL_STORAGE_VERSION,
            created_at,
            cwd: cwd.clone(),
            next_seq: None,
            parent_session_id: None,
            legacy_parent_session_path: None,
        };
        let mut content =
            aiden_json::to_string(&aiden_json::to_value(&header).map_err(|e| SessionError(e.to_string()))?);
        content.push('\n');
        if let Some(metadata) = metadata {
            content.push_str(&aiden_json::to_string(&value_write(
                1.0,
                AIDEN_METADATA_NAMESPACE,
                AIDEN_METADATA_KEY,
                metadata,
            )));
            content.push('\n');
        }
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).map_err(write_error)?;
        // The header and the ownership record are one write; a failed one releases the file, so a
        // retry can create this session again.
        if let Err(error) = file.write_all(content.as_bytes()).and_then(|()| file.sync_data()) {
            let _ignored = fs::remove_file(&path);
            return Err(write_error(error));
        }
        set_mode(&path, 0o600)?;
        let mut state = JournalState { next_seq: 2.0, ..JournalState::default() };
        if let Some(metadata) = header_metadata(&path)? {
            state.values.insert((AIDEN_METADATA_NAMESPACE.into(), AIDEN_METADATA_KEY.into()), metadata);
        }
        Ok(Self {
            id,
            path,
            created_at,
            cwd,
            parent_session_id: None,
            legacy_parent_session_path: None,
            state: Mutex::new(state),
            clock,
            ids,
        })
    }

    /// Open (and repair) an existing current-format journal.
    pub fn open(path: impl Into<PathBuf>, clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Result<Self, SessionError> {
        let path = path.into();
        let bytes = fs::read(&path).map_err(write_error)?;
        let text = String::from_utf8_lossy(&bytes);
        let mut lines: Vec<&str> = text.split('\n').collect();
        // `splitCompleteLines`: a final line without a newline is torn and dropped.
        let torn = !text.is_empty() && !text.ends_with('\n');
        if torn {
            lines.pop();
        }
        if lines.last() == Some(&"") {
            lines.pop();
        }
        let Some(header_line) = lines.first() else {
            return Err(SessionError(format!("Invalid JSONL storage {}: missing header", path.display())));
        };
        let header_value = aiden_json::parse(header_line)
            .map_err(|_| SessionError(format!("Invalid JSONL storage {}: invalid header", path.display())))?;
        if !JournalHeader::is_current(&header_value) {
            return Err(SessionError(format!("Invalid JSONL storage {}: invalid header", path.display())));
        }
        let header: JournalHeader = aiden_json::from_value(header_value.clone())
            .map_err(|_| SessionError(format!("Invalid JSONL storage {}: invalid header", path.display())))?;
        let mut state = JournalState { next_seq: 1.0, ..JournalState::default() };
        for (index, line) in lines.iter().enumerate().skip(1) {
            if line.trim().is_empty() {
                continue;
            }
            let value = aiden_json::parse(line)
                .map_err(|_| SessionError(format!("Invalid JSONL storage {}: line {}", path.display(), index + 1)))?;
            let writes: Vec<Value> = match value {
                Value::Array(items) => items,
                other => vec![other],
            };
            for write in writes {
                let Some(record) = write.as_object() else {
                    return Err(SessionError(format!("Invalid JSONL storage {}: line {}", path.display(), index + 1)));
                };
                let seq = record.get("seq").and_then(Value::as_f64).unwrap_or(0.0);
                match record.get("kind").and_then(Value::as_str) {
                    Some("entry") => {
                        let mut entry = record.clone();
                        entry.remove("seq");
                        entry.remove("kind");
                        let entry: SessionEntry = aiden_json::from_value(Value::Object(entry)).map_err(|_| {
                            SessionError(format!("Invalid JSONL storage {}: line {}", path.display(), index + 1))
                        })?;
                        state.entries.push(entry);
                    }
                    Some("value") => {
                        let namespace = record.get("namespace").and_then(Value::as_str).unwrap_or("");
                        let key = record.get("key").and_then(Value::as_str).unwrap_or("");
                        match record.get("op").and_then(Value::as_str) {
                            Some("set") => {
                                let value = record.get("value").cloned().unwrap_or(Value::Null);
                                state.values.insert((namespace.to_owned(), key.to_owned()), value);
                            }
                            Some("delete") => {
                                state.values.remove(&(namespace.to_owned(), key.to_owned()));
                            }
                            _ => {
                                return Err(SessionError(format!(
                                    "Invalid JSONL storage {}: line {}",
                                    path.display(),
                                    index + 1
                                )));
                            }
                        }
                    }
                    // usage/list writes carry no entry or branch state this port reads.
                    Some("usage" | "list") => {}
                    _ => {
                        return Err(SessionError(format!(
                            "Invalid JSONL storage {}: line {}",
                            path.display(),
                            index + 1
                        )));
                    }
                }
                state.next_seq = state.next_seq.max(seq + 1.0);
            }
        }
        if let Some(next) = header.next_seq
            && next > state.next_seq
        {
            state.next_seq = next;
        }
        state.leaf_id = state
            .values
            .get(&(BRANCH_TIP_NAMESPACE.to_owned(), MAIN_LANE.to_owned()))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if torn {
            // Publish the validated prefix from the first byte, keeping the private mode.
            // `publishFileAtomically`: stage at `<path>.tmp` (truncating a stale stage a crash
            // left), rename over the journal, and drop the stage on any failure.
            let prefix = lines.join("\n") + "\n";
            let temp = PathBuf::from(format!("{}.tmp", path.display()));
            let published = (|| {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&temp)
                    .map_err(write_error)?;
                file.write_all(prefix.as_bytes()).map_err(write_error)?;
                file.sync_data().map_err(write_error)?;
                set_mode(&temp, 0o600)?;
                fs::rename(&temp, &path).map_err(write_error)
            })();
            if let Err(error) = published {
                let _ignored = fs::remove_file(&temp);
                return Err(error);
            }
        }
        Ok(Self {
            id: header.id,
            path,
            created_at: header.created_at,
            cwd: header.cwd,
            parent_session_id: header.parent_session_id,
            legacy_parent_session_path: header.legacy_parent_session_path,
            state: Mutex::new(state),
            clock,
            ids,
        })
    }

    /// `importBranch(entries)`: seed an empty journal with one root-to-tip path in a single
    /// transaction. Refuses when the path's parent chain is broken, when the entry ids are taken,
    /// or when the journal already has a branch (TS: "A Pi branch can only be imported into an
    /// empty journal.").
    pub fn import_branch(&self, entries: &[SessionEntry]) -> Result<(), SessionError> {
        let Some(tip_id) = entries.last().map(|entry| entry.id.clone()) else { return Ok(()) };
        let mut parent: Option<&str> = None;
        for entry in entries {
            if entry.parent_id.as_deref() != parent {
                return Err(SessionError("A Pi branch import must be one root-to-tip path.".into()));
            }
            parent = Some(entry.id.as_str());
        }
        let mut state = lock(&self.state);
        let tip_key = (BRANCH_TIP_NAMESPACE.to_owned(), MAIN_LANE.to_owned());
        // `#branch()`: the first append creates the main branch at null.
        let mut seq = state.next_seq;
        if !state.values.contains_key(&tip_key) {
            append_line(&self.path, &value_write(seq, BRANCH_TIP_NAMESPACE, MAIN_LANE, Value::Null))?;
            state.next_seq = seq + 1.0;
            state.values.insert(tip_key.clone(), Value::Null);
            seq = state.next_seq;
        }
        let occupied = state.values.get(&tip_key).is_some_and(|value| !value.is_null()) || state.leaf_id.is_some();
        if occupied {
            return Err(SessionError("A Pi branch can only be imported into an empty journal.".into()));
        }
        for entry in entries {
            // Pi's `validateCommittedWrites`: an explicit id must be new.
            if state.entries.iter().any(|existing| existing.id == entry.id) {
                return Err(SessionError(format!("Duplicate entry or usage id: {}", entry.id)));
            }
        }
        // Pi's `importBranch` drops each entry's `seq` and `timestamp`: storage assigns fresh ones.
        let now = self.clock.now_ms() as f64;
        let imported: Vec<SessionEntry> =
            entries.iter().map(|entry| SessionEntry { timestamp: now, ..entry.clone() }).collect();
        let mut writes = Vec::with_capacity(imported.len() + 1);
        for entry in &imported {
            writes.push(entry_to_value(seq, entry)?);
            seq += 1.0;
        }
        let tip = Value::String(tip_id.clone().into());
        writes.push(value_write(seq, BRANCH_TIP_NAMESPACE, MAIN_LANE, tip.clone()));
        append_raw(&self.path, &transaction_line(writes))?;
        state.next_seq = seq + 1.0;
        state.entries.extend(imported);
        state.leaf_id = Some(tip_id);
        state.values.insert(tip_key, tip);
        Ok(())
    }

    /// Journal path.
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Header id (the chat id for compaction journals).
    pub fn id(&self) -> &str {
        &self.id
    }
    /// Header creation time.
    pub fn created_at(&self) -> f64 {
        self.created_at
    }
    /// Header cwd.
    pub fn cwd(&self) -> &str {
        &self.cwd
    }
    /// Header parent session id.
    pub fn parent_session_id(&self) -> Option<&str> {
        self.parent_session_id.as_deref()
    }
    /// Header legacy parent path.
    pub fn legacy_parent_session_path(&self) -> Option<&str> {
        self.legacy_parent_session_path.as_deref()
    }
    /// A scalar value.
    pub fn value(&self, namespace: &str, key: &str) -> Option<Value> {
        lock(&self.state).values.get(&(namespace.to_owned(), key.to_owned())).cloned()
    }
    /// `setValue` at the branch tip.
    pub fn set_value(&self, namespace: &str, key: &str, value: Value) -> Result<(), SessionError> {
        let mut state = lock(&self.state);
        let seq = state.next_seq;
        append_line(&self.path, &value_write(seq, namespace, key, value.clone()))?;
        state.next_seq = seq + 1.0;
        state.values.insert((namespace.to_owned(), key.to_owned()), value);
        Ok(())
    }
    /// The chat ownership metadata (`aiden/session-metadata`).
    pub fn metadata(&self) -> Option<Value> {
        self.value(AIDEN_METADATA_NAMESPACE, AIDEN_METADATA_KEY)
    }
    fn append(&self, kind: EntryKind, id: Option<String>) -> Result<String, SessionError> {
        let mut state = lock(&self.state);
        let tip_key = (BRANCH_TIP_NAMESPACE.to_owned(), MAIN_LANE.to_owned());
        // `CurrentPiSessionPort.#branch()`: the first append creates the main branch at null.
        if !state.values.contains_key(&tip_key) {
            let seq = state.next_seq;
            append_raw(
                &self.path,
                &transaction_line(vec![value_write(seq, BRANCH_TIP_NAMESPACE, MAIN_LANE, Value::Null)]),
            )?;
            state.next_seq = seq + 1.0;
            state.values.insert(tip_key.clone(), Value::Null);
        }
        let id = match id {
            // Pi's `validateCommittedWrites`: an explicit id must be new.
            Some(id) if state.entries.iter().any(|e| e.id == id) => {
                return Err(SessionError(format!("Duplicate entry or usage id: {id}")));
            }
            Some(id) => id,
            None => loop {
                let candidate = self.ids.uuid();
                if !state.entries.iter().any(|e| e.id == candidate) {
                    break candidate;
                }
            },
        };
        let entry = SessionEntry {
            id: id.clone(),
            parent_id: state.leaf_id.clone(),
            timestamp: self.clock.now_ms() as f64,
            kind,
        };
        // One transaction: the entry and its branch-tip move commit (or tear) together.
        let seq = state.next_seq;
        let tip = Value::String(id.clone().into());
        let line = transaction_line(vec![
            entry_to_value(seq, &entry)?,
            value_write(seq + 1.0, BRANCH_TIP_NAMESPACE, MAIN_LANE, tip.clone()),
        ]);
        append_raw(&self.path, &line)?;
        state.next_seq = seq + 2.0;
        state.entries.push(entry);
        state.leaf_id = Some(id.clone());
        state.values.insert(tip_key, tip);
        Ok(id)
    }
}

fn header_metadata(path: &Path) -> Result<Option<Value>, SessionError> {
    let bytes = fs::read(path).map_err(write_error)?;
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines().skip(1) {
        let Ok(value) = aiden_json::parse(line) else { continue };
        let writes: Vec<&Value> = match &value {
            Value::Array(items) => items.iter().collect(),
            other => vec![other],
        };
        for write in writes {
            if write.get("kind").and_then(Value::as_str) == Some("value")
                && write.get("op").and_then(Value::as_str) == Some("set")
                && write.get("namespace").and_then(Value::as_str) == Some(AIDEN_METADATA_NAMESPACE)
                && write.get("key").and_then(Value::as_str) == Some(AIDEN_METADATA_KEY)
            {
                return Ok(write.get("value").cloned());
            }
        }
    }
    Ok(None)
}

fn append_line(path: &Path, value: &Value) -> Result<(), SessionError> {
    append_raw(path, &transaction_line(vec![value.clone()]))
}

fn append_raw(path: &Path, line: &str) -> Result<(), SessionError> {
    let mut file = OpenOptions::new().append(true).mode(0o600).open(path).map_err(write_error)?;
    file.write_all(line.as_bytes()).map_err(write_error)?;
    file.sync_data().map_err(write_error)?;
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> Result<(), SessionError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(write_error)
}

#[async_trait]
impl SessionPort for JournalSession {
    fn session_id(&self) -> String {
        self.id.clone()
    }
    async fn append_message(&self, message: &aiden_agent_core::AgentMessage) -> Result<String, SessionError> {
        self.append(EntryKind::Message { message: message.clone() }, None)
    }
    async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError> {
        self.append(
            EntryKind::Compaction {
                summary: compaction.summary,
                retained_tail: compaction.retained_tail,
                tokens_before: compaction.tokens_before,
                details: compaction.details,
                usage: compaction.usage,
                from_hook: false,
            },
            Some(compaction.id),
        )
    }
    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
        self.append(
            EntryKind::BranchSummary {
                summary: summary.to_owned(),
                from_id: from_id.to_owned(),
                details: None,
                from_hook: false,
            },
            None,
        )
    }
    async fn append_branch_summary_with(
        &self,
        append: crate::session::BranchSummaryAppend,
    ) -> Result<String, SessionError> {
        self.append(
            EntryKind::BranchSummary {
                summary: append.summary,
                from_id: append.from_id.unwrap_or_default(),
                details: append.details,
                from_hook: append.from_hook,
            },
            append.id,
        )
    }
    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
        self.append(EntryKind::Custom { custom_type: custom_type.to_owned(), data }, None)
    }
    async fn build_context(&self) -> Result<SessionContext, SessionError> {
        let branch = lock(&self.state).branch();
        Ok(SessionContext { messages: crate::session::build_context_entries(&branch) })
    }
    async fn branch(&self) -> Result<Vec<SessionEntry>, SessionError> {
        Ok(lock(&self.state).branch())
    }
    fn branch_blocking(&self) -> Option<Vec<SessionEntry>> {
        Some(lock(&self.state).branch())
    }
    async fn entries(&self) -> Result<Vec<SessionEntry>, SessionError> {
        Ok(lock(&self.state).entries.clone())
    }
    async fn leaf_id(&self) -> Result<Option<String>, SessionError> {
        Ok(lock(&self.state).leaf_id.clone())
    }
    async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError> {
        let mut state = lock(&self.state);
        if let Some(id) = id
            && !state.entries.iter().any(|e| e.id == id)
        {
            return Err(SessionError(format!("Entry {id} not found")));
        }
        let value = id.map(|id| Value::String(id.into())).unwrap_or(Value::Null);
        let seq = state.next_seq;
        append_line(&self.path, &value_write(seq, BRANCH_TIP_NAMESPACE, MAIN_LANE, value.clone()))?;
        state.next_seq = seq + 1.0;
        state.values.insert((BRANCH_TIP_NAMESPACE.to_owned(), MAIN_LANE.to_owned()), value);
        state.leaf_id = id.map(str::to_owned);
        Ok(())
    }
}

/// The session directory name: `--<cwd with separators dashed>--`.
pub fn session_directory_name(cwd: &str) -> String {
    let stripped = cwd.strip_prefix('/').or_else(|| cwd.strip_prefix('\\')).unwrap_or(cwd);
    format!("--{}--", stripped.replace(['/', '\\', ':'], "-"))
}

/// The journal file name: `<ISO with : and . dashed>_<id>.jsonl`.
pub fn session_file_name(created_at: f64, id: &str) -> String {
    format!("{}_{id}.jsonl", iso_file_stamp(created_at))
}

impl JournalHeader {
    /// A current-format header for raw bytes.
    pub fn raw(id: &str, cwd: &str, created_at: f64) -> Self {
        Self {
            v: JSONL_FORMAT_VERSION,
            kind: "header".into(),
            id: id.to_owned(),
            storage_version: JSONL_STORAGE_VERSION,
            created_at,
            cwd: cwd.to_owned(),
            next_seq: None,
            parent_session_id: None,
            legacy_parent_session_path: None,
        }
    }
}

/// `new Date(ms).toISOString().replace(/[:.]/g, "-")` (UTC, millisecond precision).
pub fn iso_file_stamp(ms: f64) -> String {
    let millis = (ms.rem_euclid(1000.0)).floor();
    let total_seconds = (ms / 1000.0).floor();
    let days = (total_seconds / 86_400.0).floor();
    let seconds = total_seconds - days * 86_400.0;
    let (year, month, day) = civil_from_days(days as i64);
    let hour = (seconds / 3600.0).floor();
    let minute = ((seconds - hour * 3600.0) / 60.0).floor();
    let second = seconds - hour * 3600.0 - minute * 60.0;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}-{:02}-{:02}-{:03}Z",
        hour as i64, minute as i64, second as i64, millis as i64
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Write a current-format header and leave an empty journal at `path`.
pub fn create_empty_journal(path: &Path, header: &JournalHeader) -> Result<(), SessionError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(write_error)?;
        set_mode(parent, 0o700)?;
    }
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).map_err(write_error)?;
    let mut content = aiden_json::to_string(&aiden_json::to_value(header).map_err(|e| SessionError(e.to_string()))?);
    content.push('\n');
    file.write_all(content.as_bytes()).map_err(write_error)?;
    file.sync_data().map_err(write_error)?;
    Ok(())
}

/// A whole journal of the current format, for a session kept in another one: `values` as
/// `(namespace, key, value)`, then `entries` as they are, with the branch at `tip`.
pub fn journal_text(
    header: &JournalHeader,
    values: Vec<(&str, &str, Value)>,
    entries: &[SessionEntry],
    tip: Option<&str>,
) -> Result<String, SessionError> {
    let mut journal = transaction_line(vec![to_value(header)?]);
    let mut seq = 1.0;
    for (namespace, key, value) in values {
        journal.push_str(&transaction_line(vec![value_write(seq, namespace, key, value)]));
        seq += 1.0;
    }
    for entry in entries {
        journal.push_str(&transaction_line(vec![entry_to_value(seq, entry)?]));
        seq += 1.0;
    }
    let tip = tip.map_or(Value::Null, Value::from);
    journal.push_str(&transaction_line(vec![value_write(seq, BRANCH_TIP_NAMESPACE, MAIN_LANE, tip)]));
    Ok(journal)
}

/// `upgradeOldPiV4File`: keep exact old bytes as `<path>.pi084-backup` and publish a validated
/// current-format journal. Only the header, entries, lanes, facts and record values are
/// converted; the full operation audit history is preserved as `aiden.pi-legacy-record` values.
pub fn upgrade_old_pi_v4_file(path: &Path) -> Result<bool, SessionError> {
    let bytes = fs::read(path).map_err(write_error)?;
    let text = String::from_utf8_lossy(&bytes);
    let first = text.split('\n').next().unwrap_or("");
    let Some(header) = parse_old_pi_v4_header(first) else { return Ok(false) };
    let journal = convert_old_pi_v4_journal(&text)?;
    let backup = PathBuf::from(format!("{}.pi084-backup", path.display()));
    // `writePrivateBackup`: create the rollback copy owner-only, or adopt an exact copy an
    // interrupted earlier attempt left; a different file at that path stops the upgrade.
    match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&backup) {
        Ok(mut file) => {
            let written = file.write_all(&bytes).and_then(|()| file.sync_data());
            if let Err(error) = written {
                let _ignored = fs::remove_file(&backup);
                return Err(write_error(error));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(&backup).map_err(write_error)?;
            if !metadata.is_file() {
                return Err(SessionError("The existing Pi 0.84.4 backup is not a regular file.".into()));
            }
            set_mode(&backup, 0o600)?;
            if fs::read(&backup).map_err(write_error)? != bytes {
                return Err(SessionError("The existing Pi 0.84.4 backup differs from the source journal.".into()));
            }
        }
        Err(error) => return Err(write_error(error)),
    }
    let staged = PathBuf::from(format!("{}.{}.pi087.tmp", path.display(), aiden_core::RandomIds.uuid()));
    let published = (|| {
        let mut file =
            OpenOptions::new().write(true).create_new(true).mode(0o600).open(&staged).map_err(write_error)?;
        file.write_all(journal.as_bytes()).map_err(write_error)?;
        file.sync_data().map_err(write_error)?;
        drop(file);
        // Validate the staged journal before replacing anything.
        JournalSession::open(&staged, Arc::new(aiden_core::SystemClock::new()), Arc::new(aiden_core::RandomIds))?;
        if fs::read(path).map_err(write_error)? != bytes {
            return Err(SessionError("The Pi journal changed during upgrade.".into()));
        }
        fs::rename(&staged, path).map_err(write_error)?;
        if let Some(directory) = path.parent() {
            let _synced = fs::File::open(directory).and_then(|dir| dir.sync_all());
        }
        Ok(())
    })();
    match fs::remove_file(&staged) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) if published.is_ok() => return Err(write_error(error)),
        Err(_) => {}
    }
    published?;
    drop(header);
    Ok(true)
}

/// `LEGACY_RECORD_NAMESPACE`: retained Pi 0.84.4 operation/usage records.
pub const LEGACY_RECORD_NAMESPACE: &str = "aiden.pi-legacy-record";
/// `LEGACY_RECOVERY_PREFIX`: key prefix of the finish record synthesized for an interrupted
/// legacy operation.
pub const LEGACY_RECOVERY_PREFIX: &str = "pi087-upgrade-recovered-";

fn safe_integer(value: Option<&Value>, minimum: f64) -> Option<f64> {
    let number = value?.as_f64()?;
    (number.is_finite() && number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0 && number >= minimum)
        .then_some(number)
}

/// A conversion write without its `seq` (`append` adds `seq` last, or overwrites it in place
/// when the record already carries one, as the TS object spread does).
fn conversion_value(op: &str, namespace: &str, key: &str, value: Option<Value>) -> Value {
    let mut object = Object::new();
    object.insert("kind", Value::from("value"));
    object.insert("op", Value::from(op));
    object.insert("namespace", Value::from(namespace));
    object.insert("key", Value::from(key));
    if let Some(value) = value {
        object.insert("value", value);
    }
    Value::Object(object)
}

/// `convertOldPiV4Journal`: old-format bytes to current storage-v1 bytes.
pub fn convert_old_pi_v4_journal(source: &str) -> Result<String, SessionError> {
    let mut physical: Vec<&str> = source.split('\n').collect();
    let Some(header) = parse_old_pi_v4_header(physical.first().copied().unwrap_or("")) else {
        return Err(SessionError("The legacy Pi v4 journal has an invalid header.".into()));
    };
    // The old loader accepts a header-only journal and repairs its newline.
    if physical.len() == 1 {
        physical.push("");
    }
    let mut complete: Vec<&str> = physical[1..physical.len() - 1].to_vec();
    if !source.ends_with('\n') {
        let tail = physical[physical.len() - 1];
        // An unacknowledged torn tail is dropped; a complete unterminated one is kept.
        if !tail.is_empty() && aiden_json::parse(tail).is_ok() {
            complete.push(tail);
        }
    }
    let invalid = |message: &str| SessionError(message.to_owned());
    let mut ids: std::collections::BTreeSet<String> = Default::default();
    let mut record_ids: std::collections::BTreeSet<String> = Default::default();
    let mut lanes: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut open_operations: Vec<(String, Object)> = Vec::new();
    let mut writes: Vec<Value> = Vec::new();
    let mut next_seq = 1.0;
    let append = |write: Value, next_seq: &mut f64, writes: &mut Vec<Value>| {
        let mut object = write.as_object().cloned().unwrap_or_default();
        object.insert("seq", Value::Number(*next_seq));
        *next_seq += 1.0;
        writes.push(Value::Object(object));
    };
    if let Some(metadata) = header.metadata.clone() {
        append(
            conversion_value("set", AIDEN_METADATA_NAMESPACE, AIDEN_METADATA_KEY, Some(metadata)),
            &mut next_seq,
            &mut writes,
        );
    }
    let mut previous_seq = 0.0;
    for line in complete {
        if line.is_empty() {
            return Err(invalid("The legacy Pi v4 journal has an empty mutation."));
        }
        let mutation = aiden_json::parse(line).map_err(|_| invalid("Invalid legacy Pi v4 journal record."))?;
        let record = mutation.as_object().ok_or_else(|| invalid("Invalid legacy Pi v4 journal record."))?;
        let Some(seq) = safe_integer(record.get("seq"), 1.0).filter(|seq| *seq > previous_seq) else {
            return Err(invalid("The legacy Pi v4 journal has invalid sequence order."));
        };
        previous_seq = seq;
        match record.get("kind").and_then(Value::as_str) {
            Some("entry") => {
                // `{ kind, lane, ...entry }`: the entry keeps its own `seq` key in place.
                let mut entry = record.clone();
                entry.remove("kind");
                entry.remove("lane");
                let id = entry.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                let parent_ok = match entry.get("parentId") {
                    Some(Value::Null) => true,
                    Some(Value::String(parent)) => ids.contains(parent.as_str()),
                    _ => false,
                };
                let timestamp = safe_integer(entry.get("timestamp"), 0.0);
                let entry_type = entry.get("type").and_then(Value::as_str).map(str::to_owned);
                if id.is_empty()
                    || ids.contains(&id)
                    || record_ids.contains(&id)
                    || !parent_ok
                    || timestamp.is_none()
                    || entry_type.is_none()
                {
                    return Err(invalid("The legacy Pi v4 journal has an invalid entry."));
                }
                ids.insert(id.clone());
                let converted = match entry_type.as_deref() {
                    Some("model_change" | "thinking_level_change" | "active_tools_change") => {
                        let mut object = Object::new();
                        object.insert("id", Value::from(id.as_str()));
                        object.insert("parentId", entry.get("parentId").cloned().unwrap_or(Value::Null));
                        object.insert("seq", Value::Number(seq));
                        object.insert("timestamp", Value::Number(timestamp.unwrap_or(0.0)));
                        object.insert("type", Value::from("custom"));
                        object.insert(
                            "customType",
                            Value::from(format!("aiden.pi-legacy.{}", entry_type.unwrap_or_default())),
                        );
                        object.insert("data", Value::Object(entry));
                        object
                    }
                    Some("compaction" | "branch_summary") => {
                        let mut object = entry;
                        object.insert("fromHook", Value::Bool(false));
                        object
                    }
                    Some("message" | "custom") => entry,
                    _ => return Err(invalid("The legacy Pi v4 journal has an unsupported entry type.")),
                };
                let mut write = Object::new();
                write.insert("kind", Value::from("entry"));
                for (key, value) in converted {
                    write.insert(key, value);
                }
                append(Value::Object(write), &mut next_seq, &mut writes);
                if let Some(lane) = record.get("lane").and_then(Value::as_str) {
                    lanes.insert(lane.to_owned(), Some(id.clone()));
                    append(
                        conversion_value("set", BRANCH_TIP_NAMESPACE, lane, Some(Value::from(id.as_str()))),
                        &mut next_seq,
                        &mut writes,
                    );
                }
            }
            Some("lane") => {
                let lane = record.get("lane").and_then(Value::as_str);
                let leaf = match record.get("leafId") {
                    Some(Value::Null) => Some(None),
                    Some(Value::String(id)) if ids.contains(id.as_str()) => Some(Some(id.as_str().to_owned())),
                    _ => None,
                };
                let (Some(lane), Some(leaf)) = (lane, leaf) else {
                    return Err(invalid("The legacy Pi v4 journal has an invalid lane."));
                };
                lanes.insert(lane.to_owned(), leaf.clone());
                let value = leaf.map(|id| Value::String(id.into())).unwrap_or(Value::Null);
                append(conversion_value("set", BRANCH_TIP_NAMESPACE, lane, Some(value)), &mut next_seq, &mut writes);
            }
            Some("fact") => match record.get("fact").and_then(Value::as_str) {
                Some("name") => {
                    let value = record.get("name").cloned();
                    let op = if value.is_some() { "set" } else { "delete" };
                    append(conversion_value(op, "pi.session.name", "", value), &mut next_seq, &mut writes);
                }
                Some("label")
                    if record.get("targetId").and_then(Value::as_str).is_some_and(|target| ids.contains(target)) =>
                {
                    let target = record.get("targetId").and_then(Value::as_str).unwrap_or("");
                    let value = record.get("label").cloned();
                    let op = if value.is_some() { "set" } else { "delete" };
                    append(conversion_value(op, "pi.entry.label", target, value), &mut next_seq, &mut writes);
                }
                _ => return Err(invalid("The legacy Pi v4 journal has an invalid fact.")),
            },
            Some("record")
                if record.get("id").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
                    && record.get("type").and_then(Value::as_str).is_some()
                    && record.get("lane").and_then(Value::as_str).is_some() =>
            {
                let id = record.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                // Mirror the 0.84.4 loader: ids are unique across entries and records, and a
                // finish closes the open operation it names on its own lane.
                if ids.contains(&id) || record_ids.contains(&id) {
                    return Err(invalid("The legacy Pi v4 journal has a duplicate record id."));
                }
                record_ids.insert(id.clone());
                let record_type = record.get("type").and_then(Value::as_str).unwrap_or("");
                let lane = record.get("lane").and_then(Value::as_str);
                if record_type == "operation_started" {
                    open_operations.push((id.clone(), record.clone()));
                } else if record_type == "operation_finished"
                    && let Some(run_id) = record.get("runId").and_then(Value::as_str)
                    && let Some(position) = open_operations.iter().position(|(open, started)| {
                        open == run_id && started.get("lane").and_then(Value::as_str) == lane
                    })
                {
                    open_operations.remove(position);
                }
                if record_type == "usage" {
                    let mut usage = Object::new();
                    usage.insert("kind", Value::from("usage"));
                    usage.insert("id", Value::from(id.as_str()));
                    if let Some(value) = record.get("usage") {
                        usage.insert("usage", value.clone());
                    }
                    usage.insert(
                        "adjustment",
                        Value::Bool(record.get("cause").and_then(Value::as_str) == Some("adjustment")),
                    );
                    if let Some(entry_id) = record.get("entryId").filter(|value| value.as_str().is_some()) {
                        usage.insert("entryId", entry_id.clone());
                    }
                    if let Some(details) = record.get("details") {
                        usage.insert("details", details.clone());
                    }
                    append(Value::Object(usage), &mut next_seq, &mut writes);
                }
                // Keep the exact operation history for audit and rollback.
                append(
                    conversion_value("set", LEGACY_RECORD_NAMESPACE, &id, Some(Value::Object(record.clone()))),
                    &mut next_seq,
                    &mut writes,
                );
            }
            _ => return Err(invalid("The legacy Pi v4 journal has an invalid mutation.")),
        }
    }
    // A crash between operation_started and operation_finished is valid v4: close the
    // unfinished operation as aborted (work it never acknowledged is not replayed).
    for (run_id, started) in open_operations {
        let id = format!("{LEGACY_RECOVERY_PREFIX}{run_id}");
        if ids.contains(&id) || record_ids.contains(&id) {
            return Err(invalid("The legacy Pi v4 journal has a conflicting recovery record."));
        }
        let mut finished = Object::new();
        finished.insert("kind", Value::from("record"));
        finished.insert("id", Value::from(id.as_str()));
        finished.insert("lane", started.get("lane").cloned().unwrap_or(Value::Null));
        finished.insert("type", Value::from("operation_finished"));
        finished.insert("timestamp", started.get("timestamp").cloned().unwrap_or(Value::Null));
        finished.insert("runId", Value::from(run_id.as_str()));
        finished.insert("outcome", Value::from("aborted"));
        finished.insert("recoveredBy", Value::from("aiden-pi-0.87.1-upgrade"));
        append(
            conversion_value("set", LEGACY_RECORD_NAMESPACE, &id, Some(Value::Object(finished))),
            &mut next_seq,
            &mut writes,
        );
    }
    if !lanes.contains_key(MAIN_LANE) {
        append(conversion_value("set", BRANCH_TIP_NAMESPACE, MAIN_LANE, Some(Value::Null)), &mut next_seq, &mut writes);
    }
    let mut header_object = Object::new();
    header_object.insert("v", Value::Number(JSONL_FORMAT_VERSION));
    header_object.insert("kind", Value::from("header"));
    header_object.insert("id", Value::from(header.id.as_str()));
    header_object.insert("storageVersion", Value::Number(JSONL_STORAGE_VERSION));
    header_object.insert("createdAt", Value::Number(header.created_at));
    header_object.insert("cwd", Value::from(header.cwd.as_str()));
    header_object.insert("nextSeq", Value::Number(next_seq));
    if let Some(parent) = header.parent_session_id {
        header_object.insert("parentSessionId", Value::String(parent.into()));
    }
    if let Some(parent) = header.legacy_parent_session_path {
        header_object.insert("legacyParentSessionPath", Value::String(parent.into()));
    }
    let mut journal = String::new();
    journal.push_str(&aiden_json::to_string(&Value::Object(header_object)));
    journal.push('\n');
    for write in writes {
        journal.push_str(&aiden_json::to_string(&write));
        journal.push('\n');
    }
    Ok(journal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_core::{FakeClock, SequentialIds};

    fn journal() -> (tempfile::TempDir, JournalSession) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("--tmp--").join("2026-01-01T00-00-00-000Z_chat.jsonl");
        let session = JournalSession::create(
            &path,
            "chat",
            "/tmp",
            1.0,
            Some(aiden_json::json!({ "kind": "aiden-chat-compaction-v1", "chatId": "chat" })),
            Arc::new(FakeClock::new(10)),
            Arc::new(SequentialIds::new(1, 0)),
        )
        .unwrap();
        (dir, session)
    }

    #[tokio::test]
    async fn appends_entries_values_and_reopens_the_branch() {
        let (_dir, session) = journal();
        session.append_message(&aiden_agent_core::AgentMessage::user_text("hello", 1.0)).await.unwrap();
        session.append_custom_entry("note", Value::from("x")).await.unwrap();
        let path = session.path().to_path_buf();
        drop(session);
        let reopened =
            JournalSession::open(&path, Arc::new(FakeClock::new(10)), Arc::new(SequentialIds::new(1, 0))).unwrap();
        assert_eq!(reopened.branch().await.unwrap().len(), 2);
        assert_eq!(reopened.metadata().unwrap().get("chatId").and_then(Value::as_str), Some("chat"));
    }

    /// Bytes captured from `@aiden/pi-legacy-harness` 0.87.1 (`JsonlSessionRepo.create`,
    /// `setValue(aiden/session-metadata)`, `createBranch("main", null)`, `appendMessage`,
    /// `appendCustomEntry`, and the TS port's compaction commit) with the same clock.
    #[tokio::test]
    async fn writes_byte_identical_pi_0_87_1_transactions() {
        let dir = tempfile::tempdir().unwrap();
        let now = 1_767_225_600_123.0;
        let path = dir.path().join(session_directory_name("/r")).join(session_file_name(now, "chat-1"));
        assert!(path.ends_with("--r--/2026-01-01T00-00-00-123Z_chat-1.jsonl"));
        let session = JournalSession::create(
            &path,
            "chat-1",
            "/r",
            now,
            Some(aiden_json::json!({ "kind": "aiden-chat-compaction-v1", "chatId": "chat-1" })),
            Arc::new(FakeClock::new(now as i64)),
            Arc::new(SequentialIds::new(1, 0)),
        )
        .unwrap();
        let first = session
            .append_message(
                &aiden_json::from_value(aiden_json::json!({"role":"user","content":"hello","timestamp":1})).unwrap(),
            )
            .await
            .unwrap();
        let second = session.append_custom_entry("note", Value::from("x")).await.unwrap();
        session
            .append_compaction(CompactionAppend {
                id: "cmp-1".into(),
                summary: "sum".into(),
                retained_tail: Vec::new(),
                tokens_before: 42.0,
                details: None,
                usage: None,
            })
            .await
            .unwrap();
        let expected = [
            r#"{"v":4,"kind":"header","id":"chat-1","storageVersion":1,"createdAt":1767225600123,"cwd":"/r"}"#.to_owned(),
            r#"{"kind":"value","op":"set","seq":1,"namespace":"aiden","key":"session-metadata","value":{"kind":"aiden-chat-compaction-v1","chatId":"chat-1"}}"#.to_owned(),
            r#"{"kind":"value","op":"set","seq":2,"namespace":"pi.branch.tip","key":"main","value":null}"#.to_owned(),
            format!(r#"[{{"kind":"entry","id":"{first}","parentId":null,"type":"message","message":{{"role":"user","content":"hello","timestamp":1}},"seq":3,"timestamp":1767225600123}},{{"kind":"value","op":"set","seq":4,"namespace":"pi.branch.tip","key":"main","value":"{first}"}}]"#),
            format!(r#"[{{"kind":"entry","id":"{second}","parentId":"{first}","type":"custom","customType":"note","data":"x","seq":5,"timestamp":1767225600123}},{{"kind":"value","op":"set","seq":6,"namespace":"pi.branch.tip","key":"main","value":"{second}"}}]"#),
            format!(r#"[{{"kind":"entry","type":"compaction","id":"cmp-1","parentId":"{second}","summary":"sum","retainedTail":[],"tokensBefore":42,"fromHook":false,"seq":7,"timestamp":1767225600123}},{{"kind":"value","op":"set","seq":8,"namespace":"pi.branch.tip","key":"main","value":"cmp-1"}}]"#),
        ]
        .join("\n")
            + "\n";
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        // Pi-written journals reopen with the same branch, a data-less custom entry and a
        // null `fromId` branch summary included.
        let mut text = expected.clone();
        text.push_str(r#"[{"kind":"entry","id":"c2","parentId":"cmp-1","type":"custom","customType":"bare","seq":9,"timestamp":1},{"kind":"entry","type":"branch_summary","id":"b1","parentId":"c2","fromId":null,"summary":"s","fromHook":false,"seq":10,"timestamp":1},{"kind":"value","op":"set","seq":11,"namespace":"pi.branch.tip","key":"main","value":"b1"}]"#);
        text.push('\n');
        fs::write(&path, &text).unwrap();
        let reopened =
            JournalSession::open(&path, Arc::new(FakeClock::new(10)), Arc::new(SequentialIds::new(1, 0))).unwrap();
        let ids: Vec<String> = reopened.branch().await.unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![first, second, "cmp-1".to_owned(), "c2".to_owned(), "b1".to_owned()]);
        assert_eq!(lock(&reopened.state).next_seq, 12.0);
    }

    #[tokio::test]
    async fn a_stale_repair_stage_never_blocks_reopening_a_torn_journal() {
        let (_dir, session) = journal();
        session.append_message(&aiden_agent_core::AgentMessage::user_text("kept", 1.0)).await.unwrap();
        let path = session.path().to_path_buf();
        drop(session);
        fs::write(format!("{}.tmp", path.display()), "stale stage from a crash").unwrap();
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("{\"kind\":\"entry\",\"id\":\"torn");
        fs::write(&path, text).unwrap();
        let reopened =
            JournalSession::open(&path, Arc::new(FakeClock::new(10)), Arc::new(SequentialIds::new(1, 0))).unwrap();
        assert_eq!(reopened.branch().await.unwrap().len(), 1);
        assert!(!PathBuf::from(format!("{}.tmp", path.display())).exists());
    }

    /// Only a damaged file has such a loop. Reading it must end, not fill the memory.
    #[tokio::test]
    async fn a_branch_whose_parents_form_a_loop_ends() {
        let (_dir, session) = journal();
        for text in ["one", "two", "three"] {
            session.append_message(&aiden_agent_core::AgentMessage::user_text(text, 1.0)).await.unwrap();
        }
        let ids: Vec<String> = session.branch().await.unwrap().into_iter().map(|e| e.id).collect();
        let path = session.path().to_path_buf();
        drop(session);
        let text = fs::read_to_string(&path).unwrap();
        for parent in &ids {
            let looped = text.replacen("\"parentId\":null", &format!("\"parentId\":\"{parent}\""), 1);
            assert_ne!(looped, text);
            fs::write(&path, looped).unwrap();
            let reopened =
                JournalSession::open(&path, Arc::new(FakeClock::new(10)), Arc::new(SequentialIds::new(1, 0))).unwrap();
            let read: Vec<String> = reopened.branch().await.unwrap().into_iter().map(|e| e.id).collect();
            assert_eq!(read, ids, "the first entry follows {parent}");
        }
    }

    #[tokio::test]
    async fn a_torn_final_line_is_dropped_and_the_prefix_kept() {
        let (_dir, session) = journal();
        session.append_message(&aiden_agent_core::AgentMessage::user_text("kept", 1.0)).await.unwrap();
        let path = session.path().to_path_buf();
        drop(session);
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("{\"kind\":\"entry\",\"id\":\"torn");
        fs::write(&path, text).unwrap();
        let reopened =
            JournalSession::open(&path, Arc::new(FakeClock::new(10)), Arc::new(SequentialIds::new(1, 0))).unwrap();
        assert_eq!(reopened.branch().await.unwrap().len(), 1);
        assert!(fs::read_to_string(&path).unwrap().ends_with('\n'));
    }

    #[tokio::test]
    async fn append_branch_summary_with_persists_explicit_id_null_from_id_and_details_and_import_preserves_them() {
        let (_dir, session) = journal();
        let first = session.append_message(&aiden_agent_core::AgentMessage::user_text("hi", 1.0)).await.unwrap();
        let details = aiden_json::json!({ "readFiles": ["a.rs"], "modifiedFiles": ["b.rs"] });
        let written_id = session
            .append_branch_summary_with(crate::session::BranchSummaryAppend {
                id: Some("aiden-fork-summary-a1".to_owned()),
                from_id: None,
                summary: "fork text".to_owned(),
                details: Some(details.clone()),
                from_hook: false,
            })
            .await
            .unwrap();
        assert_eq!(written_id, "aiden-fork-summary-a1");
        let hook_id = session
            .append_branch_summary_with(crate::session::BranchSummaryAppend {
                id: Some("hook-branch-1".to_owned()),
                from_id: Some(first.clone()),
                summary: "hook text".to_owned(),
                details: Some(aiden_json::json!({ "readFiles": ["hook.rs"], "modifiedFiles": [] })),
                from_hook: true,
            })
            .await
            .unwrap();
        assert_eq!(hook_id, "hook-branch-1");

        let raw = fs::read_to_string(session.path()).unwrap();
        let expected_entry = format!(
            r#"{{"kind":"entry","type":"branch_summary","id":"aiden-fork-summary-a1","parentId":"{first}","fromId":null,"summary":"fork text","details":{{"readFiles":["a.rs"],"modifiedFiles":["b.rs"]}},"fromHook":false,"seq":5,"timestamp":10}}"#
        );
        assert!(raw.contains(&expected_entry), "serialized JSONL must match TS field order:\n{raw}");
        assert!(raw.contains(r#""id":"hook-branch-1""#) && raw.contains(r#""fromHook":true"#));

        let reopened =
            JournalSession::open(session.path(), Arc::new(FakeClock::new(10)), Arc::new(SequentialIds::new(1, 0)))
                .unwrap();
        let branch = reopened.branch().await.unwrap();
        assert_eq!(branch.len(), 3);
        assert_eq!(branch[1].id, "aiden-fork-summary-a1");
        assert_eq!(
            branch[1].kind,
            EntryKind::BranchSummary {
                summary: "fork text".to_owned(),
                from_id: String::new(),
                details: Some(details.clone()),
                from_hook: false,
            }
        );
        assert_eq!(
            branch[2].kind,
            EntryKind::BranchSummary {
                summary: "hook text".to_owned(),
                from_id: first.clone(),
                details: Some(aiden_json::json!({ "readFiles": ["hook.rs"], "modifiedFiles": [] })),
                from_hook: true,
            }
        );

        let (_dir2, target) = journal();
        target.import_branch(&branch).unwrap();
        let imported = target.branch().await.unwrap();
        assert_eq!(imported[1].id, "aiden-fork-summary-a1");
        assert_eq!(imported[1].kind, branch[1].kind);
        assert_eq!(imported[2].id, "hook-branch-1");
        assert_eq!(imported[2].kind, branch[2].kind);
    }
}
