//! Sessions an unreleased build of this app wrote in tables of its own.
//!
//! No released app reads them, so the conversation is written over into Pi's format once and the
//! original kept beside it. A turn that was cut off is not carried on: it ends as interrupted. A
//! message that still waited in the queue is refused when its turn comes, because its claim names the
//! submission id it had before the import.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value, json};

use super::commit::{Commit, EntryDraft, Head, Scope};
use super::docs::set_doc_key;
use super::{INBOX_DOC, ROOT, open::prepare, parse, unreadable};
use crate::durable_harness::{DurableError, DurableModelRef, USER_ENTRY_KIND, map_sqlite_err};

/// Documents about turns that end here, and so mean nothing afterwards.
const TURN_DOCS: [&str; 5] =
    ["aiden.execution-", "aiden.bot-input-identity", "aiden.bot-partial-answer", "aiden.task-memos", "pi."];

/// Entries and messages were numbered apart; Pi numbers everything together. These keep each order and
/// stay clear of the ids a new conversation takes for itself.
fn entry_id(old: i64) -> i64 {
    old * 2 + 8
}

fn submission_id(old: i64) -> i64 {
    old * 2 + 9
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    PathBuf::from(name)
}

fn file_error(error: std::io::Error) -> DurableError {
    DurableError::Storage(error.to_string())
}

/// A name for the original that no earlier copy has.
fn free_backup_path(path: &Path) -> PathBuf {
    let first = beside(path, ".rust.bak");
    if !first.exists() {
        return first;
    }
    (2_u32..).map(|n| beside(path, &format!(".rust-{n}.bak"))).find(|path| !path.exists()).unwrap_or(first)
}

pub(super) fn import(path: &Path) -> Result<(), DurableError> {
    let source = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(map_sqlite_err)?;
    // Fold the write-ahead log in, so the copy is whole and no log is left to replay into the new file.
    let journal: String =
        source.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0)).map_err(map_sqlite_err)?;
    if journal != "delete" {
        return Err(unreadable("it is open somewhere else"));
    }
    let fresh = beside(path, ".importing");
    for suffix in ["", "-wal", "-shm"] {
        match std::fs::remove_file(beside(&fresh, suffix)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(file_error(error)),
            _ => {}
        }
    }
    {
        let target = Connection::open(&fresh).map_err(map_sqlite_err)?;
        prepare(&target)?;
        let mut commit = Commit::begin(&target)?;
        copy(&source, &mut commit)?;
        commit.finish()?;
        let folded: String =
            target.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0)).map_err(map_sqlite_err)?;
        if folded != "delete" {
            return Err(unreadable("the new file could not be finished"));
        }
    }
    drop(source);

    let backup = free_backup_path(path);
    let copying = beside(&backup, ".copying");
    std::fs::copy(path, &copying).map_err(file_error)?;
    for file in [&copying, &fresh] {
        std::fs::File::open(file).and_then(|file| file.sync_all()).map_err(file_error)?;
    }
    std::fs::rename(&copying, &backup).map_err(file_error)?;
    std::fs::rename(&fresh, path).map_err(file_error)
}

/// Every row of `sql` as an object. Columns an older build did not have are simply missing.
fn rows(source: &Connection, sql: &str) -> Result<Vec<Map<String, Value>>, DurableError> {
    let mut statement = source.prepare(sql).map_err(map_sqlite_err)?;
    let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let found = statement
        .query_map([], |row| {
            let mut object = Map::new();
            for (index, column) in columns.iter().enumerate() {
                match row.get::<_, rusqlite::types::Value>(index)? {
                    rusqlite::types::Value::Integer(value) => object.insert(column.clone(), json!(value)),
                    rusqlite::types::Value::Text(value) => object.insert(column.clone(), json!(value)),
                    _ => None,
                };
            }
            Ok(object)
        })
        .map_err(map_sqlite_err)?;
    found.collect::<Result<_, _>>().map_err(map_sqlite_err)
}

fn json_of(row: &Map<String, Value>, column: &str) -> Result<Option<Value>, DurableError> {
    row.get(column).and_then(Value::as_str).map(|raw| parse(raw, "a saved value")).transpose()
}

fn copy(source: &Connection, commit: &mut Commit<'_>) -> Result<(), DurableError> {
    let what = "a row of an older format";
    let integer = |row: &Map<String, Value>, column: &str| row.get(column).and_then(Value::as_i64);
    let root = |row: &Map<String, Value>| row.get("conversation_id") == Some(&json!("root"));

    for row in rows(source, "SELECT * FROM conversations WHERE id = 'root'")? {
        let model = json_of(&row, "agent_json")?.and_then(|mut agent| agent.get_mut("model").map(Value::take));
        if let Some(model) = model.and_then(|model| serde_json::from_value::<DurableModelRef>(model).ok()) {
            commit.set_agent_model(ROOT, &model)?;
        }
    }
    for row in rows(source, "SELECT * FROM entries ORDER BY id")? {
        if !root(&row) {
            return Err(unreadable("it holds more than one conversation"));
        }
        let old = integer(&row, "id").ok_or_else(|| unreadable(what))?;
        let Some(Value::Array(model)) = json_of(&row, "model_json")? else { return Err(unreadable(what)) };
        let kind = super::text(&row, "kind").ok_or_else(|| unreadable(what))?;
        let mut entry = EntryDraft::new(kind, json_of(&row, "data_json")?, model);
        entry.head = integer(&row, "head").map_or(Head::None, |head| Head::Entry(entry_id(head)));
        commit.claim(entry_id(old), "entry")?;
        commit.insert_entry(ROOT, entry_id(old), entry)?;
    }

    let mut waiting = Vec::new();
    for row in rows(source, "SELECT * FROM submissions ORDER BY id")? {
        if !root(&row) {
            return Err(unreadable("it holds more than one conversation"));
        }
        let id = submission_id(integer(&row, "id").ok_or_else(|| unreadable(what))?);
        let field = |column: &str| super::text(&row, column).map(str::to_owned);
        let kind = field("sub_type").ok_or_else(|| unreadable(what))?;
        let status = field("status").ok_or_else(|| unreadable(what))?;
        let mut record = Map::new();
        for (key, value) in
            [("requestId", field("request_id")), ("reason", field("reason")), ("detail", field("detail"))]
        {
            if let Some(value) = value {
                record.insert(key.to_owned(), json!(value));
            }
        }
        for (key, column) in [("entry", "entry_id"), ("answer", "answer_id")] {
            if let Some(old) = integer(&row, column) {
                record.insert(key.to_owned(), json!(entry_id(old)));
            }
        }
        record.insert("type".to_owned(), json!(kind));
        // An input whose history says nothing about its tools must not be retried on a guess.
        record.insert("toolsStarted".to_owned(), json!(integer(&row, "tools_started").unwrap_or(1) != 0));
        let status = match (status.as_str(), kind.as_str()) {
            ("placed", "input") => {
                record.insert("reason".to_owned(), json!("interrupted"));
                "unanswered"
            }
            ("placed", _) => "done",
            ("queued", _) => {
                let mode = if field("when_busy").as_deref() == Some("steer") { "steer" } else { "followUp" };
                let content = json_of(&row, "content_json")?.unwrap_or(Value::Null);
                let mut item = json!({ "id": id, "mode": mode, "content": content });
                let (own, data) = (field("entry_kind"), json_of(&row, "entry_data_json")?);
                if own.is_some() || data.is_some() {
                    item["entry"] = json!({ "kind": own.as_deref().unwrap_or(USER_ENTRY_KIND) });
                    if let Some(data) = data {
                        item["entry"]["data"] = data;
                    }
                }
                waiting.push(item);
                record.shift_remove("toolsStarted");
                "queued"
            }
            (settled, _) => settled,
        };
        record.insert("status".to_owned(), json!(status));
        commit.insert_submission(ROOT, Some(id), record)?;
    }
    if !waiting.is_empty() {
        commit.put_doc(INBOX_DOC, Scope::Conversation(ROOT), None, &json!({ "items": waiting }))?;
    }

    for row in rows(source, "SELECT * FROM docs WHERE conversation_id = 'root'")? {
        let key = super::text(&row, "key").ok_or_else(|| unreadable(what))?;
        if !TURN_DOCS.iter().any(|kind| key.starts_with(kind))
            && let Some(value) = json_of(&row, "value_json")?
        {
            set_doc_key(commit, ROOT, "root", key, &value)?;
        }
    }
    Ok(())
}
