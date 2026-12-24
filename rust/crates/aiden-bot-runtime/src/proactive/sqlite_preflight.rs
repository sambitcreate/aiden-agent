//! Off-thread per-Bot SQLite startup integrity preflight (`PRAGMA quick_check(20)`).
//!
//! Port of `main/services/bot-runtime/sqlite-preflight-client.ts` and
//! `main/services/bot-runtime/sqlite-preflight-worker.ts`.
//!
//! Runs `PRAGMA quick_check(20)` on a read-only SQLite connection in a blocking worker thread with a
//! per-Bot deadline and bounded concurrency. Only a definite corruption verdict (`Corrupt`) paired
//! with an unchanged [`SessionFileIdentity`] may quarantine `session.sqlite`; timeouts and transient
//! errors fall back to opening in-process without quarantining.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::{Connection, ErrorCode, OpenFlags};
use tokio_util::sync::CancellationToken;

/// Default per-Bot preflight deadline in milliseconds (`BOT_SQLITE_PREFLIGHT_TIMEOUT_MS`).
pub const BOT_SQLITE_PREFLIGHT_TIMEOUT_MS: u64 = 5_000;
/// Default bounded concurrency for startup preflight scans (`BOT_SQLITE_PREFLIGHT_CONCURRENCY`).
pub const BOT_SQLITE_PREFLIGHT_CONCURRENCY: usize = 4;
/// Maximum number of quick_check error rows requested (`PRAGMA quick_check(20)`).
pub const BOT_SQLITE_QUICK_CHECK_MAX_ERRORS: u32 = 20;

/// Boxed future helper for custom preflight test overrides.
pub type PreflightFuture = Pin<Box<dyn Future<Output = SqlitePreflightResult> + Send>>;

/// File identity snapshot used to verify a corrupt file was not replaced concurrently before
/// quarantining it (`SessionFileIdentity` in `harness-host.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionFileIdentity {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_ns: i128,
}

/// Read the current identity of `path`, or `Ok(None)` when the file does not exist.
pub fn read_session_file_identity(path: &Path) -> std::io::Result<Option<SessionFileIdentity>> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |dur| i128::try_from(dur.as_nanos()).unwrap_or(i128::MAX));
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt as _;
        (meta.dev(), meta.ino())
    };
    #[cfg(not(unix))]
    let (dev, ino) = (0, 0);
    Ok(Some(SessionFileIdentity { dev, ino, size: meta.len(), mtime_ns }))
}

/// Result of preflighting one Bot `session.sqlite` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqlitePreflightResult {
    /// `PRAGMA quick_check(20)` returned `"ok"` (or the file does not exist yet).
    Ok,
    /// Definite SQLite corruption verdict (`quick_check` failure or `SQLITE_CORRUPT`/`SQLITE_NOTADB`).
    Corrupt { message: String },
    /// Preflight exceeded `timeout_ms`; callers MUST NOT quarantine on timeout.
    Timeout { timeout_ms: u64 },
    /// Non-corruption error (busy, permissions, cancelled, I/O); callers MUST NOT quarantine.
    Error { message: String },
}

impl SqlitePreflightResult {
    /// Whether the check passed cleanly.
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }
}

/// Configuration for off-thread Bot SQLite preflight checks (`SqlitePreflightOptions`).
#[derive(Clone, Default)]
pub struct SqlitePreflightOptions {
    /// Set to `Some(false)` to disable off-thread preflight checks. Defaults to enabled (`true`).
    pub enabled: Option<bool>,
    /// Per-Bot preflight deadline in ms (default [`BOT_SQLITE_PREFLIGHT_TIMEOUT_MS`]).
    pub timeout_ms: Option<u64>,
    /// Maximum concurrent startup preflights (default [`BOT_SQLITE_PREFLIGHT_CONCURRENCY`]).
    pub max_concurrency: Option<usize>,
    /// Optional test override replacing the SQLite `quick_check` execution.
    pub check_override: Option<Arc<dyn Fn(PathBuf) -> PreflightFuture + Send + Sync>>,
}

impl std::fmt::Debug for SqlitePreflightOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlitePreflightOptions")
            .field("enabled", &self.enabled)
            .field("timeout_ms", &self.timeout_ms)
            .field("max_concurrency", &self.max_concurrency)
            .field("check_override", &self.check_override.is_some())
            .finish()
    }
}

/// Whether a `rusqlite::Error` represents definite database corruption (`SQLITE_CORRUPT` or
/// `SQLITE_NOTADB`, or a matching SQLite corruption message).
pub fn is_definite_sqlite_corruption(error: &rusqlite::Error) -> bool {
    if matches!(error.sqlite_error_code(), Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)) {
        return true;
    }
    let lower = error.to_string().to_ascii_lowercase();
    lower.contains("database disk image is malformed")
        || lower.contains("file is not a database")
        || lower.contains("sqlite_corrupt")
        || lower.contains("sqlite_notadb")
}

/// Run `PRAGMA quick_check(20)` synchronously on a read-only connection.
pub fn run_sqlite_quick_check_sync(path: &Path) -> SqlitePreflightResult {
    run_sqlite_quick_check_with_cancel(path, None)
}

/// Cancellable variant of [`run_sqlite_quick_check_sync`]. When `cancel` fires, `sqlite3_interrupt`
/// stops `PRAGMA quick_check` promptly so the blocking thread exits cleanly.
pub fn run_sqlite_quick_check_with_cancel(
    path: &Path,
    cancel: Option<&aiden_fs::sqlite::SqliteCancelHandle>,
) -> SqlitePreflightResult {
    if cancel.is_some_and(aiden_fs::sqlite::SqliteCancelHandle::is_cancelled) {
        return SqlitePreflightResult::Error { message: "SQLite preflight aborted.".to_owned() };
    }
    if !path.exists() {
        return SqlitePreflightResult::Ok;
    }
    struct DetachGuard<'a>(Option<&'a aiden_fs::sqlite::SqliteCancelHandle>);
    impl Drop for DetachGuard<'_> {
        fn drop(&mut self) {
            if let Some(handle) = self.0 {
                handle.detach();
            }
        }
    }
    let _detach = DetachGuard(cancel);

    let conn =
        match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX) {
            Ok(conn) => conn,
            Err(error) if is_definite_sqlite_corruption(&error) => {
                return SqlitePreflightResult::Corrupt { message: error.to_string() };
            }
            Err(error) => return SqlitePreflightResult::Error { message: error.to_string() },
        };
    if let Some(handle) = cancel {
        handle.attach(&conn);
    }

    if let Err(error) = conn.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA busy_timeout = 2000;") {
        return if error.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) {
            SqlitePreflightResult::Error { message: "SQLite preflight aborted.".to_owned() }
        } else if is_definite_sqlite_corruption(&error) {
            SqlitePreflightResult::Corrupt { message: error.to_string() }
        } else {
            SqlitePreflightResult::Error { message: error.to_string() }
        };
    }
    let _ = aiden_fs::sqlite::apply_sqlite_memory_caps(&conn);

    let query = format!("PRAGMA quick_check({BOT_SQLITE_QUICK_CHECK_MAX_ERRORS})");
    let mut stmt = match conn.prepare(&query) {
        Ok(stmt) => stmt,
        Err(error) if error.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) => {
            return SqlitePreflightResult::Error { message: "SQLite preflight aborted.".to_owned() };
        }
        Err(error) if is_definite_sqlite_corruption(&error) => {
            return SqlitePreflightResult::Corrupt { message: error.to_string() };
        }
        Err(error) => return SqlitePreflightResult::Error { message: error.to_string() },
    };

    let rows_result: rusqlite::Result<Vec<String>> =
        stmt.query_map([], |row| row.get::<_, String>(0)).and_then(Iterator::collect);
    match rows_result {
        Ok(rows) => {
            let problems: Vec<String> = rows.into_iter().filter(|line| !line.eq_ignore_ascii_case("ok")).collect();
            if problems.is_empty() {
                SqlitePreflightResult::Ok
            } else {
                SqlitePreflightResult::Corrupt {
                    message: format!("PRAGMA quick_check failed: {}", problems.join("; ")),
                }
            }
        }
        Err(error) if error.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) => {
            SqlitePreflightResult::Error { message: "SQLite preflight aborted.".to_owned() }
        }
        Err(error) if is_definite_sqlite_corruption(&error) => {
            SqlitePreflightResult::Corrupt { message: error.to_string() }
        }
        Err(error) => SqlitePreflightResult::Error { message: error.to_string() },
    }
}

/// Run the SQLite preflight check on a blocking worker thread, bounded by `timeout_ms` and
/// cancellable on host shutdown.
pub async fn preflight_sqlite_file(
    path: PathBuf,
    timeout_ms: u64,
    cancel: CancellationToken,
    override_fn: Option<&Arc<dyn Fn(PathBuf) -> PreflightFuture + Send + Sync>>,
) -> SqlitePreflightResult {
    if cancel.is_cancelled() {
        return SqlitePreflightResult::Error { message: "SQLite preflight aborted.".to_owned() };
    }
    let effective_timeout_ms = timeout_ms.max(1);
    let cancel_handle = aiden_fs::sqlite::SqliteCancelHandle::new();
    let check_fut: PreflightFuture = if let Some(override_fn) = override_fn {
        override_fn(path)
    } else {
        let cancel_for_worker = cancel_handle.clone();
        Box::pin(async move {
            match tokio::task::spawn_blocking(move || {
                run_sqlite_quick_check_with_cancel(&path, Some(&cancel_for_worker))
            })
            .await
            {
                Ok(result) => result,
                Err(error) => SqlitePreflightResult::Error { message: format!("SQLite preflight panicked: {error}") },
            }
        })
    };

    tokio::select! {
        biased;
        () = cancel.cancelled() => {
            cancel_handle.cancel();
            SqlitePreflightResult::Error { message: "SQLite preflight aborted.".to_owned() }
        }
        result = check_fut => result,
        () = tokio::time::sleep(Duration::from_millis(effective_timeout_ms)) => {
            cancel_handle.cancel();
            SqlitePreflightResult::Timeout { timeout_ms: effective_timeout_ms }
        }
    }
}
