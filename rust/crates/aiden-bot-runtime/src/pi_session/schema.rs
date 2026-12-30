//! Pi Durable's SQLite schema: created, brought up to date and recognised exactly as Pi does it
//! (`createSqliteMigrations` in pi-durable 1.10.0), so either app can be the one that opens a file first.

use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension as _, Transaction, TransactionBehavior, params};

use super::unreadable;
use crate::durable_harness::{DurableError, map_sqlite_err};

/// The schema this app writes. A newer one is another app's to open.
pub(super) const CURRENT_SCHEMA: i64 = 3;

const VERSION_TABLE: &str = "CREATE TABLE durable_schema (
			singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
			version INTEGER NOT NULL CHECK (version >= 0)
		) STRICT";

const INITIAL_SCHEMA: &str = "
CREATE TABLE durable_metadata (
			singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
			next_id TEXT NOT NULL,
			next_seq INTEGER NOT NULL
		) STRICT;
INSERT INTO durable_metadata (singleton, next_id, next_seq) VALUES (1, '2', 1);
CREATE TABLE record_ids (
			id INTEGER PRIMARY KEY,
			record_type TEXT NOT NULL CHECK (record_type IN ('conversation', 'entry', 'task', 'submission', 'document'))
		) STRICT;
CREATE TABLE conversations (
			id INTEGER PRIMARY KEY,
			owner_conversation_id INTEGER,
			owner_task_id INTEGER,
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
CREATE INDEX conversations_by_owner_conversation ON conversations (owner_conversation_id, id);
CREATE INDEX conversations_by_owner_task ON conversations (owner_task_id, id);
CREATE TABLE entries (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			head INTEGER,
			commit_seq INTEGER NOT NULL,
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
CREATE INDEX entries_by_conversation ON entries (conversation_id, id DESC);
CREATE INDEX entry_heads_by_conversation ON entries (conversation_id, id DESC) WHERE head IS NOT NULL;
CREATE TABLE tasks (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			kind TEXT NOT NULL,
			status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'waiting', 'completing', 'terminal')),
			abort_requested INTEGER NOT NULL CHECK (abort_requested IN (0, 1)),
			background INTEGER NOT NULL CHECK (background IN (0, 1)),
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
CREATE INDEX tasks_by_status ON tasks (status, id);
CREATE INDEX tasks_by_conversation ON tasks (conversation_id, id);
CREATE INDEX tasks_by_kind ON tasks (kind, id);
CREATE INDEX tasks_by_abort_requested ON tasks (abort_requested, id);
CREATE INDEX tasks_by_background ON tasks (background, id);
CREATE TABLE submissions (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			request_id TEXT,
			status TEXT NOT NULL CHECK (status IN ('queued', 'placed', 'done', 'unanswered')),
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
CREATE INDEX submissions_by_request ON submissions (conversation_id, request_id);
CREATE INDEX submissions_by_conversation ON submissions (conversation_id, id);
CREATE INDEX submissions_by_status ON submissions (status, id);
CREATE TABLE documents (
			id INTEGER PRIMARY KEY,
			kind TEXT NOT NULL,
			family INTEGER NOT NULL CHECK (family IN (0, 1)),
			key_value TEXT NOT NULL,
			scope_kind TEXT NOT NULL CHECK (scope_kind IN ('session', 'conversation', 'task')),
			owner_id INTEGER NOT NULL,
			created_at INTEGER NOT NULL,
			retired_at INTEGER,
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
CREATE INDEX documents_by_address
			ON documents (kind, scope_kind, owner_id, family, key_value, created_at DESC, retired_at);
CREATE INDEX documents_by_scope ON documents (scope_kind, owner_id, id);
CREATE INDEX documents_by_scope_kind ON documents (scope_kind, owner_id, kind, id);
CREATE TABLE document_revisions (
			document_id INTEGER NOT NULL,
			seq INTEGER NOT NULL,
			kind TEXT NOT NULL CHECK (kind IN ('base', 'delta')),
			version INTEGER NOT NULL,
			content TEXT NOT NULL CHECK (json_valid(content)),
			PRIMARY KEY (document_id, seq)
		) STRICT;
CREATE INDEX document_revisions_by_kind ON document_revisions (document_id, kind, seq DESC);";

/// Version 2 adds the `sleeping` task status, which a CHECK constraint cannot take in place.
const SLEEPING_STATUS: &str = "
CREATE TABLE tasks_v2 (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			kind TEXT NOT NULL,
			status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'waiting', 'sleeping', 'completing', 'terminal')),
			abort_requested INTEGER NOT NULL CHECK (abort_requested IN (0, 1)),
			background INTEGER NOT NULL CHECK (background IN (0, 1)),
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
INSERT INTO tasks_v2 (id, conversation_id, kind, status, abort_requested, background, record)
			SELECT id, conversation_id, kind, status, abort_requested, background, record FROM tasks;
DROP TABLE tasks;
ALTER TABLE tasks_v2 RENAME TO tasks;
CREATE INDEX tasks_by_status ON tasks (status, id);
CREATE INDEX tasks_by_conversation ON tasks (conversation_id, id);
CREATE INDEX tasks_by_kind ON tasks (kind, id);
CREATE INDEX tasks_by_abort_requested ON tasks (abort_requested, id);
CREATE INDEX tasks_by_background ON tasks (background, id);";

/// How many indexed strings hold a lone surrogate or a NUL, which plain text cannot keep.
macro_rules! unkept_strings {
    () => {
        r#"SELECT
			(SELECT count(*) FROM tasks WHERE (replace(kind, '\\', '') GLOB '*\ud[89a-f]*' OR replace(kind, '\\', '') GLOB '*\u0000*'))
			+ (SELECT count(*) FROM submissions WHERE request_id IS NOT NULL AND (replace(request_id, '\\', '') GLOB '*\ud[89a-f]*' OR replace(request_id, '\\', '') GLOB '*\u0000*'))
			+ (SELECT count(*) FROM documents WHERE (replace(kind, '\\', '') GLOB '*\ud[89a-f]*' OR replace(kind, '\\', '') GLOB '*\u0000*') OR (replace(key_value, '\\', '') GLOB '*\ud[89a-f]*' OR replace(key_value, '\\', '') GLOB '*\u0000*'))"#
    };
}

/// Version 3 keeps indexed strings as plain text instead of JSON literals, and refuses the change when
/// one of them cannot be.
const PLAIN_STRINGS: &str = concat!(
    r#"
CREATE TABLE durable_schema_v3_check (refused INTEGER
			CONSTRAINT "an indexed string holds a lone surrogate or NUL, which plain text cannot keep" CHECK (refused = 0));
INSERT INTO durable_schema_v3_check "#,
    unkept_strings!(),
    r#";
DROP TABLE durable_schema_v3_check;
UPDATE tasks SET kind = json_extract(kind, '$');
UPDATE submissions SET request_id = json_extract(request_id, '$') WHERE request_id IS NOT NULL;
UPDATE documents SET kind = json_extract(kind, '$'), key_value = json_extract(key_value, '$');"#
);

/// Whether a session of a schema before 3 can be brought up to date, asked without changing it.
pub(super) fn can_upgrade(conn: &Connection) -> Result<bool, DurableError> {
    let unkept: i64 = conn.query_row(unkept_strings!(), [], |row| row.get(0)).map_err(map_sqlite_err)?;
    Ok(unkept == 0)
}

/// What a session file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Layout {
    /// No file, or a database without tables.
    Empty,
    /// Pi Durable tables of this schema.
    Pi(i64),
    /// The tables an unreleased build of this app wrote.
    Legacy,
}

/// Recognise the file at `path` without touching it: closing a writable connection would fold its
/// write-ahead log in, and a session that is refused must stay byte for byte as it was.
pub(super) fn layout(path: &Path) -> Result<Layout, DurableError> {
    if !path.exists() {
        return Ok(Layout::Empty);
    }
    let conn = open_read_only(path)?;
    let mut statement = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .map_err(map_sqlite_err)?;
    let tables: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .and_then(Iterator::collect::<rusqlite::Result<_>>)
        .map_err(map_sqlite_err)?;
    let has = |name: &str| tables.iter().any(|table| table == name);
    if tables.is_empty() {
        return Ok(Layout::Empty);
    }
    if has("durable_schema") && has("durable_metadata") && has("record_ids") {
        let version: Option<i64> = conn
            .query_row("SELECT version FROM durable_schema", [], |row| row.get(0))
            .optional()
            .map_err(map_sqlite_err)?;
        return match version {
            Some(version) if (1..=CURRENT_SCHEMA).contains(&version) => Ok(Layout::Pi(version)),
            Some(version) if version > CURRENT_SCHEMA => Err(DurableError::ForeignSession),
            _ => Err(unreadable("its version is missing")),
        };
    }
    if has("compaction_tasks") && has("memos") && has("docs") && !has("durable_schema") {
        return Ok(Layout::Legacy);
    }
    // Pi's other SQLite layout (`chord_documents`), or something neither app is known to write.
    Err(DurableError::ForeignSession)
}

pub(super) fn open_read_only(path: &Path) -> Result<Connection, DurableError> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(map_sqlite_err)?;
    conn.execute_batch("PRAGMA trusted_schema = OFF;").map_err(map_sqlite_err)?;
    Ok(conn)
}

/// Bring `conn` to [`CURRENT_SCHEMA`] in one transaction, creating the tables when there are none.
pub(super) fn create_schema(conn: &Connection) -> Result<(), DurableError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(map_sqlite_err)?;
    let versioned: bool = tx
        .query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'durable_schema')", [], |row| row.get(0))
        .map_err(map_sqlite_err)?;
    if !versioned {
        tx.execute_batch(VERSION_TABLE).map_err(map_sqlite_err)?;
        tx.execute("INSERT INTO durable_schema (singleton, version) VALUES (1, 0)", []).map_err(map_sqlite_err)?;
    }
    let version: i64 =
        tx.query_row("SELECT version FROM durable_schema", [], |row| row.get(0)).map_err(map_sqlite_err)?;
    if version == CURRENT_SCHEMA {
        return Ok(());
    }
    for (step, statements) in [(1, INITIAL_SCHEMA), (2, SLEEPING_STATUS), (3, PLAIN_STRINGS)] {
        if step > version {
            tx.execute_batch(statements).map_err(map_sqlite_err)?;
        }
    }
    tx.execute("UPDATE durable_schema SET version = ?1", params![CURRENT_SCHEMA]).map_err(map_sqlite_err)?;
    tx.commit().map_err(map_sqlite_err)
}
