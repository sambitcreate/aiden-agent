//! Pi's documents, and where the ones this app names by `kind:scope` are kept.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Map, Value, json};

use super::changes::apply_changes;
use super::commit::{Commit, Scope};
use super::{LIVE_DOC, ids_of, parse, parse_object, runs::Run, text, unreadable};
use crate::bot_execution::BOT_EXECUTION_DOC_KIND;
use crate::bot_resume_operations::{BOT_COST_RECEIPT_SCOPE_DOC_KIND, BOT_RESUME_OPERATIONS_DOC_KIND};
use crate::durable_harness::{DurableError, map_sqlite_err};
use crate::harness_host::BOT_PARTIAL_ANSWER_DOC_KEY;

/// Conversation documents both apps keep, one per conversation.
const SHARED_DOCS: [&str; 2] = [BOT_RESUME_OPERATIONS_DOC_KIND, BOT_COST_RECEIPT_SCOPE_DOC_KIND];
/// Documents only this app keeps, keyed by the name it uses. The Electron app never reads the kind.
pub(super) const OWN_DOC: &str = "aiden.native-doc";

/// The version of `pi.live` a new conversation gets; [`live`] brings older ones up to it.
const OLDEST_LIVE: i64 = 3;

/// The newest version of a document kind this app reads.
pub(super) fn known_version(kind: &str) -> i64 {
    if kind == LIVE_DOC { 4 } else { 1 }
}

/// The version to write a document in. `pi.live` stays at the one it has, so the Electron app that
/// wrote it can go on: 0.74 (Pi 1.8) reads up to 3. Version 4 (Pi 1.10) only adds when a waiting
/// retry began, which this app never writes itself.
pub(super) fn written_version(conn: &Connection, kind: &str, id: i64) -> Result<i64, DurableError> {
    if kind != LIVE_DOC {
        return Ok(known_version(kind));
    }
    let found: Option<i64> = conn
        .query_row("SELECT max(version) FROM document_revisions WHERE document_id = ?1", params![id], |row| row.get(0))
        .map_err(map_sqlite_err)?;
    Ok(found.map_or(OLDEST_LIVE, |version| version.clamp(OLDEST_LIVE, known_version(kind))))
}

pub(super) fn task(conn: &Connection, id: i64) -> Result<Option<Map<String, Value>>, DurableError> {
    let raw: Option<String> = conn
        .query_row("SELECT record FROM tasks WHERE id = ?1", params![id], |row| row.get(0))
        .optional()
        .map_err(map_sqlite_err)?;
    raw.map(|raw| parse_object(&raw, "a task")).transpose()
}

pub(super) fn task_status(task: &Map<String, Value>) -> &str {
    task.get("state").and_then(|state| state.get("status")).and_then(Value::as_str).unwrap_or_default()
}

pub(super) fn checkpoint(task: &Map<String, Value>) -> Map<String, Value> {
    task.get("state").and_then(|state| state.get("checkpoint")).and_then(Value::as_object).cloned().unwrap_or_default()
}

/// Tasks of a conversation that have not ended, oldest first.
pub(super) fn open_tasks(conn: &Connection, conversation: i64) -> Result<Vec<Map<String, Value>>, DurableError> {
    let mut statement = conn
        .prepare("SELECT record FROM tasks WHERE conversation_id = ?1 AND status != 'terminal' ORDER BY id")
        .map_err(map_sqlite_err)?;
    let rows = statement.query_map(params![conversation], |row| row.get::<_, String>(0)).map_err(map_sqlite_err)?;
    rows.map(|raw| parse_object(&raw.map_err(map_sqlite_err)?, "a task")).collect()
}

/// The live document at an address: its id and record.
pub(super) fn find(
    conn: &Connection,
    kind: &str,
    scope: Scope,
    key: Option<&str>,
) -> Result<Option<(i64, Map<String, Value>)>, DurableError> {
    let (scope_kind, owner) = scope.columns();
    let found: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, record FROM documents WHERE kind = ?1 AND scope_kind = ?2 AND owner_id = ?3
             AND family = ?4 AND key_value = ?5 AND retired_at IS NULL ORDER BY created_at DESC LIMIT 1",
            params![kind, scope_kind, owner, i64::from(key.is_some()), key.unwrap_or_default()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    found.map(|(id, raw)| Ok((id, parse_object(&raw, kind)?))).transpose()
}

/// Every live document of one owner.
pub(super) fn live_docs(conn: &Connection, scope: Scope) -> Result<Vec<(i64, Map<String, Value>)>, DurableError> {
    let (scope_kind, owner) = scope.columns();
    let mut statement = conn
        .prepare("SELECT id, record FROM documents WHERE scope_kind = ?1 AND owner_id = ?2 AND retired_at IS NULL ORDER BY id")
        .map_err(map_sqlite_err)?;
    let rows = statement
        .query_map(params![scope_kind, owner], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))
        .map_err(map_sqlite_err)?;
    rows.map(|row| {
        let (id, raw) = row.map_err(map_sqlite_err)?;
        Ok((id, parse_object(&raw, "a document")?))
    })
    .collect()
}

/// A document's value: its latest full revision and the changes after it.
pub(super) fn value_of(conn: &Connection, id: i64, kind: &str) -> Result<(Value, i64), DurableError> {
    let mut statement = conn
        .prepare(
            "SELECT kind, version, content FROM document_revisions WHERE document_id = ?1 AND seq >= (
                 SELECT max(seq) FROM document_revisions WHERE document_id = ?1 AND kind = 'base'
             ) ORDER BY seq",
        )
        .map_err(map_sqlite_err)?;
    let revisions = statement
        .query_map(params![id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)))
        .map_err(map_sqlite_err)?;
    let mut found: Option<(Value, i64)> = None;
    let mut names = HashMap::new();
    for revision in revisions {
        let (revision, written_as, content) = revision.map_err(map_sqlite_err)?;
        if written_as > known_version(kind) {
            return Err(DurableError::ForeignSession);
        }
        let content = parse(&content, kind)?;
        if revision == "base" {
            found = Some((content, written_as));
        } else {
            // A change belongs to the version of the value it changes.
            let base = found.as_mut().filter(|(_, version)| *version == written_as);
            let applied = base.and_then(|(value, _)| apply_changes(value, &content, &mut names));
            applied.ok_or_else(|| unreadable(kind))?;
        }
    }
    found.ok_or_else(|| unreadable(kind))
}

pub(super) fn read(
    conn: &Connection,
    kind: &str,
    scope: Scope,
    key: Option<&str>,
) -> Result<Option<Value>, DurableError> {
    let Some((id, _)) = find(conn, kind, scope, key)? else { return Ok(None) };
    value_of(conn, id, kind).map(|(value, _)| Some(value))
}

/// `pi.live` in version 3 or, when it was saved so, 4; an older one is brought up to 3 as Pi does.
pub(super) fn live(conn: &Connection, conversation: i64) -> Result<Map<String, Value>, DurableError> {
    let Some((id, _)) = find(conn, LIVE_DOC, Scope::Conversation(conversation), None)? else {
        return Ok(Map::new());
    };
    let (value, version) = value_of(conn, id, LIVE_DOC)?;
    let Value::Object(mut live) = value else { return Err(unreadable(LIVE_DOC)) };
    if version < OLDEST_LIVE {
        if let Some(run) = live.get_mut("run").and_then(Value::as_object_mut)
            && !run.get("turns").is_some_and(Value::is_number)
        {
            run.insert("turns".to_owned(), json!(0));
        }
        let rename = |status: &mut Value| {
            if let Some(status) = status.as_object_mut()
                && !status.contains_key("trigger")
                && let Some(reason) = status.shift_remove("reason")
            {
                status.insert("trigger".to_owned(), reason);
            }
        };
        live.get_mut("compactions").and_then(Value::as_array_mut).into_iter().flatten().for_each(rename);
        live.get_mut("compactionFailure").into_iter().for_each(rename);
    }
    Ok(live)
}

/// Where the document this app calls `name` is kept.
enum Place<'n> {
    /// The answer being streamed (`pi.live.generation.message`).
    Partial,
    Shared(&'n str),
    /// The binding of the turn that is running or was cut off: Pi keeps it on the turn's task.
    RunBinding(i64),
    Own,
}

fn place<'n>(conn: &Connection, conversation: i64, called: &str, name: &'n str) -> Result<Place<'n>, DurableError> {
    if name == BOT_PARTIAL_ANSWER_DOC_KEY {
        return Ok(Place::Partial);
    }
    let Some((kind, scope)) = name.split_once(':') else { return Ok(Place::Own) };
    if SHARED_DOCS.contains(&kind) && scope == called {
        return Ok(Place::Shared(kind));
    }
    if kind == BOT_EXECUTION_DOC_KIND
        && let Ok(submission) = scope.parse::<i64>()
        && let Some(run) = Run::of(&live(conn, conversation)?)
        && run.inputs.first() == Some(&submission)
    {
        return Ok(Place::RunBinding(run.task));
    }
    Ok(Place::Own)
}

/// The document this app calls `name` in the conversation it calls `called`.
pub(crate) fn read_doc_key(
    conn: &Connection,
    conversation: i64,
    called: &str,
    name: &str,
) -> Result<Option<Value>, DurableError> {
    let scope = Scope::Conversation(conversation);
    match place(conn, conversation, called, name)? {
        Place::Partial => {
            Ok(live(conn, conversation)?.get("generation").and_then(|generation| generation.get("message")).cloned())
        }
        Place::Shared(kind) => read(conn, kind, scope, None),
        Place::RunBinding(task) => read(conn, BOT_EXECUTION_DOC_KIND, Scope::Task(task), None),
        Place::Own => read(conn, OWN_DOC, scope, Some(name)),
    }
}

pub(crate) fn set_doc_key(
    commit: &mut Commit<'_>,
    conversation: i64,
    called: &str,
    name: &str,
    value: &Value,
) -> Result<(), DurableError> {
    let scope = Scope::Conversation(conversation);
    match place(commit.conn(), conversation, called, name)? {
        Place::Partial => commit.save_partial(conversation, Some(value)),
        Place::Shared(kind) => commit.put_doc(kind, scope, None, value),
        Place::RunBinding(task) => commit.put_doc(BOT_EXECUTION_DOC_KIND, Scope::Task(task), None, value),
        Place::Own => commit.put_doc(OWN_DOC, scope, Some(name), value),
    }
}

/// Every document this app reads by name in a conversation.
pub(crate) fn scoped_docs(
    conn: &Connection,
    conversation: i64,
    called: &str,
) -> Result<HashMap<String, Value>, DurableError> {
    let mut found = HashMap::new();
    for (id, record) in live_docs(conn, Scope::Conversation(conversation))? {
        let kind = text(&record, "kind").unwrap_or_default();
        let name = match text(&record, "key") {
            Some(key) if kind == OWN_DOC => key.to_owned(),
            None if SHARED_DOCS.contains(&kind) => format!("{kind}:{called}"),
            _ => continue,
        };
        found.insert(name, value_of(conn, id, kind)?.0);
    }
    if let Some(run) = Run::of(&live(conn, conversation)?)
        && let Some(first) = run.inputs.first()
        && let Some(binding) = read(conn, BOT_EXECUTION_DOC_KIND, Scope::Task(run.task), None)?
    {
        found.insert(format!("{BOT_EXECUTION_DOC_KIND}:{first}"), binding);
    }
    Ok(found)
}

/// Ids of the open tasks `task` owns.
pub(super) fn open_children(conn: &Connection, conversation: i64, task: i64) -> Result<Vec<i64>, DurableError> {
    let open = open_tasks(conn, conversation)?;
    Ok(open
        .iter()
        .filter(|record| super::id_of(record, "owner") == Some(task))
        .filter_map(|record| super::id_of(record, "id"))
        .collect())
}

impl Run {
    /// The turn `live` says is running, or was when its process stopped.
    pub(super) fn of(live: &Map<String, Value>) -> Option<Self> {
        let run = live.get("run")?.as_object()?;
        Some(Self {
            task: super::id_of(run, "taskId")?,
            inputs: ids_of(run.get("inputs")),
            turns: super::id_of(run, "turns").unwrap_or(0),
        })
    }
}
