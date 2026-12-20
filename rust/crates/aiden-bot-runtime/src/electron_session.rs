//! Moving a Bot's conversation over from the Electron app: a Pi Durable `session.sqlite`
//! (`@earendil-works/pi-durable/storage/sqlite`) becomes a [`SqliteDurableStorage`] file.
//!
//! Anything that cannot be read is an error that leaves the original in place, never a guess.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension as _, params};
use serde_json::{Value, json};

use crate::bot_execution::{BOT_EXECUTION_DOC_KIND, BotExecutionDoc};
use crate::bot_resume_operations::{BOT_COST_RECEIPT_SCOPE_DOC_KIND, BOT_RESUME_OPERATIONS_DOC_KIND};
use crate::durable_harness::{
    ASSISTANT_ENTRY_KIND, DurableError, SqliteDurableStorage, TOOL_STARTED_MEMO, lock, map_sqlite_err, now_ms,
    pending_tool_calls,
};

/// The newest Pi Durable schema this reads (`createSqliteMigrations`).
const NEWEST_SCHEMA: i64 = 2;
/// Conversation documents both apps store the same way.
const SHARED_DOCS: [&str; 2] = [BOT_RESUME_OPERATIONS_DOC_KIND, BOT_COST_RECEIPT_SCOPE_DOC_KIND];

/// Summary of a completed Electron Pi Durable `session.sqlite` migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElectronSessionMigration {
    pub conversations: usize,
    pub entries: usize,
    pub submissions: usize,
    pub backup_path: PathBuf,
}

/// Inspect whether `path` is an Electron `@earendil-works/pi-durable` SQLite database without
/// modifying the file.
pub fn is_electron_session_sqlite(path: &Path) -> Result<bool, DurableError> {
    if !path.exists() {
        return Ok(false);
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(map_sqlite_err)?;
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table'
             AND name IN ('durable_schema', 'durable_metadata') LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    Ok(found.is_some())
}

fn unreadable(what: &str) -> DurableError {
    DurableError::Storage(format!("This Bot's saved conversation could not be moved over: {what}."))
}

fn file_error(error: std::io::Error) -> DurableError {
    DurableError::Storage(error.to_string())
}

/// `path` with `suffix` after its whole name (`session.sqlite` + `-wal`).
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    PathBuf::from(name)
}

fn remove_if_present(path: &Path) -> Result<(), DurableError> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(file_error(error)),
        _ => Ok(()),
    }
}

/// A name for the original no earlier backup has.
fn free_backup_path(path: &Path) -> PathBuf {
    let first = beside(path, ".electron.bak");
    if !first.exists() {
        return first;
    }
    (2_u32..).map(|n| beside(path, &format!(".electron-{n}.bak"))).find(|path| !path.exists()).unwrap_or(first)
}

fn rows<T>(
    conn: &Connection,
    sql: &str,
    read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, DurableError> {
    let mut statement = conn.prepare(sql).map_err(map_sqlite_err)?;
    let found = statement.query_map([], read).map_err(map_sqlite_err)?;
    found.collect::<Result<_, _>>().map_err(map_sqlite_err)
}

fn json_of(raw: &str, what: &str) -> Result<Value, DurableError> {
    serde_json::from_str(raw).map_err(|_| unreadable(what))
}

fn conversation_name(id: i64) -> String {
    if id == 1 { "root".to_owned() } else { id.to_string() }
}

/// The value `path` names, or `None` when the document has no such place.
fn at<'a>(root: &'a mut Value, path: &[Value]) -> Option<&'a mut Value> {
    path.iter().try_fold(root, |node, segment| match segment {
        Value::String(key) => node.as_object_mut()?.get_mut(key),
        _ => node.as_array_mut()?.get_mut(usize::try_from(segment.as_u64()?).ok()?),
    })
}

/// Applies one stored change batch (chord's delta wire format). `None` when any step does not fit.
fn apply_changes(root: &mut Value, batch: &Value, names: &mut HashMap<u64, Vec<Value>>) -> Option<()> {
    let index = |value: &Value| usize::try_from(value.as_u64()?).ok();
    let mut previous: Option<Vec<Value>> = None;
    for change in batch.as_array()? {
        let change = change.as_array()?;
        let (verb, rest) = change.split_first()?;
        let verb = verb.as_str()?;
        if verb == "r" {
            *root = rest.first()?.clone();
            names.clear();
            previous = None;
            continue;
        }
        if verb == "#" {
            names.insert(rest.first()?.as_u64()?, rest.get(1)?.as_array()?.clone());
            continue;
        }
        let arguments = match verb {
            "s" | "m" => 1,
            "d" => 0,
            "p" => 3,
            _ => return None,
        };
        // A change without its path is on the same path as the one before it.
        let (path, rest) = if rest.len() == arguments {
            (previous.take()?, rest)
        } else {
            let (path, rest) = rest.split_first()?;
            let path = match path {
                Value::Array(path) => path.clone(),
                named => names.get(&named.as_u64()?)?.clone(),
            };
            (path, rest)
        };
        match verb {
            "p" => {
                let list = at(root, &path)?.as_array_mut()?;
                let start = index(rest.first()?)?.min(list.len());
                let end = start.saturating_add(index(rest.get(1)?)?).min(list.len());
                list.splice(start..end, rest.get(2)?.as_array()?.iter().cloned());
            }
            "m" => {
                let list = at(root, &path)?.as_array_mut()?;
                let order = rest.first()?.as_array()?;
                let moved = order.iter().map(|from| list.get(index(from)?).cloned()).collect::<Option<Vec<_>>>()?;
                if moved.len() != list.len() {
                    return None;
                }
                *list = moved;
            }
            _ => {
                let (last, parent) = path.split_last()?;
                match (at(root, parent)?, last) {
                    (Value::Object(object), Value::String(key)) => {
                        if verb == "s" {
                            object.insert(key.clone(), rest.first()?.clone());
                        } else {
                            object.remove(key);
                        }
                    }
                    (Value::Array(list), place) => {
                        let place = index(place).filter(|place| *place < list.len())?;
                        if verb == "s" {
                            list[place] = rest.first()?.clone();
                        } else {
                            list.remove(place);
                        }
                    }
                    _ => return None,
                }
            }
        }
        previous = Some(path);
    }
    Some(())
}

/// Reconstruct one document's current JSON value from its latest `base` revision plus any `delta`s.
fn document_value(conn: &Connection, document: i64, kind: &str) -> Result<Value, DurableError> {
    let revisions = rows(
        conn,
        &format!(
            "SELECT kind, content FROM document_revisions WHERE document_id = {document} AND seq >= (
                 SELECT max(seq) FROM document_revisions WHERE document_id = {document} AND kind = 'base'
             ) ORDER BY seq ASC"
        ),
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    let mut value = None;
    let mut names = HashMap::new();
    for (revision, content) in revisions {
        let content = json_of(&content, kind)?;
        if revision == "base" {
            value = Some(content);
        } else {
            let applied = value.as_mut().and_then(|value| apply_changes(value, &content, &mut names));
            applied.ok_or_else(|| unreadable(kind))?;
        }
    }
    value.ok_or_else(|| unreadable(kind))
}

/// The current value of a conversation's `kind` document.
fn conversation_doc(conn: &Connection, conversation: i64, kind: &str) -> Result<Option<Value>, DurableError> {
    let document: Option<i64> = conn
        .query_row(
            "SELECT id FROM documents WHERE kind = ?1 AND scope_kind = 'conversation' AND owner_id = ?2
             AND family = 0 AND retired_at IS NULL ORDER BY created_at DESC LIMIT 1",
            params![Value::from(kind).to_string(), conversation],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let Some(document) = document else { return Ok(None) };
    document_value(conn, document, kind).map(Some)
}

/// All live task-scoped `aiden.execution-binding` documents, keyed by `(conversation_id, task_id)`.
fn task_execution_bindings(conn: &Connection) -> Result<Vec<(i64, i64, Value)>, DurableError> {
    let task_conversations: HashMap<i64, i64> =
        rows(conn, "SELECT id, conversation_id FROM tasks", |row| Ok((row.get(0)?, row.get(1)?)))?
            .into_iter()
            .collect();
    let mut statement = conn
        .prepare(
            "SELECT id, owner_id FROM documents
             WHERE kind = ?1 AND scope_kind = 'task' AND family = 0 AND retired_at IS NULL
             ORDER BY owner_id ASC, created_at DESC, id DESC",
        )
        .map_err(map_sqlite_err)?;
    let docs = statement
        .query_map(params![Value::from(BOT_EXECUTION_DOC_KIND).to_string()], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    let mut seen_tasks = HashSet::new();
    let mut out = Vec::new();
    for (document_id, task_id) in docs {
        if !seen_tasks.insert(task_id) {
            continue;
        }
        let Some(&conversation_id) = task_conversations.get(&task_id) else {
            return Err(unreadable(BOT_EXECUTION_DOC_KIND));
        };
        let value = document_value(conn, document_id, BOT_EXECUTION_DOC_KIND)?;
        if !value.is_object() {
            return Err(unreadable(BOT_EXECUTION_DOC_KIND));
        }
        serde_json::from_value::<BotExecutionDoc>(value.clone()).map_err(|_| unreadable(BOT_EXECUTION_DOC_KIND))?;
        out.push((conversation_id, task_id, value));
    }
    Ok(out)
}

#[derive(Default)]
struct Moved {
    conversations: usize,
    entries: usize,
    submissions: usize,
    /// Conversations a run was cut off in.
    interrupted: Vec<String>,
}

/// What an entry says about the inputs that point at it.
struct EntryFacts {
    conversation: i64,
    content: Option<Value>,
    asks_for_tools: bool,
    created_at: i64,
}

#[allow(clippy::too_many_lines)]
fn copy_records(source: &Connection, target: &Connection) -> Result<Moved, DurableError> {
    let mut moved = Moved::default();
    let mut inboxes: HashMap<i64, HashMap<i64, Value>> = HashMap::new();
    let conversations = rows(source, "SELECT id FROM conversations ORDER BY id ASC", |row| row.get::<_, i64>(0))?;
    for id in conversations {
        let model = conversation_doc(source, id, "pi.agent")?.and_then(|agent| agent.get("model").cloned());
        // The host sets the instructions again before the next turn.
        let agent = json!({ "model": model, "systemPrompt": Value::Null });
        target
            .execute(
                "INSERT INTO conversations (id, agent_json, created_at) VALUES (?1, ?2, ?3)",
                params![conversation_name(id), agent.to_string(), now_ms()],
            )
            .map_err(map_sqlite_err)?;
        for kind in SHARED_DOCS {
            if let Some(doc) = conversation_doc(source, id, kind)? {
                let name = conversation_name(id);
                target
                    .execute(
                        "INSERT INTO docs (conversation_id, key, value_json) VALUES (?1, ?2, ?3)",
                        params![name, format!("{kind}:{name}"), doc.to_string()],
                    )
                    .map_err(map_sqlite_err)?;
            }
        }
        let inbox = conversation_doc(source, id, "pi.inbox")?;
        let items = inbox.as_ref().and_then(|inbox| inbox.get("items")).and_then(Value::as_array);
        let waiting = items.into_iter().flatten().filter_map(|item| Some((item.get("id")?.as_i64()?, item.clone())));
        inboxes.insert(id, waiting.collect());
        moved.conversations += 1;
    }

    for (conversation_id, task_id, binding) in task_execution_bindings(source)? {
        let name = conversation_name(conversation_id);
        target
            .execute(
                "INSERT INTO docs (conversation_id, key, value_json) VALUES (?1, ?2, ?3)",
                params![name, format!("{BOT_EXECUTION_DOC_KIND}:{task_id}"), binding.to_string()],
            )
            .map_err(map_sqlite_err)?;
    }

    let mut facts: HashMap<i64, EntryFacts> = HashMap::new();
    let mut last_at = 0;
    let entries = rows(source, "SELECT id, conversation_id, head, record FROM entries ORDER BY id ASC", |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, Option<i64>>(2)?, row.get::<_, String>(3)?))
    })?;
    for (id, conversation, head, record) in entries {
        let record = json_of(&record, "an entry")?;
        let kind = record.get("kind").and_then(Value::as_str).ok_or_else(|| unreadable("an entry"))?;
        if record.get("edits").and_then(Value::as_array).is_some_and(|edits| !edits.is_empty()) {
            return Err(unreadable("an entry rewrites earlier ones"));
        }
        let model = record.get("model").cloned().unwrap_or_else(|| json!([]));
        let message = model.get(0);
        // Pi Durable keeps no time of its own: a message's is the only one, and order fills the gaps.
        let created_at =
            message.and_then(|message| message.get("timestamp")).and_then(Value::as_i64).unwrap_or(last_at);
        last_at = created_at;
        let content = message.and_then(|message| message.get("content")).cloned();
        let parts = content.as_ref().and_then(Value::as_array);
        let asks_for_tools = kind == ASSISTANT_ENTRY_KIND
            && parts.is_some_and(|parts| parts.iter().any(|part| part.get("type") == Some(&json!("toolCall"))));
        target
            .execute(
                "INSERT INTO entries (id, conversation_id, kind, head, data_json, model_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    conversation_name(conversation),
                    kind,
                    head,
                    record.get("data").map(Value::to_string),
                    model.to_string(),
                    created_at
                ],
            )
            .map_err(map_sqlite_err)?;
        facts.insert(id, EntryFacts { conversation, content, asks_for_tools, created_at });
        moved.entries += 1;
    }

    let stopping: HashSet<i64> =
        rows(source, "SELECT conversation_id FROM tasks WHERE abort_requested = 1 AND status != 'terminal'", |row| {
            row.get(0)
        })?
        .into_iter()
        .collect();
    let submissions =
        rows(source, "SELECT id, conversation_id, status, record FROM submissions ORDER BY id ASC", |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?))
        })?;
    for (id, conversation, status, record) in submissions {
        let record = json_of(&record, "a message")?;
        let text = |key: &str| record.get(key).and_then(Value::as_str);
        let entry = record.get("entry").and_then(Value::as_i64);
        let placed = entry.and_then(|entry| facts.get(&entry));
        let waiting = inboxes.get(&conversation).and_then(|inbox| inbox.get(&id));
        let (mut mode, mut draft) = (None, None);
        let content = if status == "queued" {
            // Its words are only in the inbox; a waiting write has no counterpart here.
            let item = waiting.filter(|item| item.get("mode") != Some(&json!("write")));
            let item = item.ok_or_else(|| unreadable("a waiting message has no text"))?;
            mode = item.get("mode").and_then(Value::as_str);
            draft = item.get("entry");
            Some(item.get("content").cloned().ok_or_else(|| unreadable("a waiting message has no text"))?)
        } else {
            placed.and_then(|entry| entry.content.clone())
        };
        let unfinished = status == "placed";
        let tools_started = unfinished
            && facts.iter().any(|(later, facts)| {
                facts.asks_for_tools && facts.conversation == conversation && entry.is_some_and(|entry| *later > entry)
            });
        if unfinished {
            moved.interrupted.push(conversation_name(conversation));
        }
        let detail =
            record.get("detail").map(|detail| detail.as_str().map_or_else(|| detail.to_string(), str::to_owned));
        target
            .execute(
                "INSERT INTO submissions (
                     id, conversation_id, request_id, sub_type, status, content_json, entry_id,
                     when_busy, created_at, entry_kind, entry_data_json, reason, detail, answer_id,
                     abort_requested, tools_started
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    id,
                    conversation_name(conversation),
                    text("requestId"),
                    text("type").ok_or_else(|| unreadable("a message"))?,
                    status,
                    content.map(|content| content.to_string()),
                    entry,
                    mode,
                    placed.map_or(last_at, |entry| entry.created_at),
                    draft.and_then(|draft| draft.get("kind")).and_then(Value::as_str),
                    draft.and_then(|draft| draft.get("data")).map(Value::to_string),
                    text("reason"),
                    detail,
                    record.get("answer").and_then(Value::as_i64),
                    unfinished && stopping.contains(&conversation),
                    tools_started,
                ],
            )
            .map_err(map_sqlite_err)?;
        moved.submissions += 1;
    }
    Ok(moved)
}

/// Migrate an Electron `@earendil-works/pi-durable` `session.sqlite` into the Rust
/// [`SqliteDurableStorage`] schema. The original is kept beside it as `<path>.electron.bak` and the
/// new file takes its place in one step; on any error the original stays where it was.
///
/// The file must not be open anywhere else.
pub fn migrate_electron_session_sqlite(path: &Path) -> Result<ElectronSessionMigration, DurableError> {
    if !is_electron_session_sqlite(path)? {
        return Err(DurableError::Storage("Session file is not an Electron Pi Durable database.".to_owned()));
    }
    let source = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(map_sqlite_err)?;
    let version: i64 =
        source.query_row("SELECT version FROM durable_schema", [], |row| row.get(0)).map_err(map_sqlite_err)?;
    if version > NEWEST_SCHEMA {
        return Err(unreadable("a newer version of Aiden wrote it"));
    }
    // Nearly everything can still be in the write-ahead log. Folding it in makes the file whole on
    // its own, and leaves no log behind that SQLite would replay into the new file. This fails
    // while another connection has the session open.
    let journal: String =
        source.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0)).map_err(map_sqlite_err)?;
    if journal != "delete" {
        return Err(unreadable("it is open somewhere else"));
    }

    let fresh = beside(path, ".migrating");
    for suffix in ["", "-wal", "-shm"] {
        remove_if_present(&beside(&fresh, suffix))?;
    }
    let moved = {
        let storage = SqliteDurableStorage::open_file(&fresh)?;
        let moved = {
            let conn = lock(&storage.conn);
            let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
            let moved = copy_records(&source, &tx)?;
            tx.commit().map_err(map_sqlite_err)?;
            moved
        };
        // Whether a cut-off call already had its effect is not carried over, so an unsafe one must
        // never run again.
        for conversation in &moved.interrupted {
            for pending in pending_tool_calls(&storage.active_context(conversation, None)?)? {
                storage.memo_get_or_set(&pending.task_id.to_string(), TOOL_STARTED_MEMO, &Value::Bool(true))?;
            }
        }
        let folded: String = lock(&storage.conn)
            .query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))
            .map_err(map_sqlite_err)?;
        if folded != "delete" {
            return Err(unreadable("the new file could not be finished"));
        }
        moved
    };
    drop(source);

    let backup_path = free_backup_path(path);
    let copying = beside(&backup_path, ".copying");
    std::fs::copy(path, &copying).map_err(file_error)?;
    for file in [&copying, &fresh] {
        std::fs::File::open(file).and_then(|file| file.sync_all()).map_err(file_error)?;
    }
    std::fs::rename(&copying, &backup_path).map_err(file_error)?;
    std::fs::rename(&fresh, path).map_err(file_error)?;
    Ok(ElectronSessionMigration {
        conversations: moved.conversations,
        entries: moved.entries,
        submissions: moved.submissions,
        backup_path,
    })
}
