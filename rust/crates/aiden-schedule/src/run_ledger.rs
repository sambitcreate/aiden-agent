//! Ports `main/services/schedule-run-ledger.ts`.
//!
//! Scheduled run history in `schedule-runs-v1.sqlite`, shared with the Electron app.
//!
//! - Opened on first use. The old `schedule-runs.json` is imported once and kept beside it as
//!   `.migrated-v1-<time>`; one that cannot be read is kept as `.corrupt-<time>-<id>`.
//! - A database from a newer app version is never opened or moved: reading and recording runs fails.
//!   A damaged one is kept as `.corrupt-<time>-<id>` and replaced by an empty one.
//! - Each task keeps its newest 50 runs, and the whole history 5,000 rows and 16 MiB. A run whose
//!   Bot routine fire has not settled yet is never dropped.
//! - Rows keep the run's whole JSON, so fields only the other app knows survive.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{IdSource, RandomIds};
use aiden_fs::private_sqlite::sidecars;
use aiden_fs::sqlite::{
    apply_sqlite_memory_caps, enter_wal, initialize_sqlite_reclamation, reclaim_sqlite_pages, sqlite_schema_state,
};
use aiden_fs::{PrivateSqliteFile, StoreError};
use aiden_json::{Object, Value};
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, Transaction, TransactionBehavior, params};

use crate::task_file::{SCHEDULE_TASKS_FILE, SCHEDULE_TASKS_MAX_BYTES};
use crate::types::ScheduledRun;

/// `SCHEDULE_RUNS_DB_FILE`.
pub const SCHEDULE_RUNS_DB_FILE: &str = "schedule-runs-v1.sqlite";
/// `LEGACY_SCHEDULE_RUNS_JSON_FILE`.
pub const LEGACY_SCHEDULE_RUNS_JSON_FILE: &str = "schedule-runs.json";
/// `DEFAULT_RUNS_PER_TASK`.
pub const RUNS_PER_TASK: usize = 50;
const MAX_ROWS: i64 = 5_000;
const MAX_BYTES: i64 = 16 * 1024 * 1024;
const LEGACY_JSON_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// The newest version this app reads and writes. Version 2 only adds an index
/// (`sqlite-migrations/schedule-runs/0002_finished_at_index.ts`), which SQLite keeps up to date.
/// This app creates version 1 and never raises a file, so Electron 0.74 can still open it.
const NEWEST_SCHEMA_VERSION: i64 = 2;

/// Frozen migration v1 (`sqlite-migrations/schedule-runs/0001_initial.ts`).
const SCHEMA_V1: &str = "
    CREATE TABLE schedule_runs (
      task_id TEXT NOT NULL,
      run_id TEXT NOT NULL,
      started_at INTEGER NOT NULL,
      finished_at INTEGER NOT NULL,
      result TEXT NOT NULL,
      chat_id TEXT,
      payload_bytes INTEGER NOT NULL,
      payload TEXT NOT NULL,
      PRIMARY KEY (task_id, run_id)
    ) STRICT;
    CREATE INDEX idx_schedule_runs_task_started
      ON schedule_runs (task_id, started_at DESC, run_id DESC);
    CREATE INDEX idx_schedule_runs_started
      ON schedule_runs (started_at ASC, task_id ASC, run_id ASC);
    CREATE INDEX idx_schedule_runs_chat
      ON schedule_runs (chat_id) WHERE chat_id IS NOT NULL;
    CREATE TABLE ledger_metadata (
      singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
      legacy_migrated_at INTEGER
    ) STRICT;
    INSERT INTO ledger_metadata (singleton, legacy_migrated_at) VALUES (1, NULL);
    PRAGMA user_version = 1;
";

/// Why the run history could not be used.
#[derive(Debug, thiserror::Error)]
pub enum RunLedgerError {
    /// The database was written by a newer app version.
    #[error("Unsupported schedule-runs schema version {0} (max supported: {NEWEST_SCHEMA_VERSION}).")]
    Unsupported(i64),
    /// The database has tables but no schema version.
    #[error("Unversioned schedule-runs database.")]
    Unversioned,
    /// `PRAGMA quick_check` found damage.
    #[error("Corrupt schedule-runs database (quick_check: {0}).")]
    Damaged(String),
    /// The old JSON history could not be read.
    #[error("{0}")]
    Legacy(String),
    /// The files are not private, or changed while open.
    #[error(transparent)]
    Storage(#[from] StoreError),
    /// SQLite failed.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

impl RunLedgerError {
    /// Whether the database itself is damaged, so it may be set aside.
    fn is_corrupt(&self) -> bool {
        match self {
            Self::Unversioned | Self::Damaged(_) => true,
            Self::Sqlite(error) => is_corrupt_sqlite(error),
            Self::Unsupported(_) | Self::Legacy(_) | Self::Storage(_) => false,
        }
    }
}

fn is_corrupt_sqlite(error: &rusqlite::Error) -> bool {
    matches!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase))
}

/// One recorded run: the fields this app reads, and the whole stored record.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredRun {
    /// The parsed run.
    pub run: ScheduledRun,
    /// Every stored field, including ones only the other app knows.
    pub record: Object,
}

impl StoredRun {
    fn parse(value: Value) -> Option<Self> {
        let run: ScheduledRun = aiden_json::from_value_ref(&value).ok()?;
        let Value::Object(mut record) = value else { return None };
        // Older Rust builds wrote `skipReason`, which the other app does not read.
        if let Some(reason) = record.remove("skipReason")
            && !record.contains_key("reason")
        {
            record.insert("reason", reason);
        }
        Some(Self { run, record })
    }

    fn from_payload(payload: &str) -> Option<Self> {
        Self::parse(aiden_json::parse(payload).ok()?)
    }
}

struct OpenLedger {
    connection: Connection,
    file: Option<PrivateSqliteFile>,
}

type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// The run history of one profile, or an in-memory one for tests.
pub struct RunLedger {
    folder: Option<PathBuf>,
    now: Clock,
    open: Mutex<Option<OpenLedger>>,
}

impl RunLedger {
    /// The history under `folder`, opened on first use.
    pub fn at(folder: &Path, now: Clock) -> Self {
        Self { folder: Some(folder.to_path_buf()), now, open: Mutex::new(None) }
    }

    /// A history that lives as long as this value.
    pub fn in_memory(now: Clock) -> Self {
        Self { folder: None, now, open: Mutex::new(None) }
    }

    fn opened(&self) -> Result<MutexGuard<'_, Option<OpenLedger>>, RunLedgerError> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        match open.as_ref() {
            Some(ledger) => {
                if let Some(file) = &ledger.file {
                    file.check()?;
                }
            }
            None => *open = Some(self.open_ledger()?),
        }
        Ok(open)
    }

    fn with<T>(&self, use_it: impl FnOnce(&mut Connection) -> Result<T, RunLedgerError>) -> Result<T, RunLedgerError> {
        let mut open = self.opened()?;
        match open.as_mut() {
            Some(ledger) => use_it(&mut ledger.connection),
            None => Err(RunLedgerError::Sqlite(rusqlite::Error::InvalidQuery)),
        }
    }

    fn open_ledger(&self) -> Result<OpenLedger, RunLedgerError> {
        let Some(folder) = &self.folder else {
            let connection = Connection::open_in_memory()?;
            connection.execute_batch(SCHEMA_V1)?;
            return Ok(OpenLedger { connection, file: None });
        };
        fs::create_dir_all(folder).map_err(|error| StoreError::io(&error, "mkdir", folder))?;
        // The profile folder may be the person's own symlink; the database never is.
        let folder = fs::canonicalize(folder).map_err(|error| StoreError::io(&error, "realpath", folder))?;
        match self.open_database(&folder) {
            Err(error) if error.is_corrupt() => {
                let aside = self.set_aside(&folder.join(SCHEDULE_RUNS_DB_FILE))?;
                eprintln!(
                    "aiden: the scheduled run history was damaged ({error}); it was kept as {} and a new one was started",
                    aside.display()
                );
                self.open_database(&folder)
            }
            opened => opened,
        }
    }

    fn open_database(&self, folder: &Path) -> Result<OpenLedger, RunLedgerError> {
        let file = PrivateSqliteFile::claim(folder, SCHEDULE_RUNS_DB_FILE)?;
        let mut connection = Connection::open_with_flags(
            file.path(),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        connection.busy_timeout(Duration::from_secs(5))?;
        // Read before any PRAGMA that writes, so a newer app's database stays byte for byte as it is.
        let (version, has_tables) = sqlite_schema_state(&connection)?;
        if version > NEWEST_SCHEMA_VERSION {
            return Err(RunLedgerError::Unsupported(version));
        }
        if version == 0 && has_tables {
            return Err(RunLedgerError::Unversioned);
        }
        initialize_sqlite_reclamation(&connection)?;
        enter_wal(&connection)?;
        connection.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
        apply_sqlite_memory_caps(&connection)?;
        if version == 0 {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Another connection may have created it since the check above.
            if sqlite_schema_state(&transaction)?.0 == 0 {
                transaction.execute_batch(SCHEMA_V1)?;
            }
            transaction.commit()?;
        }
        let check: String = connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if check != "ok" {
            return Err(RunLedgerError::Damaged(check));
        }
        file.check()?;
        self.import_legacy(&mut connection, folder)?;
        reclaim_sqlite_pages(&connection);
        Ok(OpenLedger { connection, file: Some(file) })
    }

    fn import_legacy(&self, connection: &mut Connection, folder: &Path) -> Result<(), RunLedgerError> {
        let imported: Option<i64> =
            connection.query_row("SELECT legacy_migrated_at FROM ledger_metadata WHERE singleton = 1", [], |row| {
                row.get(0)
            })?;
        if imported.is_some() {
            return Ok(());
        }
        let legacy = folder.join(LEGACY_SCHEDULE_RUNS_JSON_FILE);
        let (runs, unreadable) = match read_legacy_runs(&legacy) {
            Ok(runs) => (runs, None),
            Err(error) => (None, Some(error)),
        };
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for stored in runs.iter().flatten() {
            insert_run(&transaction, stored)?;
        }
        transaction.execute("UPDATE ledger_metadata SET legacy_migrated_at = ? WHERE singleton = 1", [(self.now)()])?;
        transaction.commit()?;
        // The import is recorded, so a rename that fails only leaves the old file where it was.
        if let Some(error) = unreadable {
            let aside = self.aside_name(&legacy);
            let kept = fs::rename(&legacy, &aside).is_ok();
            eprintln!(
                "aiden: the old scheduled run history could not be imported ({error}); it was kept as {}",
                if kept { aside.display() } else { legacy.display() }
            );
        } else if runs.is_some() {
            fs::rename(&legacy, with_suffix(&legacy, &format!(".migrated-v1-{}", (self.now)()))).ok();
        }
        Ok(())
    }

    fn aside_name(&self, path: &Path) -> PathBuf {
        let id: String = RandomIds.uuid().chars().take(8).collect();
        with_suffix(path, &format!(".corrupt-{}-{id}", (self.now)()))
    }

    fn set_aside(&self, database: &Path) -> Result<PathBuf, StoreError> {
        let aside = self.aside_name(database);
        let moves = std::iter::once((database.to_path_buf(), aside.clone()))
            .chain(sidecars(database).into_iter().zip(sidecars(&aside)));
        for (from, to) in moves {
            match fs::rename(&from, &to) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(StoreError::io(&error, "rename", &from));
                }
                _ => {}
            }
        }
        Ok(aside)
    }

    /// Record a run, replacing one with the same task and run id, then trim the history. Runs in
    /// `unsettled` are kept whatever their age.
    pub fn record(&self, stored: &StoredRun, unsettled: &HashSet<String>) -> Result<(), RunLedgerError> {
        self.with(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            insert_run(&transaction, stored)?;
            let trimmed = trim(&transaction, &stored.run.task_id, unsettled)?;
            transaction.commit()?;
            if trimmed {
                reclaim_sqlite_pages(connection);
            }
            Ok(())
        })
    }

    /// A task's newest runs, newest first.
    pub fn list(&self, task_id: &str, limit: usize) -> Result<Vec<StoredRun>, RunLedgerError> {
        self.with(|connection| {
            let mut statement = connection.prepare(
                "SELECT payload FROM schedule_runs WHERE task_id = ? ORDER BY started_at DESC, run_id DESC LIMIT ?",
            )?;
            let limit = i64::try_from(limit).unwrap_or(i64::MAX);
            let payloads = statement.query_map(params![task_id, limit], |row| row.get::<_, String>(0))?;
            let payloads: Vec<String> = payloads.collect::<Result<_, _>>()?;
            Ok(payloads.iter().filter_map(|payload| StoredRun::from_payload(payload)).collect())
        })
    }

    /// One run.
    pub fn get(&self, task_id: &str, run_id: &str) -> Result<Option<StoredRun>, RunLedgerError> {
        self.with(|connection| {
            let payload: Option<String> = connection
                .prepare("SELECT payload FROM schedule_runs WHERE task_id = ? AND run_id = ?")?
                .query_row([task_id, run_id], |row| row.get(0))
                .optional()?;
            Ok(payload.as_deref().and_then(StoredRun::from_payload))
        })
    }

    /// Drop every run of a task.
    pub fn remove(&self, task_id: &str) -> Result<(), RunLedgerError> {
        self.with(|connection| {
            if connection.execute("DELETE FROM schedule_runs WHERE task_id = ?", [task_id])? > 0 {
                reclaim_sqlite_pages(connection);
            }
            Ok(())
        })
    }
}

impl Drop for RunLedger {
    fn drop(&mut self) {
        let open = self.open.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(ledger) = open.take() {
            reclaim_sqlite_pages(&ledger.connection);
        }
    }
}

fn insert_run(transaction: &Transaction<'_>, stored: &StoredRun) -> Result<(), RunLedgerError> {
    let payload = aiden_json::to_string(&Value::Object(stored.record.clone()));
    let run = &stored.run;
    transaction
        .prepare(
            "INSERT OR REPLACE INTO schedule_runs
               (task_id, run_id, started_at, finished_at, result, chat_id, payload_bytes, payload)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )?
        .execute(params![
            run.task_id,
            run.id,
            run.started_at,
            run.finished_at,
            run.result.as_str(),
            run.chat_id,
            i64::try_from(payload.len()).unwrap_or(i64::MAX),
            payload,
        ])?;
    Ok(())
}

/// Apply the per-task and whole-history limits. Returns whether anything was deleted.
fn trim(transaction: &Transaction<'_>, task_id: &str, unsettled: &HashSet<String>) -> Result<bool, RunLedgerError> {
    let mut delete = transaction.prepare("DELETE FROM schedule_runs WHERE task_id = ? AND run_id = ?")?;
    let mut trimmed = false;
    let older: Vec<String> = transaction
        .prepare(
            "SELECT run_id FROM schedule_runs WHERE task_id = ?
             ORDER BY started_at DESC, run_id DESC LIMIT -1 OFFSET ?",
        )?
        .query_map(params![task_id, RUNS_PER_TASK as i64], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    for run_id in older.iter().filter(|run_id| !unsettled.contains(*run_id)) {
        delete.execute([task_id, run_id])?;
        trimmed = true;
    }

    let (mut rows, mut bytes): (i64, i64) =
        transaction.query_row("SELECT COUNT(*), COALESCE(SUM(payload_bytes), 0) FROM schedule_runs", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    if rows <= MAX_ROWS && bytes <= MAX_BYTES {
        return Ok(trimmed);
    }
    let oldest: Vec<(String, String, i64)> = transaction
        .prepare(
            "SELECT task_id, run_id, payload_bytes FROM schedule_runs
             ORDER BY started_at ASC, task_id ASC, run_id ASC",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (task_id, run_id, size) in oldest {
        if rows <= MAX_ROWS && bytes <= MAX_BYTES {
            break;
        }
        if unsettled.contains(&run_id) {
            continue;
        }
        delete.execute([&task_id, &run_id])?;
        rows -= 1;
        bytes -= size;
        trimmed = true;
    }
    Ok(trimmed)
}

/// The runs of `schedule-runs.json` without duplicates, or `None` when there is no such file.
fn read_legacy_runs(path: &Path) -> Result<Option<Vec<StoredRun>>, RunLedgerError> {
    let unreadable = |error: String| RunLedgerError::Legacy(error);
    let bytes = match aiden_fs::read_regular_file(path, Some(LEGACY_JSON_MAX_BYTES), None) {
        Ok(bytes) => bytes,
        // A dangling symlink also reads as "not found"; it is not a missing file.
        Err(error) if error.is_not_found() && fs::symlink_metadata(path).is_err() => return Ok(None),
        Err(error) => return Err(unreadable(error.to_string())),
    };
    let text = aiden_fs::decode_utf8(&bytes).map_err(|error| unreadable(error.to_string()))?;
    let document = aiden_json::parse(text).map_err(|error| unreadable(error.to_string()))?;
    let records = versioned_records(document, "runs")
        .ok_or_else(|| unreadable("Legacy schedule-runs.json has an unrecognized format.".to_owned()))?;
    let mut seen = HashSet::new();
    Ok(Some(
        records
            .into_iter()
            .filter_map(StoredRun::parse)
            .filter(|stored| seen.insert((stored.run.task_id.clone(), stored.run.id.clone())))
            .collect(),
    ))
}

/// The records of a bare array or a `{version: 1, <key>: [...]}` document.
pub(crate) fn versioned_records(document: Value, key: &str) -> Option<Vec<Value>> {
    match document {
        Value::Array(records) => Some(records),
        Value::Object(mut object) if object.get("version").and_then(Value::as_i64) == Some(1) => {
            match object.remove(key) {
                Some(Value::Array(records)) => Some(records),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `readScheduledRunChatIdsFromSqlite`: chats of recorded runs whose task is in `known_tasks`.
/// Nothing is created or changed. A missing database has none; one that cannot be read is an error.
pub fn read_run_chat_ids(profile_dir: &Path, known_tasks: &HashSet<String>) -> Result<HashSet<String>, RunLedgerError> {
    let path = profile_dir.join(SCHEDULE_RUNS_DB_FILE);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(error) => return Err(StoreError::io(&error, "lstat", &path).into()),
        Ok(info) if !info.is_file() => return Err(StoreError::UnsafeStorage(path.display().to_string()).into()),
        Ok(_) => {}
    }
    let connection =
        Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    let has_runs =
        connection.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schedule_runs'")?.exists([])?;
    if !has_runs {
        return Ok(HashSet::new());
    }
    let mut statement =
        connection.prepare("SELECT DISTINCT task_id, chat_id FROM schedule_runs WHERE chat_id IS NOT NULL")?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let mut chats = HashSet::new();
    for row in rows {
        let (task_id, chat_id) = row?;
        if known_tasks.contains(&task_id) {
            chats.insert(chat_id);
        }
    }
    Ok(chats)
}

/// Chats a scheduled task or a recorded run of a current task still refers to
/// (`main/services/empty-chat-migration-main.ts` `scheduledChatIds`). Anything that cannot be read
/// is an error, so no referenced chat is taken for an unused one.
pub fn scheduled_chat_ids(profile_dir: &Path) -> Result<HashSet<String>, String> {
    let mut tasks = HashSet::new();
    let mut chats = HashSet::new();
    let text = |record: &Object, key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned);
    for record in referring_records(&profile_dir.join(SCHEDULE_TASKS_FILE), "tasks")? {
        tasks.extend(text(&record, "id").filter(|id| !id.is_empty()));
        chats.extend(text(&record, "chatId"));
    }
    for record in referring_records(&profile_dir.join(LEGACY_SCHEDULE_RUNS_JSON_FILE), "runs")? {
        if text(&record, "taskId").is_some_and(|task| tasks.contains(&task)) {
            chats.extend(text(&record, "chatId"));
        }
    }
    chats.extend(read_run_chat_ids(profile_dir, &tasks).map_err(|error| error.to_string())?);
    Ok(chats)
}

fn referring_records(path: &Path, key: &str) -> Result<Vec<Object>, String> {
    let unsafe_records = || "Scheduled chat references could not be read safely.".to_owned();
    let bytes = match aiden_fs::read_regular_file(path, Some(SCHEDULE_TASKS_MAX_BYTES), None) {
        Ok(bytes) => bytes,
        Err(error) if error.is_not_found() => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let text = aiden_fs::decode_utf8(&bytes).map_err(|_| unsafe_records())?;
    let document = aiden_json::parse(text).map_err(|_| unsafe_records())?;
    let records = versioned_records(document, key).ok_or_else(unsafe_records)?;
    records
        .into_iter()
        .map(|record| match record {
            Value::Object(record) => Ok(record),
            _ => Err(unsafe_records()),
        })
        .collect()
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}
