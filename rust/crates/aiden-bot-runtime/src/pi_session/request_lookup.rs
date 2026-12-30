//! What became of one request in a session file this app only looks at.

use std::path::Path;
use std::time::Duration;

use aiden_bots::proactive::{BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND, BOT_ROUTINE_NO_UPDATE_ENTRY_KIND};
use rusqlite::{Connection, OptionalExtension as _, params};

use super::records::{Names, entry_page, submission_record};
use super::schema::{Layout, layout, open_read_only};
use super::unreadable;
use crate::durable_harness::{DurableError, EntryRecord, SubmissionRecord, map_sqlite_err};

/// A request as a session file has it.
#[derive(Debug, Clone)]
pub(crate) struct SavedRequest {
    pub(crate) record: SubmissionRecord,
    /// What was said after it was placed; for a `done` one only its answer.
    pub(crate) answers: Vec<EntryRecord>,
    /// The Bot called `routine_no_update` for it, and nobody has used that yet.
    pub(crate) no_update: bool,
}

/// Looks for `request_id` in the session at `path`. Nothing is written, and nothing in it goes on.
pub(crate) fn saved_request(path: &Path, request_id: &str) -> Result<Option<SavedRequest>, DurableError> {
    match layout(path)? {
        Layout::Empty => return Ok(None),
        Layout::Pi(_) => {}
        Layout::Legacy => return Err(unreadable("it has an unknown form")),
    }
    let conn = open_read_only(path)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(map_sqlite_err)?;
    // Before schema 3, indexed strings are JSON literals.
    let found: Option<(i64, String)> = conn
        .query_row(
            "SELECT conversation_id, record FROM submissions WHERE request_id IN (?1, json_quote(?1))
             ORDER BY id DESC LIMIT 1",
            params![request_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let Some((conversation, raw)) = found else { return Ok(None) };
    let names = Names::default();
    let record = submission_record(&conn, &names, &raw)?;
    let page =
        |condition, id: u64| entry_page(&conn, &names, conversation, condition, &[id.cast_signed()], false, None);
    let answers = match (record.status.as_str(), record.answer, record.entry) {
        ("done", Some(answer), _) => page("id = ?", answer)?,
        ("done", None, _) => return Err(unreadable("an answer")),
        ("placed", _, Some(entry)) => page("id > ?", entry)?,
        _ => Vec::new(),
    };
    if record.status == "done" && answers.is_empty() {
        return Err(unreadable("an answer"));
    }
    Ok(Some(SavedRequest { answers, no_update: no_update(&conn, request_id)?, record }))
}

/// Whether the newest `routine_no_update` mark of `request_id` has not been used.
fn no_update(conn: &Connection, request_id: &str) -> Result<bool, DurableError> {
    let newest: Option<String> = conn
        .query_row(
            "SELECT json_extract(record, '$.kind') FROM entries
             WHERE json_extract(record, '$.kind') IN (?1, ?2) AND json_extract(record, '$.data.requestId') = ?3
             ORDER BY id DESC LIMIT 1",
            params![BOT_ROUTINE_NO_UPDATE_ENTRY_KIND, BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND, request_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    Ok(newest.as_deref() == Some(BOT_ROUTINE_NO_UPDATE_ENTRY_KIND))
}
