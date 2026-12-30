//! Ports `main/services/pi-runtime-effect-store.ts` (its SQLite half).
//!
//! The effect journal's database, `pi-runtime-effects-v1.sqlite`, shared with the Electron app.
//!
//! Opening refuses what it cannot trust and leaves it as it was: a newer schema, tables without a
//! version, a damaged database, a symlink or a second hard link. The schema version is read before
//! any PRAGMA that writes. The rows of an older `pi-runtime-effects.json` are staged in a private
//! database that is then linked into place, so no crash can leave an empty journal beside
//! unimported history. Rows are overwritten when deleted (`secure_delete`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_core::{IdSource as _, RandomIds};
use aiden_fs::private_sqlite::{private_file_identity, sidecars};
use aiden_fs::sqlite::{
    apply_sqlite_memory_caps, enter_wal, initialize_sqlite_reclamation, reclaim_sqlite_pages, sqlite_schema_state,
    wait_for_sqlite_locks,
};
use aiden_fs::{PrivateSqliteFile, StoreError, decode_utf8, read_regular_file, sync_directory};
use rusqlite::{Connection, ErrorCode, OpenFlags, Row, Transaction, TransactionBehavior, params};

use super::{
    Effect, EffectDatabase, EffectError, EffectState, Lane, MAX_STORE_BYTES, Operation, OperationState, Replay,
    STARTUP_CANCELLED_LABEL, STARTUP_INTERRUPTED_LABEL, STARTUP_UNKNOWN_LABEL, parse_database, snapshot_arguments,
    terminal_digest,
};

/// `DEFAULT_SQLITE_FILENAME`.
pub const EFFECTS_DB_FILE: &str = "pi-runtime-effects-v1.sqlite";
/// `DEFAULT_LEGACY_FILENAME`.
pub const LEGACY_EFFECTS_FILE: &str = "pi-runtime-effects.json";

const UNREADABLE: &str = "Pi runtime effect storage is unreadable and was preserved.";
const UNSUPPORTED: &str = "Pi runtime effect storage has an unsupported shape and was preserved.";
const CHANGED: &str = "Pi runtime effect storage changed while open and was preserved.";
/// `MIGRATION_TEMP_STALE_MS`.
const STAGING_STALE: Duration = Duration::from_secs(5 * 60);

/// `SCHEMA_SQL`.
const SCHEMA_SQL: &str = "
  CREATE TABLE metadata (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    revision INTEGER NOT NULL CHECK (revision >= 0)
  );
  CREATE TABLE operations (
    operation_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    chat_id TEXT NOT NULL,
    lane TEXT NOT NULL CHECK (lane IN ('foreground', 'child')),
    contribution_revision INTEGER NOT NULL CHECK (contribution_revision >= 0),
    state TEXT NOT NULL CHECK (state IN ('running', 'completed', 'app_cancelled', 'provider_failed', 'host_failed', 'interrupted')),
    started_at REAL NOT NULL CHECK (started_at >= 0),
    updated_at REAL NOT NULL CHECK (updated_at >= started_at)
  );
  CREATE INDEX operations_by_chat ON operations(chat_id);
  CREATE INDEX operations_by_updated_at ON operations(updated_at, operation_id);
  CREATE INDEX operations_running ON operations(state) WHERE state = 'running';
  CREATE TABLE effects (
    effect_id TEXT PRIMARY KEY,
    operation_id TEXT NOT NULL REFERENCES operations(operation_id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    chat_id TEXT NOT NULL,
    lane TEXT NOT NULL CHECK (lane IN ('foreground', 'child')),
    turn_id TEXT NOT NULL,
    tool_call_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    replay TEXT NOT NULL CHECK (replay IN ('safe', 'never')),
    state TEXT NOT NULL CHECK (state IN ('prepared', 'dispatch_started', 'completed', 'remote_error', 'cancelled_before_dispatch', 'unknown', 'interrupted')),
    argument_digest TEXT NOT NULL,
    arguments_json TEXT,
    prepared_at REAL NOT NULL CHECK (prepared_at >= 0),
    updated_at REAL NOT NULL CHECK (updated_at >= prepared_at),
    terminal_digest TEXT,
    recovery_recorded_at REAL CHECK (recovery_recorded_at IS NULL OR recovery_recorded_at >= updated_at),
    UNIQUE (operation_id, turn_id, tool_call_id),
    CHECK ((replay = 'never' AND arguments_json IS NULL) OR (replay = 'safe' AND arguments_json IS NOT NULL)),
    CHECK (
      (state IN ('prepared', 'dispatch_started') AND terminal_digest IS NULL) OR
      (state NOT IN ('prepared', 'dispatch_started') AND terminal_digest IS NOT NULL)
    )
  );
  CREATE INDEX effects_by_chat ON effects(chat_id);
  CREATE INDEX effects_by_operation ON effects(operation_id);
  CREATE INDEX effects_unrecorded_by_operation
    ON effects(operation_id)
    WHERE state <> 'cancelled_before_dispatch' AND recovery_recorded_at IS NULL;
  CREATE INDEX effects_active_state
    ON effects(state)
    WHERE state IN ('prepared', 'dispatch_started');
  PRAGMA user_version = 1;
";

/// Runs just before a write commits, over the rows it would commit; an error rolls it back.
pub type CommitHook = Arc<dyn Fn(&Connection) -> Result<(), EffectError> + Send + Sync>;

impl From<rusqlite::Error> for EffectError {
    fn from(error: rusqlite::Error) -> Self {
        let name = match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => return Self::Quarantined(UNREADABLE),
            Some(ErrorCode::DatabaseBusy) => "SQLITE_BUSY",
            Some(ErrorCode::ReadOnly) => "SQLITE_READONLY",
            Some(ErrorCode::SystemIoFailure) => "SQLITE_IOERR",
            Some(ErrorCode::DiskFull) => "SQLITE_FULL",
            Some(ErrorCode::CannotOpen) => "SQLITE_CANTOPEN",
            _ => return Self::Store(error.to_string()),
        };
        let code = error.sqlite_error().map_or(0, |sqlite| sqlite.extended_code & 0xff);
        unavailable(&format!("{name}, SQLite code {code}"), &error)
    }
}

fn unavailable(name: &str, detail: &dyn std::fmt::Display) -> EffectError {
    EffectError::Unavailable(format!("Pi runtime effect storage is unavailable ({name}): {detail}"))
}

/// A file or folder that could not be claimed: one that is not ours is preserved, one that is only
/// out of reach may be tried again.
fn storage_error(error: StoreError) -> EffectError {
    match error.code() {
        Some("ELOOP") => EffectError::Quarantined(UNREADABLE),
        Some(code @ ("EACCES" | "EPERM" | "EROFS" | "ENOSPC")) => unavailable(code, &error),
        _ if matches!(error, StoreError::UnsafeStorage(_)) => EffectError::Quarantined(UNREADABLE),
        _ => EffectError::Store(error.to_string()),
    }
}

fn io_error(error: &io::Error, syscall: &str, path: &Path) -> EffectError {
    storage_error(StoreError::io(error, syscall, path))
}

/// The open journal of one profile.
pub(super) struct Journal {
    connection: Connection,
    file: PrivateSqliteFile,
}

impl Journal {
    /// `initializeOnce()`: open `root`'s journal, take over older rows, and settle what a crash
    /// left running. `interim` is the JSON journal earlier Rust builds kept under `rust-runs/`.
    pub(super) fn open(
        root: &Path,
        interim: Option<&Path>,
        restart_at: f64,
        before_commit: Option<&CommitHook>,
    ) -> Result<Self, EffectError> {
        fs::create_dir_all(root).map_err(|error| io_error(&error, "mkdir", root))?;
        // The profile folder may be the person's own symlink; the database never is.
        let root = &fs::canonicalize(root).map_err(|error| io_error(&error, "realpath", root))?;
        let database = root.join(EFFECTS_DB_FILE);
        let legacy = root.join(LEGACY_EFFECTS_FILE);
        sweep_stale_staging(root);

        let legacy_exists = is_present(&legacy)?;
        if legacy_exists {
            private_file_identity(&legacy).map_err(|error| legacy_error(error.is_not_found()))?;
        }
        if !is_present(&database)? {
            remove_quietly(&with_suffix(&database, "-journal"));
            sidecars(&database).iter().for_each(|sidecar| remove_quietly(sidecar));
            if legacy_exists {
                stage_legacy(root, &database, &read_legacy(&legacy)?)?;
            }
        }
        // Beside an existing database the profile's JSON has no authority: a downgraded build wrote
        // it. The interim one is this app's own evidence, so its rows are always taken over.
        let interim = match interim {
            Some(path) if is_present(path)? => Some((path, read_legacy(path)?)),
            _ => None,
        };

        let file = PrivateSqliteFile::claim(root, EFFECTS_DB_FILE).map_err(storage_error)?;
        let mut connection = open_connection(file.path())?;
        prepare_schema(&mut connection)?;
        file.check().map_err(|_| EffectError::Quarantined(UNREADABLE))?;

        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut changed = match &interim {
            Some((_, rows)) => insert_missing(&transaction, rows)?,
            None => 0,
        };
        changed += recover(&transaction, restart_at)?;
        if changed > 0 {
            bump_revision(&transaction)?;
            if let Some(hook) = before_commit {
                hook(&transaction)?;
            }
        }
        transaction.commit()?;
        let journal = Self { connection, file };
        journal.checkpoint_and_reclaim();

        // The rows are durable, so the JSON copies go. A damaged one never reaches this point.
        for path in legacy_exists.then_some(legacy.as_path()).into_iter().chain(interim.map(|(path, _)| path)) {
            match fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(io_error(&error, "unlink", path));
                }
                _ => {}
            }
            if let Some(folder) = path.parent() {
                sync_directory(folder).map_err(|error| io_error(&error, "fsync", folder))?;
            }
        }
        Ok(journal)
    }

    /// Reads need no transaction.
    pub(super) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// `transaction(body)`: one durable write over a file proven to be the claimed one.
    pub(super) fn transaction<T>(
        &mut self,
        before_commit: Option<&CommitHook>,
        body: impl FnOnce(&Transaction<'_>) -> Result<T, EffectError>,
    ) -> Result<T, EffectError> {
        let changed = |_| EffectError::Quarantined(CHANGED);
        self.file.check().map_err(changed)?;
        let transaction = self.connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = body(&transaction)?;
        self.file.check().map_err(changed)?;
        if let Some(hook) = before_commit {
            hook(&transaction)?;
        }
        transaction.commit()?;
        Ok(result)
    }

    /// `checkpointAndReclaim(db)`: deleted rows leave the write-ahead log too. Housekeeping never
    /// fails a committed write.
    pub(super) fn checkpoint_and_reclaim(&self) {
        drop(self.connection.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"));
        reclaim_sqlite_pages(&self.connection);
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        self.checkpoint_and_reclaim();
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Whether anything is at `path`, a dangling symlink included.
fn is_present(path: &Path) -> Result<bool, EffectError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(EffectError::Quarantined(UNREADABLE)),
    }
}

fn remove_quietly(path: &Path) {
    drop(fs::remove_file(path));
}

fn staging_prefix() -> String {
    format!(".{EFFECTS_DB_FILE}.migrating-")
}

/// `sweepStaleMigrationFiles`: staging files a crash left behind.
fn sweep_stale_staging(root: &Path) {
    let prefix = staging_prefix();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with(&prefix) {
            continue;
        }
        let stale = entry.metadata().is_ok_and(|info| {
            !info.is_dir()
                && info.modified().ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age >= STAGING_STALE)
        });
        if stale {
            remove_quietly(&entry.path());
        }
    }
}

/// Another store starting beside this one may have just taken the file over; anything else about it
/// is preserved.
fn legacy_error(gone: bool) -> EffectError {
    if gone {
        EffectError::Store("Pi runtime effect storage was moved by another start.".to_owned())
    } else {
        EffectError::Quarantined(UNREADABLE)
    }
}

/// `readLegacyDatabase`: the exact JSON shape or nothing.
fn read_legacy(path: &Path) -> Result<EffectDatabase, EffectError> {
    let unreadable = || EffectError::Quarantined(UNREADABLE);
    let identity = private_file_identity(path).map_err(|error| legacy_error(error.is_not_found()))?;
    let bytes = read_regular_file(path, Some(MAX_STORE_BYTES), Some(identity))
        .map_err(|error| legacy_error(error.is_not_found()))?;
    let text = decode_utf8(&bytes).map_err(|_| unreadable())?;
    let value = aiden_json::parse(text).map_err(|_| unreadable())?;
    parse_database(&value).ok_or(EffectError::Quarantined(UNSUPPORTED))
}

/// `stageLegacyDatabase`: build the whole database aside, then link it into place unless another
/// writer got there first.
fn stage_legacy(root: &Path, database: &Path, legacy: &EffectDatabase) -> Result<(), EffectError> {
    let staged = root.join(format!("{}{}", staging_prefix(), RandomIds.uuid()));
    let published = build_staged(&staged, legacy).and_then(|()| match fs::hard_link(&staged, database) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(io_error(&error, "link", database)),
        _ => Ok(()),
    });
    remove_quietly(&staged);
    remove_quietly(&with_suffix(&staged, "-journal"));
    published?;
    sync_directory(root).map_err(|error| io_error(&error, "fsync", root))
}

fn build_staged(staged: &Path, legacy: &EffectDatabase) -> Result<(), EffectError> {
    drop(aiden_fs::create_no_follow(staged, 0o600).map_err(|error| io_error(&error, "open", staged))?);
    let mut connection = open_connection(staged)?;
    initialize_sqlite_reclamation(&connection)?;
    connection.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;",
    )?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute_batch(SCHEMA_SQL)?;
    let revision = i64::try_from(legacy.revision).map_err(|_| EffectError::Quarantined(UNSUPPORTED))?;
    transaction.execute("INSERT INTO metadata (id, revision) VALUES (1, ?)", [revision])?;
    insert_missing(&transaction, legacy)?;
    transaction.commit()?;
    connection.close().map_err(|(_, error)| error.into())
}

fn open_connection(path: &Path) -> Result<Connection, EffectError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let connection = Connection::open_with_flags(path, flags)?;
    wait_for_sqlite_locks(&connection)?;
    Ok(connection)
}

fn prepare_schema(connection: &mut Connection) -> Result<(), EffectError> {
    // Read before any PRAGMA that writes, so a newer app's database stays byte for byte as it is.
    let (version, has_tables) = sqlite_schema_state(connection)?;
    if !matches!(version, 0 | 1) || (version == 0 && has_tables) {
        return Err(EffectError::Quarantined(UNSUPPORTED));
    }
    initialize_sqlite_reclamation(connection)?;
    enter_wal(connection)?;
    connection.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON; PRAGMA synchronous=FULL; PRAGMA wal_autocheckpoint=256;",
    )?;
    apply_sqlite_memory_caps(connection)?;
    if version == 0 {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Another connection may have created it since the check above.
        if sqlite_schema_state(&transaction)?.0 == 0 {
            transaction.execute_batch(SCHEMA_SQL)?;
            transaction.execute("INSERT INTO metadata (id, revision) VALUES (1, 0)", [])?;
        }
        transaction.commit()?;
    }
    let tables = count(
        connection,
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('metadata', 'operations', 'effects')",
    )?;
    let revision = |connection: &Connection| {
        connection.query_row("SELECT revision FROM metadata WHERE id = 1", [], |row| row.get::<_, i64>(0))
    };
    if tables != 3 || !revision(connection).is_ok_and(|revision| (0..=9_007_199_254_740_991).contains(&revision)) {
        return Err(EffectError::Quarantined(UNSUPPORTED));
    }
    Ok(())
}

/// The startup sweep: a prepared call never ran, a started one may have.
fn recover(transaction: &Transaction<'_>, restart_at: f64) -> Result<usize, EffectError> {
    let mut changed = 0;
    for (state, label, which) in [
        (EffectState::CancelledBeforeDispatch, STARTUP_CANCELLED_LABEL, "state = 'prepared'"),
        (EffectState::Unknown, STARTUP_UNKNOWN_LABEL, "state = 'dispatch_started' AND replay = 'never'"),
        (EffectState::Interrupted, STARTUP_INTERRUPTED_LABEL, "state = 'dispatch_started' AND replay = 'safe'"),
    ] {
        changed += transaction.execute(
            &format!(
                "UPDATE effects
                 SET state = ?1,
                     updated_at = MAX(updated_at, ?2),
                     terminal_digest = ?3,
                     recovery_recorded_at = CASE
                       WHEN recovery_recorded_at IS NULL THEN NULL
                       ELSE MAX(recovery_recorded_at, MAX(updated_at, ?2))
                     END
                 WHERE {which}"
            ),
            params![state.as_str(), restart_at, terminal_digest(label)],
        )?;
    }
    changed += transaction.execute(
        "UPDATE operations SET state = 'interrupted', updated_at = MAX(updated_at, ?) WHERE state = 'running'",
        [restart_at],
    )?;
    Ok(changed)
}

/// Insert the operations the journal does not know yet, each with its effects.
fn insert_missing(transaction: &Transaction<'_>, rows: &EffectDatabase) -> Result<usize, EffectError> {
    let mut inserted = 0;
    for operation in &rows.operations {
        if exists(transaction, "SELECT 1 FROM operations WHERE operation_id = ?", [&operation.operation_id])? {
            continue;
        }
        insert_operation(transaction, operation)?;
        inserted += 1;
        for effect in rows.effects.iter().filter(|effect| effect.operation_id == operation.operation_id) {
            insert_effect(transaction, effect)?;
        }
    }
    Ok(inserted)
}

pub(super) fn insert_operation(connection: &Connection, operation: &Operation) -> Result<(), EffectError> {
    let revision = i64::try_from(operation.contribution_revision).map_err(|_| EffectError::Quarantined(UNSUPPORTED))?;
    connection.execute(
        "INSERT INTO operations (
           operation_id, run_id, session_id, chat_id, lane, contribution_revision, state, started_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            operation.operation_id,
            operation.run_id,
            operation.session_id,
            operation.chat_id,
            operation.lane.as_str(),
            revision,
            operation.state.as_str(),
            operation.started_at,
            operation.updated_at,
        ],
    )?;
    Ok(())
}

pub(super) fn insert_effect(connection: &Connection, effect: &Effect) -> Result<(), EffectError> {
    connection.execute(
        "INSERT INTO effects (
           effect_id, operation_id, run_id, session_id, chat_id, lane, turn_id, tool_call_id,
           tool_name, replay, state, argument_digest, arguments_json, prepared_at, updated_at,
           terminal_digest, recovery_recorded_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            effect.effect_id,
            effect.operation_id,
            effect.run_id,
            effect.session_id,
            effect.chat_id,
            effect.lane.as_str(),
            effect.turn_id,
            effect.tool_call_id,
            effect.tool_name,
            effect.replay.as_str(),
            effect.state.as_str(),
            effect.argument_digest,
            effect.arguments.as_ref().map(aiden_json::to_string),
            effect.prepared_at,
            effect.updated_at,
            effect.terminal_digest,
            effect.recovery_recorded_at,
        ],
    )?;
    Ok(())
}

pub(super) fn bump_revision(connection: &Connection) -> Result<(), EffectError> {
    connection.execute("UPDATE metadata SET revision = revision + 1 WHERE id = 1", [])?;
    Ok(())
}

/// `SELECT COUNT(*)`-shaped queries.
pub(super) fn count(connection: &Connection, sql: &str) -> Result<i64, EffectError> {
    Ok(connection.query_row(sql, [], |row| row.get(0))?)
}

/// Bytes in use, free pages excluded (`liveDatabaseBytes`).
pub(super) fn live_bytes(connection: &Connection) -> Result<i64, EffectError> {
    count(
        connection,
        "SELECT ((SELECT page_count FROM pragma_page_count) - (SELECT freelist_count FROM pragma_freelist_count))
           * (SELECT page_size FROM pragma_page_size)",
    )
}

pub(super) fn exists(
    connection: &Connection,
    sql: &str,
    parameters: impl rusqlite::Params,
) -> Result<bool, EffectError> {
    Ok(connection.prepare(sql)?.exists(parameters)?)
}

/// Every row of `sql`, read by [`operation_row`], [`effect_row`] or [`text_row`].
pub(super) fn rows<T>(
    connection: &Connection,
    sql: &str,
    parameters: impl rusqlite::Params,
    read: impl Fn(&Row<'_>) -> Result<T, EffectError>,
) -> Result<Vec<T>, EffectError> {
    let mut statement = connection.prepare(sql)?;
    let mut rows = statement.query(parameters)?;
    let mut all = Vec::new();
    while let Some(row) = rows.next()? {
        all.push(read(row)?);
    }
    Ok(all)
}

/// The first column as text.
pub(super) fn text_row(row: &Row<'_>) -> Result<String, EffectError> {
    Ok(row.get(0)?)
}

/// `rowToOperation`.
pub(super) fn operation_row(row: &Row<'_>) -> Result<Operation, EffectError> {
    let revision: i64 = row.get("contribution_revision")?;
    Ok(Operation {
        version: 1,
        operation_id: row.get("operation_id")?,
        run_id: row.get("run_id")?,
        session_id: row.get("session_id")?,
        chat_id: row.get("chat_id")?,
        lane: word(row, "lane", Lane::from_word)?,
        contribution_revision: u64::try_from(revision).map_err(|_| EffectError::Quarantined(UNREADABLE))?,
        state: word(row, "state", OperationState::from_word)?,
        started_at: row.get("started_at")?,
        updated_at: row.get("updated_at")?,
    })
}

/// `rowToEffect`: kept arguments that no longer match their digest are never trusted.
pub(super) fn effect_row(row: &Row<'_>) -> Result<Effect, EffectError> {
    let replay = word(row, "replay", Replay::from_word)?;
    let argument_digest: String = row.get("argument_digest")?;
    let stored: Option<String> = row.get("arguments_json")?;
    let arguments = match (replay, stored) {
        (Replay::Never, None) => None,
        (Replay::Safe, Some(text)) => {
            let snapshot = aiden_json::parse(&text).ok().and_then(|value| snapshot_arguments(&value).ok());
            let kept = snapshot.filter(|(_, _, digest)| *digest == argument_digest);
            Some(kept.ok_or(EffectError::Quarantined(UNREADABLE))?.0)
        }
        _ => return Err(EffectError::Quarantined(UNREADABLE)),
    };
    Ok(Effect {
        version: 1,
        effect_id: row.get("effect_id")?,
        operation_id: row.get("operation_id")?,
        run_id: row.get("run_id")?,
        session_id: row.get("session_id")?,
        chat_id: row.get("chat_id")?,
        lane: word(row, "lane", Lane::from_word)?,
        turn_id: row.get("turn_id")?,
        tool_call_id: row.get("tool_call_id")?,
        tool_name: row.get("tool_name")?,
        replay,
        state: word(row, "state", EffectState::from_word)?,
        argument_digest,
        arguments,
        prepared_at: row.get("prepared_at")?,
        updated_at: row.get("updated_at")?,
        terminal_digest: row.get("terminal_digest")?,
        recovery_recorded_at: row.get("recovery_recorded_at")?,
    })
}

fn word<T>(row: &Row<'_>, column: &str, parse: fn(&str) -> Option<T>) -> Result<T, EffectError> {
    let text: String = row.get(column)?;
    parse(&text).ok_or(EffectError::Quarantined(UNREADABLE))
}
