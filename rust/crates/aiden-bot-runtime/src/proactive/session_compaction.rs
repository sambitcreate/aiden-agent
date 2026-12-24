//! Opt-in throttled idle compaction for Bot `session.sqlite` databases.
//!
//! Port of `main/services/bot-runtime/session-compaction.ts` for Pi Durable schema 3.
//!
//! Runs ONLY while a Bot's harness is closed and idle (zero non-terminal `tasks`, zero `queued` or
//! `placed` `submissions`), re-checking idleness inside `BEGIN IMMEDIATE` on every batch. Prunes
//! strictly:
//! 1. Superseded `document_revisions` rows (`seq < MAX(base seq)`) strictly for documents whose
//!    JSON record declares `history == "latest"`.
//! 2. Oldest `terminal` `tasks` beyond `retain_terminal_tasks` per `conversation_id`, never
//!    deleting tasks referenced by `conversations.owner_task_id`, `documents (scope_kind='task')`,
//!    or child `tasks` (`$.owner.taskId`).
//!
//! Reclaims freed pages via `PRAGMA incremental_vacuum(128)` when `auto_vacuum = INCREMENTAL` (2),
//! and safely converts legacy `auto_vacuum = 0` files offline via `VACUUM INTO` when idle.

use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_fs::sqlite::SqliteCancelHandle;

use rusqlite::{Connection, ErrorCode, OptionalExtension as _, params};
use tokio_util::sync::CancellationToken;

/// Why a compaction batch or run skipped work (`SessionCompactionSkipReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCompactionSkipReason {
    MissingFile,
    MissingTables,
    Busy,
    ActiveWork,
    Aborted,
    NothingToPrune,
}

/// Per-batch compaction options (`SessionCompactionBatchOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCompactionBatchOptions {
    pub batch_size: usize,
    pub retain_terminal_tasks: usize,
}

impl Default for SessionCompactionBatchOptions {
    fn default() -> Self {
        Self { batch_size: 100, retain_terminal_tasks: 50 }
    }
}

/// Multi-batch throttled idle compaction options (`SessionCompactionRunOptions`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionCompactionRunOptions {
    pub batch_size: usize,
    pub retain_terminal_tasks: usize,
    pub max_batches: usize,
    pub min_rest_ms: u64,
    pub max_rest_ms: u64,
    pub rest_multiplier: f64,
    pub convert_legacy_auto_vacuum: bool,
}

impl Default for SessionCompactionRunOptions {
    fn default() -> Self {
        DEFAULT_BOT_IDLE_COMPACTION
    }
}

/// Production default idle compaction policy (`DEFAULT_BOT_IDLE_COMPACTION`).
pub const DEFAULT_BOT_IDLE_COMPACTION: SessionCompactionRunOptions = SessionCompactionRunOptions {
    batch_size: 100,
    retain_terminal_tasks: 50,
    max_batches: 20,
    min_rest_ms: 25,
    max_rest_ms: 2_000,
    rest_multiplier: 3.0,
    convert_legacy_auto_vacuum: true,
};

/// Result of one transactional compaction batch (`SessionCompactionBatchResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCompactionBatchResult {
    pub skipped_reason: Option<SessionCompactionSkipReason>,
    pub pruned_document_revisions: usize,
    pub pruned_terminal_tasks: usize,
    pub rows_pruned: usize,
    pub has_more: bool,
    pub auto_vacuum_mode: i64,
    pub freelist_pages: i64,
    pub reclaimed_pages: i64,
    pub reclaimed_bytes: i64,
}

/// Aggregate result of a throttled idle compaction run (`SessionCompactionRunResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCompactionRunResult {
    pub skipped_reason: Option<SessionCompactionSkipReason>,
    pub batches_run: usize,
    pub pruned_document_revisions: usize,
    pub pruned_terminal_tasks: usize,
    pub rows_pruned: usize,
    pub reclaimed_pages: i64,
    pub reclaimed_bytes: i64,
    pub converted_legacy_auto_vacuum: bool,
    pub aborted: bool,
}

const REQUIRED_TABLES: [&str; 5] = ["conversations", "tasks", "submissions", "documents", "document_revisions"];

fn has_required_tables(conn: &Connection) -> Result<bool, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
         AND name IN ('conversations', 'tasks', 'submissions', 'documents', 'document_revisions')",
    )?;
    let count: i64 = stmt.query_row([], |row| row.get(0))?;
    Ok(count as usize == REQUIRED_TABLES.len())
}

/// Whether `conn` has all Pi Durable tables and zero active/queued work.
pub fn is_session_idle_for_compaction(conn: &Connection) -> Result<bool, rusqlite::Error> {
    if !has_required_tables(conn)? {
        return Ok(false);
    }
    let active_task: Option<i64> =
        conn.query_row("SELECT 1 FROM tasks WHERE status != 'terminal' LIMIT 1", [], |row| row.get(0)).optional()?;
    if active_task.is_some() {
        return Ok(false);
    }
    let active_sub: Option<i64> = conn
        .query_row("SELECT 1 FROM submissions WHERE status IN ('queued', 'placed') LIMIT 1", [], |row| row.get(0))
        .optional()?;
    Ok(active_sub.is_none())
}

fn is_busy_error(error: &rusqlite::Error) -> bool {
    matches!(error.sqlite_error_code(), Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked))
}

fn skipped_batch(reason: SessionCompactionSkipReason) -> SessionCompactionBatchResult {
    SessionCompactionBatchResult {
        skipped_reason: Some(reason),
        pruned_document_revisions: 0,
        pruned_terminal_tasks: 0,
        rows_pruned: 0,
        has_more: false,
        auto_vacuum_mode: 0,
        freelist_pages: 0,
        reclaimed_pages: 0,
        reclaimed_bytes: 0,
    }
}

/// Execute one bounded transactional compaction batch on an idle `session.sqlite` file.
pub fn compact_session_batch(
    file_path: &Path,
    opts: SessionCompactionBatchOptions,
) -> Result<SessionCompactionBatchResult, String> {
    if !file_path.exists() {
        return Ok(skipped_batch(SessionCompactionSkipReason::MissingFile));
    }
    let batch_size = opts.batch_size.max(1) as i64;
    let retain_terminal_tasks = opts.retain_terminal_tasks as i64;

    let conn = match Connection::open(file_path) {
        Ok(conn) => conn,
        Err(error) if is_busy_error(&error) => return Ok(skipped_batch(SessionCompactionSkipReason::Busy)),
        Err(error) => return Err(error.to_string()),
    };
    if let Err(error) = conn.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA busy_timeout = 1000;") {
        return if is_busy_error(&error) {
            Ok(skipped_batch(SessionCompactionSkipReason::Busy))
        } else {
            Err(error.to_string())
        };
    }
    let _ = aiden_fs::sqlite::apply_sqlite_memory_caps(&conn);

    if let Err(error) = conn.execute_batch("BEGIN IMMEDIATE") {
        return if is_busy_error(&error) {
            Ok(skipped_batch(SessionCompactionSkipReason::Busy))
        } else {
            Err(error.to_string())
        };
    }

    let tx_outcome = (|| -> Result<Result<(usize, usize), SessionCompactionSkipReason>, rusqlite::Error> {
        if !has_required_tables(&conn)? {
            return Ok(Err(SessionCompactionSkipReason::MissingTables));
        }
        if !is_session_idle_for_compaction(&conn)? {
            return Ok(Err(SessionCompactionSkipReason::ActiveWork));
        }

        // 1. Prune superseded `document_revisions` strictly for documents with `history == "latest"`.
        let pruned_revisions = conn.execute(
            "DELETE FROM document_revisions
             WHERE rowid IN (
               SELECT r.rowid
               FROM document_revisions r
               JOIN documents d ON d.id = r.document_id
               WHERE json_extract(d.record, '$.history') = 'latest'
                 AND r.seq < COALESCE(
                   (SELECT MAX(r2.seq) FROM document_revisions r2
                    WHERE r2.document_id = r.document_id AND r2.kind = 'base'),
                   -1
                 )
               ORDER BY r.document_id, r.seq
               LIMIT ?1
             )",
            params![batch_size],
        )?;

        // 2. With remaining batch budget, prune oldest unreferenced terminal `tasks` beyond
        // `retain_terminal_tasks` per `conversation_id`.
        let remaining = batch_size.saturating_sub(pruned_revisions as i64);
        let pruned_tasks = if remaining > 0 {
            conn.execute(
                "DELETE FROM tasks
                 WHERE id IN (
                   SELECT candidate.id
                   FROM (
                     SELECT
                       t.id,
                       ROW_NUMBER() OVER (
                         PARTITION BY t.conversation_id
                         ORDER BY t.id DESC
                       ) AS rn
                     FROM tasks t
                     WHERE t.status = 'terminal'
                   ) candidate
                   WHERE candidate.rn > ?1
                     AND NOT EXISTS (
                       SELECT 1 FROM conversations c WHERE c.owner_task_id = candidate.id
                     )
                     AND NOT EXISTS (
                       SELECT 1 FROM documents d
                       WHERE d.scope_kind = 'task' AND d.owner_id = candidate.id
                     )
                     AND NOT EXISTS (
                       SELECT 1 FROM tasks child
                       WHERE CAST(json_extract(child.record, '$.owner.taskId') AS INTEGER) = candidate.id
                     )
                   ORDER BY candidate.id ASC
                   LIMIT ?2
                 )",
                params![retain_terminal_tasks, remaining],
            )?
        } else {
            0
        };

        Ok(Ok((pruned_revisions, pruned_tasks)))
    })();

    let (pruned_revisions, pruned_tasks) = match tx_outcome {
        Ok(Ok(counts)) => {
            if let Err(error) = conn.execute_batch("COMMIT") {
                let _ = conn.execute_batch("ROLLBACK");
                return if is_busy_error(&error) {
                    Ok(skipped_batch(SessionCompactionSkipReason::Busy))
                } else {
                    Err(error.to_string())
                };
            }
            counts
        }
        Ok(Err(skip_reason)) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Ok(skipped_batch(skip_reason));
        }
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return if is_busy_error(&error) {
                Ok(skipped_batch(SessionCompactionSkipReason::Busy))
            } else {
                Err(error.to_string())
            };
        }
    };

    let rows_pruned = pruned_revisions + pruned_tasks;
    let reclamation = aiden_fs::sqlite::reclaim_sqlite_pages_with_stats(&conn);
    let auto_vacuum_mode =
        conn.query_row("PRAGMA auto_vacuum", [], |row| row.get::<_, i64>(0)).unwrap_or(reclamation.auto_vacuum_mode);
    let freelist_pages =
        conn.query_row("PRAGMA freelist_count", [], |row| row.get::<_, i64>(0)).unwrap_or(reclamation.freelist_after);
    let has_more =
        rows_pruned >= batch_size as usize || (auto_vacuum_mode == 2 && freelist_pages > 0 && reclamation.reclaimed);

    Ok(SessionCompactionBatchResult {
        skipped_reason: if rows_pruned == 0 && !reclamation.reclaimed {
            Some(SessionCompactionSkipReason::NothingToPrune)
        } else {
            None
        },
        pruned_document_revisions: pruned_revisions,
        pruned_terminal_tasks: pruned_tasks,
        rows_pruned,
        has_more,
        auto_vacuum_mode,
        freelist_pages,
        reclaimed_pages: reclamation.reclaimed_pages,
        reclaimed_bytes: reclamation.reclaimed_bytes,
    })
}

/// Run throttled multi-batch idle compaction on `file_path`, yielding adaptive rest pauses between
/// batches and cancelling promptly when `cancel` fires.
pub async fn run_session_compaction(
    file_path: PathBuf,
    opts: SessionCompactionRunOptions,
    cancel: CancellationToken,
) -> Result<SessionCompactionRunResult, String> {
    let mut totals = SessionCompactionRunResult {
        skipped_reason: None,
        batches_run: 0,
        pruned_document_revisions: 0,
        pruned_terminal_tasks: 0,
        rows_pruned: 0,
        reclaimed_pages: 0,
        reclaimed_bytes: 0,
        converted_legacy_auto_vacuum: false,
        aborted: false,
    };

    if cancel.is_cancelled() {
        totals.aborted = true;
        totals.skipped_reason = Some(SessionCompactionSkipReason::Aborted);
        return Ok(totals);
    }

    let max_batches = opts.max_batches.max(1);
    let batch_opts = SessionCompactionBatchOptions {
        batch_size: opts.batch_size.max(1),
        retain_terminal_tasks: opts.retain_terminal_tasks,
    };
    let mut last_auto_vacuum_mode = 2_i64;
    let mut last_freelist_pages = 0_i64;

    for _ in 0..max_batches {
        if cancel.is_cancelled() {
            totals.aborted = true;
            if totals.batches_run == 0 {
                totals.skipped_reason = Some(SessionCompactionSkipReason::Aborted);
            }
            return Ok(totals);
        }

        let path = file_path.clone();
        let clock = aiden_core::SystemClock::new();
        let started = aiden_core::Clock::monotonic(&clock);
        let batch = tokio::task::spawn_blocking(move || compact_session_batch(&path, batch_opts))
            .await
            .map_err(|error| error.to_string())??;
        let elapsed_ms = aiden_core::Clock::monotonic(&clock).saturating_sub(started).as_millis() as f64;

        last_auto_vacuum_mode = batch.auto_vacuum_mode;
        last_freelist_pages = batch.freelist_pages;

        if let Some(reason) = batch.skipped_reason
            && reason != SessionCompactionSkipReason::NothingToPrune
        {
            if totals.batches_run == 0 {
                totals.skipped_reason = Some(reason);
            }
            return Ok(totals);
        }

        totals.batches_run += 1;
        totals.pruned_document_revisions += batch.pruned_document_revisions;
        totals.pruned_terminal_tasks += batch.pruned_terminal_tasks;
        totals.rows_pruned += batch.rows_pruned;
        totals.reclaimed_pages += batch.reclaimed_pages;
        totals.reclaimed_bytes += batch.reclaimed_bytes;

        if !batch.has_more {
            break;
        }

        let rest_ms = (elapsed_ms * opts.rest_multiplier.max(0.0)).round() as u64;
        let clamped_rest_ms = rest_ms.clamp(opts.min_rest_ms, opts.max_rest_ms.max(opts.min_rest_ms));
        if clamped_rest_ms > 0 {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    totals.aborted = true;
                    return Ok(totals);
                }
                () = tokio::time::sleep(Duration::from_millis(clamped_rest_ms)) => {}
            }
        }
    }

    if !cancel.is_cancelled()
        && opts.convert_legacy_auto_vacuum
        && last_auto_vacuum_mode == 0
        && (totals.rows_pruned > 0 || last_freelist_pages > 0)
    {
        let path = file_path.clone();
        let cancel_handle = SqliteCancelHandle::new();
        let cancel_for_worker = cancel_handle.clone();
        let mut handle = tokio::task::spawn_blocking(move || {
            let can_convert = |conn: &Connection| is_session_idle_for_compaction(conn).unwrap_or(false);
            aiden_fs::sqlite::convert_sqlite_to_incremental_auto_vacuum_with_cancel(
                &path,
                Some(&can_convert),
                Some(&cancel_for_worker),
            )
        });
        let conversion = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                cancel_handle.cancel();
                totals.aborted = true;
                let _ = handle.await;
                return Ok(totals);
            }
            res = &mut handle => res.map_err(|error| error.to_string())??,
        };
        if conversion.reason == aiden_fs::sqlite::OfflineAutoVacuumConversionReason::Aborted {
            totals.aborted = true;
            return Ok(totals);
        }
        if conversion.converted {
            totals.converted_legacy_auto_vacuum = true;
            totals.reclaimed_bytes += conversion.reclaimed_bytes.unwrap_or(0) as i64;
        }
    }

    if totals.rows_pruned == 0 && totals.reclaimed_pages == 0 && !totals.converted_legacy_auto_vacuum {
        totals.skipped_reason = Some(SessionCompactionSkipReason::NothingToPrune);
    }
    Ok(totals)
}
