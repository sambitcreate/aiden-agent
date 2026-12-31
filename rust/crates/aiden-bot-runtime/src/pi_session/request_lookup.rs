//! What became of one request in a session file this app only looks at.

use std::path::Path;
use std::time::Duration;

use aiden_bots::proactive::{BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND, BOT_ROUTINE_NO_UPDATE_ENTRY_KIND};
use rusqlite::{Connection, OptionalExtension as _, params};

use super::records::{Names, entry_page, submission_record};
use super::schema::{Layout, layout, open_read_only};
use super::unreadable;
use crate::bot_session_service::BOT_NOTICE_ENTRY_KIND;
use crate::durable_harness::{DurableError, EntryRecord, SubmissionRecord, map_sqlite_err};

/// A request as a session file has it.
#[derive(Debug, Clone)]
pub(crate) struct SavedRequest {
    pub(crate) record: SubmissionRecord,
    /// What was said after it was placed; for a `done` one only its answer.
    pub(crate) answers: Vec<EntryRecord>,
    /// Everything between the request and the end of its run, its tool calls too.
    pub(crate) run: Vec<EntryRecord>,
    /// It was given up because the app closed while it ran, not because somebody stopped it.
    pub(crate) cut_off: bool,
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
    let gave_up = match record.reason.as_deref() {
        Some("aborted") if record.status == "unanswered" => interrupted_notice(&conn, conversation, record.id)?,
        _ => None,
    };
    let answers = match (record.status.as_str(), record.answer, record.entry) {
        ("done", Some(answer), _) => page("id = ?", answer)?,
        ("done", None, _) => return Err(unreadable("an answer")),
        ("placed", _, Some(entry)) => page("id > ?", entry)?,
        // What it said until then. Later runs are not its own.
        (_, _, Some(entry)) if gave_up.is_some_and(|notice| notice > entry) => {
            let mut said = page("id > ?", entry)?;
            said.retain(|answer| gave_up.is_some_and(|notice| answer.id < notice));
            said
        }
        _ => Vec::new(),
    };
    if record.status == "done" && answers.is_empty() {
        return Err(unreadable("an answer"));
    }
    let run = match (record.status.as_str(), record.entry, record.answer) {
        ("done", Some(entry), Some(answer)) => {
            let bounds = [entry.cast_signed(), answer.cast_signed()];
            entry_page(&conn, &names, conversation, "id > ? AND id <= ?", &bounds, false, None)?
        }
        _ => answers.clone(),
    };
    let no_update = no_update(&conn, request_id)?;
    Ok(Some(SavedRequest { answers, run, cut_off: gave_up.is_some(), no_update, record }))
}

/// The entry that says the app closed while `submission` ran (`notice: "interrupted"`).
fn interrupted_notice(conn: &Connection, conversation: i64, submission: u64) -> Result<Option<u64>, DurableError> {
    conn.query_row(
        "SELECT id FROM entries
         WHERE conversation_id = ?1 AND json_extract(record, '$.kind') = ?2
           AND json_extract(record, '$.data.notice') = 'interrupted'
           AND CAST(json_extract(record, '$.data.submissionId') AS TEXT) = ?3
         ORDER BY id LIMIT 1",
        params![conversation, BOT_NOTICE_ENTRY_KIND, submission.to_string()],
        |row| row.get::<_, i64>(0),
    )
    .optional()
    .map(|id| id.map(i64::cast_unsigned))
    .map_err(map_sqlite_err)
}

/// Whether the session at `path` has an input that is not settled. Nothing is written.
pub(crate) fn has_unfinished_input(path: &Path) -> Result<bool, DurableError> {
    match layout(path)? {
        Layout::Empty => return Ok(false),
        Layout::Pi(_) => {}
        // Opening it brings it to the current form.
        Layout::Legacy => return Ok(true),
    }
    let conn = open_read_only(path)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(map_sqlite_err)?;
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM submissions
                       WHERE json_extract(record, '$.status') IN ('placed', 'queued'))",
        [],
        |row| row.get(0),
    )
    .map_err(map_sqlite_err)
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
