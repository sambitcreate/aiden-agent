//! Opening a session file for reading and writing.

use std::path::Path;

use rusqlite::{Connection, OpenFlags, params};
use serde_json::Value;

use super::commit::{Commit, Scope, ensure_root};
use super::docs::known_version;
use super::schema::{CURRENT_SCHEMA, Layout, can_upgrade, create_schema, layout, open_read_only};
use super::{
    AGENT_DOC, COMPACTION_TASK, GENERATION_TASK, INBOX_DOC, LIVE_DOC, PROVIDER_DOC, ROOT, TOOL_TASK, USAGE_DOC, docs,
    legacy, runs, unreadable,
};
use crate::bot_execution::BOT_EXECUTION_DOC_KIND;
use crate::bot_resume_operations::{BOT_COST_RECEIPT_SCOPE_DOC_KIND, BOT_RESUME_OPERATIONS_DOC_KIND};
use crate::durable_harness::{DurableError, SYSTEM_ENTRY_KIND, map_sqlite_err};

/// The documents this app writes to.
const WRITTEN_DOCS: [&str; 8] = [
    LIVE_DOC,
    INBOX_DOC,
    USAGE_DOC,
    PROVIDER_DOC,
    AGENT_DOC,
    BOT_EXECUTION_DOC_KIND,
    BOT_COST_RECEIPT_SCOPE_DOC_KIND,
    BOT_RESUME_OPERATIONS_DOC_KIND,
];
/// The task kinds a Bot's turn is made of, with the newest version of each this app can take over.
const KNOWN_TASKS: [(&str, i64); 3] = [(GENERATION_TASK, 3), (TOOL_TASK, 5), (COMPACTION_TASK, 1)];

/// Bound Bot SQLite growth (~1 GiB at the default 4 KiB page size).
pub const BOT_SQLITE_MAX_PAGE_COUNT: u32 = 262_144;
const SQLITE_OVER_LIMIT_HEADROOM_DIVISOR: u64 = 16;
const SQLITE_OVER_LIMIT_MIN_HEADROOM_PAGES: u64 = 256;

/// Keep an existing database that is already at or above the configured cap writable by granting
/// bounded headroom above its current page count until it can be reclaimed or deleted.
pub(crate) fn resolve_sqlite_max_page_count(conn: &Connection, configured: u32) -> u64 {
    let target = u64::from(configured.max(1));
    let page_count = conn.query_row("PRAGMA page_count", [], |row| row.get::<_, i64>(0)).unwrap_or(0).max(0) as u64;
    if page_count == 0 || page_count < target {
        return target;
    }
    let headroom = target.div_ceil(SQLITE_OVER_LIMIT_HEADROOM_DIVISOR).max(SQLITE_OVER_LIMIT_MIN_HEADROOM_PAGES);
    page_count.saturating_add(headroom)
}

/// Open the session at `path`, creating it when there is none. A file this app could misread is
/// refused before anything is written, so the app that wrote it can still open it.
pub(crate) fn open_session(path: &Path) -> Result<Connection, DurableError> {
    open_session_with_max_pages(path, BOT_SQLITE_MAX_PAGE_COUNT)
}

/// [`open_session`] with an explicit `PRAGMA max_page_count` ceiling.
pub(crate) fn open_session_with_max_pages(path: &Path, max_page_count: u32) -> Result<Connection, DurableError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| DurableError::Storage(error.to_string()))?;
    }
    match layout(path)? {
        Layout::Empty => {}
        Layout::Pi(schema) => check_versions(path, schema)?,
        Layout::Legacy => legacy::import(path)?,
    }
    let conn = Connection::open(path).map_err(map_sqlite_err)?;
    prepare_with_max_pages(&conn, Some(max_page_count))?;
    runs::recover(&conn)?;
    Ok(conn)
}

/// Settings, tables and the Bot's conversation.
pub(crate) fn prepare(conn: &Connection) -> Result<(), DurableError> {
    prepare_with_max_pages(conn, None)
}

fn prepare_with_max_pages(conn: &Connection, max_page_count: Option<u32>) -> Result<(), DurableError> {
    conn.execute_batch("PRAGMA trusted_schema = OFF;").map_err(map_sqlite_err)?;
    aiden_fs::sqlite::apply_sqlite_memory_caps(conn).map_err(map_sqlite_err)?;
    if let Some(configured) = max_page_count {
        let effective = resolve_sqlite_max_page_count(conn, configured);
        conn.execute_batch(&format!("PRAGMA max_page_count = {effective};")).map_err(map_sqlite_err)?;
    }
    conn.execute_batch(
        "PRAGMA busy_timeout = 5000;
         PRAGMA auto_vacuum = INCREMENTAL;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;",
    )
    .map_err(map_sqlite_err)?;
    create_schema(conn)?;
    ensure_root(conn)
}

/// Refuse a session a newer app wrote, whatever its tables look like.
fn check_versions(path: &Path, schema: i64) -> Result<(), DurableError> {
    let conn = open_read_only(path)?;
    // Before schema 3, indexed strings are JSON literals.
    let indexed = |text: &str| if schema < CURRENT_SCHEMA { format!("\"{text}\"") } else { text.to_owned() };
    for kind in WRITTEN_DOCS {
        let newest: Option<i64> = conn
            .query_row(
                "SELECT max(version) FROM document_revisions WHERE document_id IN
                     (SELECT id FROM documents WHERE kind = ?1 AND retired_at IS NULL)",
                params![indexed(kind)],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if newest.is_some_and(|version| version > known_version(kind)) {
            return Err(DurableError::ForeignSession);
        }
    }
    let mut statement = conn
        .prepare(
            "SELECT json_extract(record, '$.kind'), json_extract(record, '$.version'), conversation_id
             FROM tasks WHERE status != 'terminal'",
        )
        .map_err(map_sqlite_err)?;
    let open: Vec<(String, i64, i64)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .and_then(Iterator::collect::<rusqlite::Result<_>>)
        .map_err(map_sqlite_err)?;
    let known = |kind: &str, version: i64| KNOWN_TASKS.iter().any(|(name, newest)| *name == kind && version <= *newest);
    if open.iter().any(|(kind, version, conversation)| *conversation != ROOT || !known(kind, *version)) {
        return Err(DurableError::ForeignSession);
    }
    // An entry that changes what was said: read without it, the conversation would say something else.
    // After a summary Pi's new system prompt leaves out the ones the summary kept, which this app does too.
    let edited: bool = conn
        .query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM entries, json_each(entries.record, '$.edits') AS edit
                 LEFT JOIN entries AS target ON target.id = json_extract(edit.value, '$.target')
                 WHERE json_extract(edit.value, '$.action') IS NOT 'omit' OR entries.head IS NOT NULL
                 OR json_extract(entries.record, '$.kind') IS NOT ?1 OR json_extract(target.record, '$.kind') IS NOT ?1
             )",
            params![SYSTEM_ENTRY_KIND],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    if edited {
        return Err(DurableError::ForeignSession);
    }
    // The documents a turn is read from must hold together before anything is built on them.
    let (scope, owner) = Scope::Conversation(ROOT).columns();
    let mut statement = conn
        .prepare(
            "SELECT id FROM documents WHERE kind = ?1 AND scope_kind = ?2 AND owner_id = ?3 AND retired_at IS NULL",
        )
        .map_err(map_sqlite_err)?;
    for kind in [LIVE_DOC, INBOX_DOC] {
        let ids: Vec<i64> = statement
            .query_map(params![indexed(kind), scope, owner], |row| row.get(0))
            .and_then(Iterator::collect::<rusqlite::Result<_>>)
            .map_err(map_sqlite_err)?;
        for id in ids {
            if !docs::value_of(&conn, id, kind)?.0.is_object() {
                return Err(unreadable(kind));
            }
        }
    }
    if schema < CURRENT_SCHEMA && !can_upgrade(&conn)? {
        return Err(unreadable("one of its names cannot be kept"));
    }
    Ok(())
}

/// Save (or drop) the answer a Bot is streaming, through a connection of its own.
pub(crate) fn save_partial_at(path: &Path, message: Option<&Value>) -> Result<(), DurableError> {
    match layout(path)? {
        Layout::Pi(CURRENT_SCHEMA) => check_versions(path, CURRENT_SCHEMA)?,
        _ => return Err(unreadable("it has not been opened")),
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(map_sqlite_err)?;
    conn.busy_timeout(std::time::Duration::from_millis(5_000)).map_err(map_sqlite_err)?;
    let mut commit = Commit::begin(&conn)?;
    commit.save_partial(ROOT, message)?;
    commit.finish()
}
