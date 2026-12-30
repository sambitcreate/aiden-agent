//! port-of: main/services/sqlite-reclamation.test.ts

//! SQLite maintenance (`main/services/sqlite-reclamation.ts`).
//!
//! Reclaim deleted pages incrementally so a long-lived memory database does not keep its high-water
//! mark forever, without a blocking full `VACUUM`. Existing stores keep their file format.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, InterruptHandle, OptionalExtension as _};

/// Thread-safe cancellation handle that interrupts active SQLite statements (`sqlite3_interrupt`).
#[derive(Clone, Default)]
pub struct SqliteCancelHandle {
    cancelled: Arc<AtomicBool>,
    interrupt: Arc<Mutex<Option<InterruptHandle>>>,
}

impl SqliteCancelHandle {
    /// Create a fresh, uncancelled handle.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether cancellation has already been requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Attach `conn`'s interrupt handle; if already cancelled, calls `sqlite3_interrupt` at once.
    pub fn attach(&self, conn: &Connection) {
        let handle = conn.get_interrupt_handle();
        let mut slot = self.interrupt.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(handle);
        if self.cancelled.load(Ordering::Acquire)
            && let Some(ref h) = *slot
        {
            h.interrupt();
        }
    }

    /// Detach any active connection handle after work finishes.
    pub fn detach(&self) {
        *self.interrupt.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Request cancellation and call `sqlite3_interrupt` on any currently attached connection.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(ref h) = *self.interrupt.lock().unwrap_or_else(|e| e.into_inner()) {
            h.interrupt();
        }
    }
}

/// Bounded per-connection SQLite page cache ceiling in KiB (`PRAGMA cache_size = -512`).
pub const SQLITE_CACHE_SIZE_KIB: i64 = -512;

/// Cap per-connection SQLite virtual and page-cache memory: disable `mmap` (`PRAGMA mmap_size = 0`)
/// and bound the page cache to 512 KiB (`PRAGMA cache_size = -512`).
///
/// Both PRAGMAs are connection-local, safe on read-write and read-only handles, and preserve the
/// on-disk file format.
pub fn apply_sqlite_memory_caps(database: &Connection) -> rusqlite::Result<()> {
    database.execute_batch("PRAGMA mmap_size = 0; PRAGMA cache_size = -512;")
}

/// Ask SQLite to release unused cached heap memory on this connection (`PRAGMA shrink_memory`).
///
/// Housekeeping never fails a committed write or blocks close.
pub fn shrink_sqlite_memory(database: &Connection) {
    drop(database.execute_batch("PRAGMA shrink_memory"));
}

/// The database's `user_version`, and whether it has any table. One statement reads both, so the
/// answer is one moment even while another connection creates the schema.
pub fn sqlite_schema_state(database: &Connection) -> rusqlite::Result<(i64, bool)> {
    database.query_row(
        "SELECT (SELECT user_version FROM pragma_user_version),
                EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table')",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

/// How long a store waits for a lock another connection or program holds, a backup's for example
/// (`DEFAULT_SQLITE_BUSY_TIMEOUT_MS`, `main/services/sqlite-connection.ts`).
pub const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Makes the connection wait up to [`SQLITE_BUSY_TIMEOUT`] for a lock before it fails with "database
/// is locked". Comes before anything that reads the file.
pub fn wait_for_sqlite_locks(database: &Connection) -> rusqlite::Result<()> {
    database.busy_timeout(SQLITE_BUSY_TIMEOUT)
}

/// Switch the database to write-ahead logging. SQLite answers "busy" to the switch at once, whatever
/// the busy timeout, so while another connection opens the same new file this waits for its turn.
pub fn enter_wal(database: &Connection) -> rusqlite::Result<()> {
    const WAL: &str = "PRAGMA journal_mode=WAL";
    for _ in 0..50 {
        match database.execute_batch(WAL) {
            Err(error) if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => {
                // This does use the busy timeout.
                if database.execute_batch("BEGIN EXCLUSIVE; COMMIT").is_err() {
                    break;
                }
            }
            result => return result,
        }
    }
    database.execute_batch(WAL)
}

/// Configure a database before creating any tables.
pub fn initialize_sqlite_reclamation(database: &Connection) -> rusqlite::Result<()> {
    let mut statement = database.prepare("SELECT 1 FROM sqlite_schema LIMIT 1")?;
    let has_any = statement.exists([])?;
    drop(statement);
    if !has_any {
        database.execute_batch("PRAGMA auto_vacuum=INCREMENTAL")?;
    }
    Ok(())
}

/// Result of an incremental page-reclamation pass (`SqliteReclamationResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SqliteReclamationResult {
    pub auto_vacuum_mode: i64,
    pub freelist_before: i64,
    pub freelist_after: i64,
    pub reclaimed_pages: i64,
    pub reclaimed_bytes: i64,
    pub reclaimed: bool,
}

/// At most 128 free pages per lifecycle pass, outside application transactions, returning statistics.
/// Housekeeping never fails a committed write or blocks closing a handle.
pub fn reclaim_sqlite_pages_with_stats(database: &Connection) -> SqliteReclamationResult {
    let read_i64 = |pragma: &str, default: i64| -> i64 {
        database.query_row(pragma, [], |row| row.get::<_, i64>(0)).optional().ok().flatten().unwrap_or(default)
    };
    let auto_vacuum_mode = read_i64("PRAGMA auto_vacuum", 0);
    let page_size = read_i64("PRAGMA page_size", 4096);
    let freelist_before = read_i64("PRAGMA freelist_count", 0);
    if auto_vacuum_mode != 2 || freelist_before <= 0 {
        return SqliteReclamationResult {
            auto_vacuum_mode,
            freelist_before,
            freelist_after: freelist_before,
            reclaimed_pages: 0,
            reclaimed_bytes: 0,
            reclaimed: false,
        };
    }
    if database.execute_batch("PRAGMA incremental_vacuum(128)").is_err() {
        return SqliteReclamationResult {
            auto_vacuum_mode: 0,
            freelist_before: 0,
            freelist_after: 0,
            reclaimed_pages: 0,
            reclaimed_bytes: 0,
            reclaimed: false,
        };
    }
    let freelist_after = read_i64("PRAGMA freelist_count", freelist_before);
    let reclaimed_pages = (freelist_before - freelist_after).max(0);
    SqliteReclamationResult {
        auto_vacuum_mode,
        freelist_before,
        freelist_after,
        reclaimed_pages,
        reclaimed_bytes: reclaimed_pages.saturating_mul(page_size),
        reclaimed: reclaimed_pages > 0,
    }
}

/// At most 128 free pages per lifecycle pass, outside application transactions. A busy connection
/// can try again on its next open/close; housekeeping never fails a committed write.
pub fn reclaim_sqlite_pages(database: &Connection) {
    let _ = reclaim_sqlite_pages_with_stats(database);
}

/// Outcome reason of [`convert_sqlite_to_incremental_auto_vacuum`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineAutoVacuumConversionReason {
    Missing,
    AlreadyIncremental,
    SkippedPrecheck,
    Busy,
    Aborted,
    Converted,
}

/// Outcome of [`convert_sqlite_to_incremental_auto_vacuum`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfflineAutoVacuumConversionResult {
    pub converted: bool,
    pub reason: OfflineAutoVacuumConversionReason,
    pub bytes_before: Option<u64>,
    pub bytes_after: Option<u64>,
    pub reclaimed_bytes: Option<u64>,
}

fn sql_string_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn is_wal_checkpoint_complete(database: &Connection) -> bool {
    let Ok((busy, log, checkpointed)) = database.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
    }) else {
        return false;
    };
    if busy != 0 {
        return false;
    }
    if log > 0 && checkpointed < log {
        return false;
    }
    true
}

fn read_data_version(database: &Connection) -> i64 {
    database.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0)).unwrap_or(0)
}

fn next_conversion_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}", std::process::id(), seq)
}

fn sidecar_path(file_path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut os = file_path.as_os_str().to_os_string();
    os.push(suffix);
    std::path::PathBuf::from(os)
}

/// Safely convert a legacy SQLite database created without `auto_vacuum=INCREMENTAL` while offline.
///
/// Verifies a complete `wal_checkpoint(TRUNCATE)` (`busy == 0`), snapshots with `VACUUM INTO`,
/// enables `auto_vacuum=INCREMENTAL` + `VACUUM` + `PRAGMA integrity_check` on the staging copy,
/// verifies no concurrent writes or non-empty `-wal` appeared, and atomically swaps it into place
/// while keeping a rollback backup until the swap completes.
pub fn convert_sqlite_to_incremental_auto_vacuum(
    file_path: &Path,
    can_convert: Option<&dyn Fn(&Connection) -> bool>,
) -> Result<OfflineAutoVacuumConversionResult, String> {
    convert_sqlite_to_incremental_auto_vacuum_with_cancel(file_path, can_convert, None)
}

/// Cancellable variant of [`convert_sqlite_to_incremental_auto_vacuum`].
///
/// When `cancel` is provided and triggered, `sqlite3_interrupt` interrupts `VACUUM INTO`, staging
/// `VACUUM`, and `PRAGMA integrity_check` promptly, removing the staging file and returning
/// [`OfflineAutoVacuumConversionReason::Aborted`] without touching `file_path`.
pub fn convert_sqlite_to_incremental_auto_vacuum_with_cancel(
    file_path: &Path,
    can_convert: Option<&dyn Fn(&Connection) -> bool>,
    cancel: Option<&SqliteCancelHandle>,
) -> Result<OfflineAutoVacuumConversionResult, String> {
    let is_cancelled = || cancel.is_some_and(SqliteCancelHandle::is_cancelled);
    let aborted = || OfflineAutoVacuumConversionResult {
        converted: false,
        reason: OfflineAutoVacuumConversionReason::Aborted,
        bytes_before: None,
        bytes_after: None,
        reclaimed_bytes: None,
    };
    if is_cancelled() {
        return Ok(aborted());
    }
    if !file_path.exists() {
        return Ok(OfflineAutoVacuumConversionResult {
            converted: false,
            reason: OfflineAutoVacuumConversionReason::Missing,
            bytes_before: None,
            bytes_after: None,
            reclaimed_bytes: None,
        });
    }

    let token = next_conversion_token();
    let staging_path = sidecar_path(file_path, &format!(".incremental-{token}.tmp"));
    let backup_path = sidecar_path(file_path, &format!(".pre-incremental-{token}.bak"));
    let wal_path = sidecar_path(file_path, "-wal");
    let shm_path = sidecar_path(file_path, "-shm");

    struct CleanupGuard(std::path::PathBuf);
    impl Drop for CleanupGuard {
        fn drop(&mut self) {
            std::fs::remove_file(&self.0).ok();
        }
    }
    let _staging_cleanup = CleanupGuard(staging_path.clone());

    struct DetachGuard<'a>(Option<&'a SqliteCancelHandle>);
    impl Drop for DetachGuard<'_> {
        fn drop(&mut self) {
            if let Some(handle) = self.0 {
                handle.detach();
            }
        }
    }
    let _detach_guard = DetachGuard(cancel);

    let source = Connection::open(file_path).map_err(|error| error.to_string())?;
    if let Some(handle) = cancel {
        handle.attach(&source);
    }
    source.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA busy_timeout = 1000;").map_err(|e| e.to_string())?;
    let mode: i64 = source.query_row("PRAGMA auto_vacuum", [], |row| row.get(0)).unwrap_or(0);
    if mode == 2 {
        return Ok(OfflineAutoVacuumConversionResult {
            converted: false,
            reason: OfflineAutoVacuumConversionReason::AlreadyIncremental,
            bytes_before: None,
            bytes_after: None,
            reclaimed_bytes: None,
        });
    }
    if let Some(check) = can_convert
        && !check(&source)
    {
        return Ok(OfflineAutoVacuumConversionResult {
            converted: false,
            reason: OfflineAutoVacuumConversionReason::SkippedPrecheck,
            bytes_before: None,
            bytes_after: None,
            reclaimed_bytes: None,
        });
    }
    if !is_wal_checkpoint_complete(&source) {
        return Ok(OfflineAutoVacuumConversionResult {
            converted: false,
            reason: OfflineAutoVacuumConversionReason::Busy,
            bytes_before: None,
            bytes_after: None,
            reclaimed_bytes: None,
        });
    }
    if is_cancelled() {
        return Ok(aborted());
    }

    let version_before = read_data_version(&source);
    let bytes_before = std::fs::metadata(file_path).map_err(|e| e.to_string())?.len();
    let staging_str = staging_path.to_str().ok_or_else(|| "Non-UTF-8 SQLite path.".to_owned())?;
    if let Err(err) = source.execute_batch(&format!("VACUUM INTO {}", sql_string_literal(staging_str))) {
        if err.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) || is_cancelled() {
            return Ok(aborted());
        }
        return Err(err.to_string());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&staging_path, std::fs::Permissions::from_mode(0o600)).ok();
    }

    if is_cancelled() {
        return Ok(aborted());
    }
    {
        let staged = Connection::open(&staging_path).map_err(|e| e.to_string())?;
        if let Some(handle) = cancel {
            handle.attach(&staged);
        }
        if let Err(err) = staged.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA auto_vacuum = INCREMENTAL; VACUUM;")
        {
            if err.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) || is_cancelled() {
                return Ok(aborted());
            }
            return Err(err.to_string());
        }
        let staged_mode: i64 = staged.query_row("PRAGMA auto_vacuum", [], |row| row.get(0)).unwrap_or(0);
        if staged_mode != 2 {
            return Err("Failed to enable auto_vacuum=INCREMENTAL on staging copy.".to_owned());
        }
        let integrity = match staged.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0)) {
            Ok(val) => val,
            Err(err) if err.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) || is_cancelled() => {
                return Ok(aborted());
            }
            Err(_) => "unknown".to_owned(),
        };
        if integrity != "ok" {
            return Err(format!("Integrity check failed after incremental auto_vacuum conversion: {integrity}"));
        }
    }
    if let Some(handle) = cancel {
        handle.detach();
    }

    if is_cancelled() {
        return Ok(aborted());
    }

    if !is_wal_checkpoint_complete(&source) || read_data_version(&source) != version_before {
        return Ok(OfflineAutoVacuumConversionResult {
            converted: false,
            reason: OfflineAutoVacuumConversionReason::Busy,
            bytes_before: None,
            bytes_after: None,
            reclaimed_bytes: None,
        });
    }
    drop(source);

    if std::fs::metadata(&wal_path).is_ok_and(|meta| meta.len() > 0) {
        return Ok(OfflineAutoVacuumConversionResult {
            converted: false,
            reason: OfflineAutoVacuumConversionReason::Busy,
            bytes_before: None,
            bytes_after: None,
            reclaimed_bytes: None,
        });
    }

    let bytes_after = std::fs::metadata(&staging_path).map_err(|e| e.to_string())?.len();
    std::fs::rename(file_path, &backup_path).map_err(|e| e.to_string())?;
    if let Err(swap_error) = std::fs::rename(&staging_path, file_path) {
        std::fs::rename(&backup_path, file_path).ok();
        return Err(swap_error.to_string());
    }

    if std::fs::metadata(&wal_path).is_ok_and(|meta| meta.len() == 0) {
        std::fs::remove_file(&wal_path).ok();
    }
    std::fs::remove_file(&shm_path).ok();
    if let Some(dir) = file_path.parent() {
        crate::sync_directory(dir).ok();
    }
    std::fs::remove_file(&backup_path).ok();

    Ok(OfflineAutoVacuumConversionResult {
        converted: true,
        reason: OfflineAutoVacuumConversionReason::Converted,
        bytes_before: Some(bytes_before),
        bytes_after: Some(bytes_after),
        reclaimed_bytes: Some(bytes_before.saturating_sub(bytes_after)),
    })
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::{
        SQLITE_BUSY_TIMEOUT, SQLITE_CACHE_SIZE_KIB, apply_sqlite_memory_caps, shrink_sqlite_memory,
        wait_for_sqlite_locks,
    };

    fn pragma(database: &Connection, name: &str) -> i64 {
        database.query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, i64>(0)).unwrap()
    }

    #[test]
    fn a_store_waits_as_long_as_main_for_a_lock() {
        let db = Connection::open_in_memory().unwrap();
        wait_for_sqlite_locks(&db).unwrap();
        assert_eq!(SQLITE_BUSY_TIMEOUT.as_millis(), 5_000);
        assert_eq!(pragma(&db, "busy_timeout"), 5_000);
    }

    #[test]
    fn memory_caps_set_mmap_zero_and_bounded_cache_without_blocking_writers() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("caps.sqlite");
        let db = Connection::open(&file).unwrap();
        apply_sqlite_memory_caps(&db).unwrap();
        assert_eq!(pragma(&db, "mmap_size"), 0);
        assert_eq!(pragma(&db, "cache_size"), SQLITE_CACHE_SIZE_KIB);

        db.execute_batch("CREATE TABLE items (id INTEGER PRIMARY KEY, body TEXT); INSERT INTO items VALUES (1, 'ok');")
            .unwrap();

        let blocker = Connection::open(&file).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();

        let reader = Connection::open(&file).unwrap();
        apply_sqlite_memory_caps(&reader).unwrap();
        assert_eq!(pragma(&reader, "mmap_size"), 0);
        assert_eq!(pragma(&reader, "cache_size"), SQLITE_CACHE_SIZE_KIB);
        shrink_sqlite_memory(&reader);
        let body: String = reader.query_row("SELECT body FROM items WHERE id = 1", [], |r| r.get(0)).unwrap();
        assert_eq!(body, "ok");

        blocker.execute_batch("ROLLBACK").unwrap();
        shrink_sqlite_memory(&db);
        let count: i64 = db.query_row("SELECT count(*) FROM items", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn memory_caps_and_shrink_work_on_in_memory_databases() {
        use rusqlite::OptionalExtension as _;

        let db = Connection::open_in_memory().unwrap();
        apply_sqlite_memory_caps(&db).unwrap();
        // In-memory SQLite databases have no backing file to mmap, so `PRAGMA mmap_size`
        // returns either no rows or 0.
        let mmap: Option<i64> = db.query_row("PRAGMA mmap_size", [], |row| row.get(0)).optional().unwrap();
        assert!(matches!(mmap, None | Some(0)), "unexpected mmap_size on :memory: db: {mmap:?}");
        assert_eq!(pragma(&db, "cache_size"), SQLITE_CACHE_SIZE_KIB);
        db.execute_batch("CREATE TABLE t (x BLOB); INSERT INTO t VALUES (zeroblob(65536));").unwrap();
        shrink_sqlite_memory(&db);
        let len: i64 = db.query_row("SELECT length(x) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(len, 65536);
    }

    #[test]
    fn incremental_reclamation_and_offline_auto_vacuum_conversion_work_safely() {
        use super::{
            OfflineAutoVacuumConversionReason, convert_sqlite_to_incremental_auto_vacuum,
            initialize_sqlite_reclamation, reclaim_sqlite_pages_with_stats,
        };

        let dir = tempfile::tempdir().unwrap();
        let inc_file = dir.path().join("inc.sqlite");
        let inc = Connection::open(&inc_file).unwrap();
        initialize_sqlite_reclamation(&inc).unwrap();
        inc.execute_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, body BLOB);
             INSERT INTO items VALUES (1, zeroblob(65536)), (2, zeroblob(65536));
             DELETE FROM items WHERE id = 2;",
        )
        .unwrap();
        let rec = reclaim_sqlite_pages_with_stats(&inc);
        assert_eq!(rec.auto_vacuum_mode, 2);
        assert!(rec.reclaimed && rec.reclaimed_pages > 0 && rec.reclaimed_bytes > 0);
        drop(inc);

        let legacy_file = dir.path().join("legacy.sqlite");
        {
            let db = Connection::open(&legacy_file).unwrap();
            db.execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE entries (id INTEGER PRIMARY KEY, body BLOB);
                 INSERT INTO entries VALUES (1, zeroblob(65536)), (2, zeroblob(65536));
                 DELETE FROM entries WHERE id = 2;",
            )
            .unwrap();
        }
        let skipped = convert_sqlite_to_incremental_auto_vacuum(&legacy_file, Some(&|_| false)).unwrap();
        assert!(!skipped.converted);
        assert_eq!(skipped.reason, OfflineAutoVacuumConversionReason::SkippedPrecheck);

        let pre_cancelled = super::SqliteCancelHandle::new();
        pre_cancelled.cancel();
        let aborted = super::convert_sqlite_to_incremental_auto_vacuum_with_cancel(
            &legacy_file,
            Some(&|_| true),
            Some(&pre_cancelled),
        )
        .unwrap();
        assert!(!aborted.converted);
        assert_eq!(aborted.reason, OfflineAutoVacuumConversionReason::Aborted);

        let converted = convert_sqlite_to_incremental_auto_vacuum(&legacy_file, Some(&|_| true)).unwrap();
        assert!(converted.converted);
        assert_eq!(converted.reason, OfflineAutoVacuumConversionReason::Converted);

        let verify = Connection::open(&legacy_file).unwrap();
        assert_eq!(pragma(&verify, "auto_vacuum"), 2);
        let count: i64 = verify.query_row("SELECT count(*) FROM entries", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1);
        drop(verify);

        let again = convert_sqlite_to_incremental_auto_vacuum(&legacy_file, None).unwrap();
        assert!(!again.converted);
        assert_eq!(again.reason, OfflineAutoVacuumConversionReason::AlreadyIncremental);

        let missing = convert_sqlite_to_incremental_auto_vacuum(&dir.path().join("nope.sqlite"), None).unwrap();
        assert_eq!(missing.reason, OfflineAutoVacuumConversionReason::Missing);
    }
}
