//! The codemode half of a task's trigger book: the JSON state a check returns, its run count, its
//! last logs and an MCP event's resume cursor, plus the quiet-check heartbeat that keeps a 15-second
//! watch from rewriting the file on every check (`scheduled-task-triggers-store.ts`
//! `commitCodemodeState`, `getCodemodeState`, `flush`).

use super::{
    BookDocument, Mutation, ScheduledTaskTriggerStore, TaskTriggerRoutine, TriggerBook, lock, same_quiet_book,
};
use crate::trigger::{CODEMODE_MAX_STATE_BYTES, ScheduledTaskTrigger, ScheduledTaskWatchSource};

/// Maximum UTF-8 bytes persisted for a task's most recent codemode logs.
pub const CODEMODE_LAST_LOGS_MAX_BYTES: usize = 4 * 1024;
const EVENT_CURSOR_MAX_CHARS: usize = 512;
/// A quiet check only moves two timestamps; they reach the disk at most this often.
const WATCH_HEARTBEAT_PERSIST_INTERVAL_MS: u64 = 5 * 60_000;

/// The state one check starts from (`CodemodeStateSnapshot`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodemodeStateSnapshot {
    pub state: Option<serde_json::Value>,
    pub runs: u64,
    pub last_logs: Option<String>,
    pub event_cursor: Option<Option<String>>,
}

/// What a check that finished writes (`CodemodeStateCommitPatch`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodemodeStateCommit {
    /// `Some(state)` replaces the saved state (`Some(None)` removes it); `None` keeps it.
    pub state: Option<Option<serde_json::Value>>,
    pub increment_runs: bool,
    pub last_logs: Option<Vec<String>>,
    /// The `mcp_event` resume cursor; `Some(None)` clears it.
    pub event_cursor: Option<Option<String>>,
    /// Skip the commit when the task's trigger, prompt or on/off state changed meanwhile.
    pub expected_revision: Option<u64>,
}

/// One quiet check's timestamps that aren't on disk yet.
#[derive(Debug, Clone)]
pub(super) struct EphemeralCheck {
    fingerprint: String,
    base_last: Option<u64>,
    base_next: Option<u64>,
    last: Option<u64>,
    next: Option<u64>,
}

/// `capUtf8Bytes`: the longest prefix within `max_bytes`, never splitting a character.
pub(super) fn cap_utf8_bytes(text: &str, max_bytes: usize) -> String {
    let mut end = text.len().min(max_bytes);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// `normalizeCodemodeState`: JSON within the state bound.
pub(super) fn codemode_state_fits(value: &serde_json::Value) -> bool {
    serde_json::to_string(value).is_ok_and(|encoded| encoded.len() <= CODEMODE_MAX_STATE_BYTES)
}

/// `normalizeEventCursor`: `null`, or 1 to 512 characters.
pub(super) fn parse_event_cursor(value: Option<&serde_json::Value>) -> Option<Option<String>> {
    match value? {
        serde_json::Value::Null => Some(None),
        serde_json::Value::String(cursor) if cursor_fits(cursor) => Some(Some(cursor.clone())),
        _ => None,
    }
}

fn cursor_fits(cursor: &str) -> bool {
    !cursor.is_empty() && cursor.encode_utf16().count() <= EVENT_CURSOR_MAX_CHARS
}

fn is_heartbeat_only(before: &TriggerBook, after: &TriggerBook) -> bool {
    let (Some(old), Some(new)) = (&before.watch, &after.watch) else { return false };
    let quiet = |result: &Option<String>| result.as_deref() == Some("no_change");
    quiet(&old.last_result)
        && quiet(&new.last_result)
        && !(old.last_check_at.is_some() && new.last_check_at.is_none())
        && !(old.next_check_at.is_some() && new.next_check_at.is_none())
        && same_quiet_book(before, after)
}

impl ScheduledTaskTriggerStore {
    /// The saved codemode state for one task (`getCodemodeState`).
    pub async fn codemode_state(&self, task_id: &str) -> Option<CodemodeStateSnapshot> {
        let routine = self.list(task_id).await?;
        Some(CodemodeStateSnapshot {
            state: routine.codemode_state,
            runs: routine.codemode_runs.unwrap_or(0),
            last_logs: routine.codemode_last_logs,
            event_cursor: routine.event_cursor,
        })
    }

    /// Commits a finished check in one write; `false` when the task is gone or moved on
    /// (`commitCodemodeState`).
    pub async fn commit_codemode_state(&self, task_id: &str, patch: CodemodeStateCommit) -> Result<bool, String> {
        let _guard = self.queue.lock().await;
        let loaded = self.load_locked().await?;
        if !loaded.iter().any(|routine| routine.id == task_id) {
            return Ok(false);
        }
        if let Some(Some(state)) = &patch.state
            && !codemode_state_fits(state)
        {
            return Err("Codemode state must be JSON under 32 KB.".to_owned());
        }
        if let Some(Some(cursor)) = &patch.event_cursor
            && !cursor_fits(cursor)
        {
            return Err("Invalid MCP event cursor.".to_owned());
        }
        let mut stored = self.stored()?;
        let Some(book) = stored.books.get_mut(task_id) else { return Ok(false) };
        if patch.expected_revision.is_some_and(|expected| expected != book.revision) {
            return Ok(false);
        }
        if let Some(state) = patch.state {
            book.codemode_state = state;
        }
        if patch.increment_runs {
            book.codemode_runs = Some(book.codemode_runs.unwrap_or(0).saturating_add(1));
        }
        if let Some(logs) = patch.last_logs {
            book.codemode_last_logs = Some(cap_utf8_bytes(&logs.join("\n"), CODEMODE_LAST_LOGS_MAX_BYTES));
        }
        if let Some(cursor) = patch.event_cursor {
            book.event_cursor = Some(cursor);
        }
        self.save_document(&stored)?;
        Ok(true)
    }

    /// Every enabled codemode watch (`listActiveCodemodeWatches`).
    pub async fn active_codemode_watches(&self) -> Result<Vec<TaskTriggerRoutine>, String> {
        Ok(self
            .try_all()
            .await?
            .into_iter()
            .filter(|routine| {
                routine.enabled
                    && matches!(
                        routine.task.trigger,
                        Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { .. }, .. })
                    )
            })
            .collect())
    }

    /// Every enabled MCP event task (`listActiveMcpEvents`).
    pub async fn active_mcp_events(&self) -> Result<Vec<TaskTriggerRoutine>, String> {
        Ok(self
            .try_all()
            .await?
            .into_iter()
            .filter(|routine| {
                routine.enabled && matches!(routine.task.trigger, Some(ScheduledTaskTrigger::McpEvent { .. }))
            })
            .collect())
    }

    /// Writes the quiet checks' timestamps still in memory (`flush`, at quit).
    pub async fn flush(&self) -> Result<(), String> {
        let _guard = self.queue.lock().await;
        if lock(&self.quiet_checks).is_empty() {
            return Ok(());
        }
        self.load_locked().await?;
        let mut stored = self.stored()?;
        let cached = std::mem::take(&mut *lock(&self.quiet_checks));
        let mut changed = false;
        for (id, check) in cached {
            let Some(book) = stored.books.get_mut(&id) else { continue };
            changed |= overlay(book, &check);
        }
        if changed { self.save_document(&stored) } else { Ok(()) }
    }

    /// Whether `after` is a quiet check that can wait for the next heartbeat write; it is then kept
    /// in memory and overlaid on every read.
    pub(super) fn keep_quiet_check(&self, id: &str, before: &TriggerBook, after: &TriggerBook, now: u64) -> bool {
        let persisted_at = lock(&self.persisted_at)
            .get(id)
            .copied()
            .or_else(|| before.watch.as_ref().and_then(|watch| watch.last_check_at))
            .unwrap_or(0);
        if !is_heartbeat_only(before, after)
            || now < persisted_at
            || now - persisted_at >= WATCH_HEARTBEAT_PERSIST_INTERVAL_MS
        {
            return false;
        }
        let times = |book: &TriggerBook| {
            book.watch.as_ref().map_or((None, None), |watch| (watch.last_check_at, watch.next_check_at))
        };
        let ((base_last, base_next), (last, next)) = (times(before), times(after));
        lock(&self.quiet_checks).insert(
            id.to_owned(),
            EphemeralCheck { fingerprint: after.fingerprint.clone(), base_last, base_next, last, next },
        );
        true
    }

    /// The book with a quiet check's timestamps laid over it (`applyEphemeralWatchCheck`).
    pub(super) fn with_quiet_check(&self, id: &str, book: &TriggerBook) -> TriggerBook {
        let mut checks = lock(&self.quiet_checks);
        let Some(check) = checks.get(id) else { return book.clone() };
        let mut overlaid = book.clone();
        if !overlay(&mut overlaid, check) {
            checks.remove(id);
        }
        overlaid
    }

    /// Forgets the in-memory times of `id`, noting when its book was last written.
    pub(super) fn wrote_book(&self, id: &str, written_at: Option<u64>) {
        lock(&self.quiet_checks).remove(id);
        let mut persisted = lock(&self.persisted_at);
        match written_at {
            Some(at) => persisted.insert(id.to_owned(), at),
            None => persisted.remove(id),
        };
    }

    /// Drops the in-memory times of tasks that are gone.
    pub(super) fn forget_quiet_checks(&self, kept: &BookDocument) {
        lock(&self.quiet_checks).retain(|id, _| kept.contains_key(id));
        lock(&self.persisted_at).retain(|id, _| kept.contains_key(id));
    }

    /// Moves a task's next check without judging its result (`nextCheckAt` only).
    pub(crate) async fn postpone_check(&self, task_id: &str, revision: u64, at: u64) -> Result<(), String> {
        self.mutate(task_id, |fresh| {
            if fresh.revision != revision {
                return Mutation::quiet(());
            }
            fresh.watch.get_or_insert_with(Default::default).next_check_at = Some(at);
            Mutation::persist(())
        })
        .await
        .map(|_| ())
    }
}

fn overlay(book: &mut TriggerBook, check: &EphemeralCheck) -> bool {
    let same_fingerprint = book.fingerprint == check.fingerprint;
    let Some(watch) = book.watch.as_mut() else { return false };
    if !same_fingerprint
        || watch.last_result.as_deref() != Some("no_change")
        || watch.last_check_at != check.base_last
        || watch.next_check_at != check.base_next
    {
        return false;
    }
    if check.last.is_some() {
        watch.last_check_at = check.last;
    }
    if check.next.is_some() {
        watch.next_check_at = check.next;
    }
    true
}
