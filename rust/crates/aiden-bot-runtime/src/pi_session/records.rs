//! Pi's entries and submissions as the records this app works with.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension as _, params, params_from_iter};
use serde_json::{Map, Value, json};

use super::commit::Scope;
use super::docs::{live, read, task};
use super::runs::Run;
use super::{INBOX_DOC, ROOT, id_of, parse_object, text, unreadable};
use crate::durable_harness::{
    ASSISTANT_ENTRY_KIND, DurableError, EntryRecord, SubmissionRecord, SubmitInput, TOOL_RESULT_ENTRY_KIND, lock,
    map_sqlite_err,
};

const ROOT_NAME: &str = "root";

/// What this app calls each conversation. Pi knows them by id; the one a Bot talks in is `root`.
#[derive(Default)]
pub(crate) struct Names(Mutex<HashMap<String, i64>>);

impl Names {
    pub(crate) fn id(&self, name: &str) -> Option<i64> {
        if name == ROOT_NAME {
            return Some(ROOT);
        }
        lock(&self.0).get(name).copied().or_else(|| name.parse().ok())
    }

    pub(crate) fn add(&self, name: &str, id: i64) {
        lock(&self.0).insert(name.to_owned(), id);
    }

    pub(super) fn name(&self, id: i64) -> String {
        if id == ROOT {
            return ROOT_NAME.to_owned();
        }
        lock(&self.0).iter().find(|(_, known)| **known == id).map_or_else(|| id.to_string(), |(name, _)| name.clone())
    }
}

fn message_time(record: &Map<String, Value>) -> Option<i64> {
    let time = record.get("model")?.get(0)?.get("timestamp")?;
    // A message written by this app can carry its time as a float.
    #[allow(clippy::cast_possible_truncation)]
    time.as_i64().or_else(|| time.as_f64().map(|time| time as i64))
}

/// Entries of a conversation that match `condition`, in id order. A system prompt that a later entry
/// of the same page leaves out has no messages.
pub(crate) fn entry_page(
    conn: &Connection,
    names: &Names,
    conversation: i64,
    condition: &str,
    bounds: &[i64],
    newest_first: bool,
    limit: Option<usize>,
) -> Result<Vec<EntryRecord>, DurableError> {
    let order = if newest_first { "DESC" } else { "ASC" };
    let limit = limit.map_or(-1, |limit| i64::try_from(limit).unwrap_or(i64::MAX));
    let sql = format!(
        "SELECT id, head, record FROM entries WHERE conversation_id = ? AND {condition} ORDER BY id {order} LIMIT ?"
    );
    let mut statement = conn.prepare(&sql).map_err(map_sqlite_err)?;
    let values = std::iter::once(conversation).chain(bounds.iter().copied()).chain([limit]).map(SqlValue::from);
    let rows = statement
        .query_map(params_from_iter(values), |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?, row.get::<_, String>(2)?))
        })
        .map_err(map_sqlite_err)?;
    let mut found = Vec::new();
    for row in rows {
        let (id, head, raw) = row.map_err(map_sqlite_err)?;
        found.push((id, head, parse_object(&raw, "an entry")?));
    }
    if newest_first {
        found.reverse();
    }
    let called = names.name(conversation);
    let mut entries = Vec::with_capacity(found.len());
    // Pi keeps no time of its own: a message's is the only one, and order fills the gaps.
    let mut last: Option<i64> = None;
    let mut omitted = HashSet::new();
    for (id, head, mut record) in found {
        let time = match message_time(&record).or(last) {
            Some(time) => time,
            None => time_before(conn, conversation, id)?,
        };
        last = Some(time);
        for edit in record.get("edits").and_then(Value::as_array).into_iter().flatten() {
            // `open` accepts no other edit than one system prompt leaving out an older one.
            let target = edit.get("target").and_then(Value::as_u64);
            omitted.extend(target.filter(|_| edit.get("action") == Some(&json!("omit"))));
        }
        let model = match record.shift_remove("model") {
            Some(Value::Array(model)) => model,
            None => Vec::new(),
            Some(_) => return Err(unreadable("an entry")),
        };
        let kind = text(&record, "kind").ok_or_else(|| unreadable("an entry"))?.to_owned();
        let mut data = record.shift_remove("data");
        // Pi keeps a tool's details on its message; this app also reads them beside its diagnostics.
        if kind == TOOL_RESULT_ENTRY_KIND
            && let Some(details) = model.first().and_then(|message| message.get("details"))
        {
            let data = data.get_or_insert_with(|| json!({}));
            if let Some(data) = data.as_object_mut() {
                data.entry("details").or_insert_with(|| details.clone());
            }
        }
        entries.push(EntryRecord {
            id: id.unsigned_abs(),
            conversation_id: called.clone(),
            kind,
            head: head.map(i64::unsigned_abs),
            data,
            model,
            created_at: time,
        });
    }
    for entry in entries.iter_mut().filter(|entry| omitted.contains(&entry.id)) {
        entry.model.clear();
    }
    if newest_first {
        entries.reverse();
    }
    Ok(entries)
}

/// When the last message before entry `id` was said; the first one after it for the earliest entries.
fn time_before(conn: &Connection, conversation: i64, id: i64) -> Result<i64, DurableError> {
    for (side, order) in [("<", "DESC"), (">", "ASC")] {
        let time: Option<f64> = conn
            .query_row(
                &format!(
                    "SELECT CAST(json_extract(record, '$.model[0].timestamp') AS REAL) FROM entries
                     WHERE conversation_id = ?1 AND id {side} ?2
                     AND json_extract(record, '$.model[0].timestamp') IS NOT NULL ORDER BY id {order} LIMIT 1"
                ),
                params![conversation, id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if let Some(time) = time {
            #[allow(clippy::cast_possible_truncation)]
            return Ok(time as i64);
        }
    }
    Ok(0)
}

fn waiting_item(conn: &Connection, conversation: i64, id: i64) -> Result<Option<Value>, DurableError> {
    let inbox = read(conn, INBOX_DOC, Scope::Conversation(conversation), None)?;
    let items = inbox.as_ref().and_then(|inbox| inbox.get("items")).and_then(Value::as_array);
    Ok(items.into_iter().flatten().find(|item| item.get("id").and_then(Value::as_i64) == Some(id)).cloned())
}

/// A saved submission as this app knows it. `raw` is its `record` column.
pub(crate) fn submission_record(conn: &Connection, names: &Names, raw: &str) -> Result<SubmissionRecord, DurableError> {
    let what = "a message";
    let record = parse_object(raw, what)?;
    let id = id_of(&record, "id").ok_or_else(|| unreadable(what))?;
    let conversation = id_of(&record, "conversationId").ok_or_else(|| unreadable(what))?;
    let status = text(&record, "status").ok_or_else(|| unreadable(what))?.to_owned();
    let entry = id_of(&record, "entry");
    let content = match entry {
        Some(entry) => conn
            .query_row("SELECT json_extract(record, '$.model[0]') FROM entries WHERE id = ?1", params![entry], |row| {
                row.get::<_, Option<String>>(0)
            })
            .optional()
            .map_err(map_sqlite_err)?
            .flatten()
            .map(|message| parse_object(&message, "an entry"))
            .transpose()?
            .and_then(|mut message| message.shift_remove("content")),
        None => waiting_item(conn, conversation, id)?.and_then(|item| item.get("content").cloned()),
    };
    let (mut abort_requested, mut tools_started) = (false, record.get("toolsStarted") == Some(&json!(true)));
    if status == "placed" {
        if let Some(run) = Run::of(&live(conn, conversation)?).filter(|run| run.inputs.contains(&id)) {
            tools_started = run.turns > 0;
            abort_requested =
                task(conn, run.task)?.is_some_and(|task| task.get("abortRequested") == Some(&json!(true)));
        }
    } else if status == "unanswered"
        && !record.contains_key("toolsStarted")
        && let Some(entry) = entry
    {
        tools_started = asked_for_tools_after(conn, conversation, entry)?;
    }
    let detail = record.get("detail").map(|detail| detail.as_str().map_or_else(|| detail.to_string(), str::to_owned));
    Ok(SubmissionRecord {
        id: id.unsigned_abs(),
        conversation_id: names.name(conversation),
        request_id: text(&record, "requestId").map(str::to_owned),
        sub_type: text(&record, "type").ok_or_else(|| unreadable(what))?.to_owned(),
        status,
        entry: entry.map(i64::unsigned_abs),
        content,
        reason: text(&record, "reason").map(str::to_owned),
        detail,
        answer: id_of(&record, "answer").map(i64::unsigned_abs),
        abort_requested,
        tools_started,
    })
}

/// Whether any tool was asked for after `entry`. The Electron app does not say which input a tool ran
/// for, so this can be true for an input that asked for none, never the other way round.
fn asked_for_tools_after(conn: &Connection, conversation: i64, entry: i64) -> Result<bool, DurableError> {
    conn.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM entries, json_each(entries.record, '$.model[0].content') AS part
             WHERE conversation_id = ?1 AND entries.id > ?2 AND json_extract(record, '$.kind') = ?3
             AND json_type(record, '$.model[0].content') = 'array' AND part.type = 'object'
             AND json_extract(part.value, '$.type') = 'toolCall'
         )",
        params![conversation, entry, ASSISTANT_ENTRY_KIND],
        |row| row.get(0),
    )
    .map_err(map_sqlite_err)
}

/// The input a submission was made with, for work that goes on after a restart.
pub(crate) fn submission_input(conn: &Connection, names: &Names, id: i64) -> Result<Option<SubmitInput>, DurableError> {
    let raw: Option<String> = conn
        .query_row("SELECT record FROM submissions WHERE id = ?1", params![id], |row| row.get(0))
        .optional()
        .map_err(map_sqlite_err)?;
    let Some(raw) = raw else { return Ok(None) };
    let record = submission_record(conn, names, &raw)?;
    let conversation = names.id(&record.conversation_id).ok_or_else(|| unreadable("a message"))?;
    let item = waiting_item(conn, conversation, id)?;
    if record.status == "queued" && record.content.is_none() {
        return Err(unreadable("a waiting message has no text"));
    }
    let item = |key: &str| item.as_ref().and_then(|item| item.get(key));
    let own = |key: &str| item("entry").and_then(|entry| entry.get(key));
    Ok(Some(SubmitInput {
        sub_type: record.sub_type,
        content: record.content.unwrap_or(Value::Null),
        request_id: record.request_id,
        entry_kind: own("kind").and_then(Value::as_str).map(str::to_owned),
        entry_data: own("data").cloned(),
        when_busy: item("mode").and_then(Value::as_str).map(str::to_owned),
    }))
}
