//! Bookkeeping for chat tasks that run when something happens, in
//! `<userData>/scheduled-task-triggers.json` (`main/services/scheduled-task-triggers-store.ts`):
//! seen event ids, the last run and today's count, one held event, receipts of accepted events not
//! yet recorded (replayed after a restart) and a watch's check state. The task itself (its trigger,
//! prompt and on/off state) lives in the schedule store; this file only keeps what the shared event
//! core needs to apply its limits.
//!
//! Each trigger task is one routine for the shared event core
//! (`bot-routine-events/dispatcher.ts`, `watch.ts`), keyed by the task's id. Its revision
//! (`updatedAt` for the core) moves only when the trigger, the prompt or the on/off state changes,
//! so a run being recorded never retires a change a watch already saw.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::connector_trigger::TaskConnectorSource;
use crate::trigger::{ConnectorWatchCondition, ScheduledTaskTrigger, ScheduledTaskWatchSource};
use crate::types::{ScheduledTask, ScheduledTaskMode};

mod codemode_state;
pub use codemode_state::{CODEMODE_LAST_LOGS_MAX_BYTES, CodemodeStateCommit, CodemodeStateSnapshot};

/// The bookkeeping file (`SCHEDULED_TASK_TRIGGERS_FILE`).
pub const SCHEDULED_TASK_TRIGGERS_FILE: &str = "scheduled-task-triggers.json";
/// One event's payload bound (`TASK_TRIGGER_PAYLOAD_CHARS`).
pub const TASK_TRIGGER_PAYLOAD_CHARS: usize = crate::trigger::TRIGGER_EVENT_TEXT_CHARS;
/// Seen event ids kept per task (`BOT_ROUTINE_EVENT_LIMITS.seenIds`).
pub const SEEN_EVENT_IDS_MAX: usize = 200;
/// Unfinished run receipts kept (`BOT_EVENT_RUNNING_MAX`).
pub const EVENT_RUNNING_MAX: usize = 4;
/// Drop cards waiting to be shown per task (`DROP_NOTICES_MAX`).
pub const DROP_NOTICES_MAX: usize = 8;
/// Keyed log lines remembered per task (`APPLIED_LOG_KEYS_MAX`).
pub const APPLIED_LOG_KEYS_MAX: usize = 32;
/// The watch snapshot kept for the next diff (`BOT_WATCH_SNAPSHOT_CHARS`).
pub const WATCH_SNAPSHOT_CHARS: usize = 16_000;
/// A link's recent calls kept per task (`SCHEDULED_TASK_LINK_LIMITS.log`).
pub const TASK_LINK_LOG_MAX: usize = 50;
/// A link log preview's bound (`SCHEDULED_TASK_LINK_LIMITS.previewBytes`).
pub const TASK_LINK_PREVIEW_MAX: usize = 2 * 1024;

/// What the day's run count belongs to (`{ key, count }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayCount {
    pub key: String,
    pub count: usize,
}

impl DayCount {
    /// The count for `today`, or a fresh zero count for a new day.
    pub fn count_for(&self, today: &str) -> usize {
        if self.key == today { self.count } else { 0 }
    }
}

/// One accepted event's payload, held or running (`BotEventReceipt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventReceipt {
    pub event_id: String,
    pub payload: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<u32>,
}

/// A change a watch saw and must hand off before its next check (`BotWatchState.pending`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingChange {
    pub event_id: String,
    pub payload: String,
    pub revision: u64,
    pub next_attempt_at: u64,
}

/// A watch's persisted check state (`BotWatchState`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WatchState {
    pub failures: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<PendingChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub same_since: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_check_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_check_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsettled_failure: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connector_baseline: Option<crate::connector_trigger::ConnectorWatchBaseline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connector_item_count: Option<usize>,
}

/// A drop card that still has to be shown (`BotEventDropNotice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropNotice {
    pub id: String,
    /// `retries` (a held payload went past its tries).
    pub reason: String,
    pub held: EventReceipt,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failures: Option<u32>,
}

/// What happened to one call of a task's link (`TaskLinkLogEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLinkLogEntry {
    pub at: u64,
    pub outcome: String,
    pub preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeats: Option<u32>,
}

/// One trigger task's persisted bookkeeping (`TaskTriggerBook`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TriggerBook {
    /// What the revision was taken for: the trigger, prompt and on/off state.
    pub fingerprint: String,
    pub revision: u64,
    pub seen_event_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day: Option<DayCount>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<EventReceipt>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub running: Vec<EventReceipt>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub drop_notices: Vec<DropNotice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<WatchState>,
    pub check_runs: u64,
    /// A link task's token, by hash; the token itself is never stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_hash: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<TaskLinkLogEntry>,
    /// A connected-app task's exact source, set only by a save after Find sources.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connector: Option<TaskConnectorSource>,
    /// A save added or changed the link's signature header: the link needs rotating.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_new_link: bool,
    /// Keys of log lines already written by a write that may be retried.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub applied_log_keys: Vec<String>,
    /// JSON state kept across codemode watch and MCP event runs (up to 32 KiB).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codemode_state: Option<serde_json::Value>,
    /// Finished codemode runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codemode_runs: Option<u64>,
    /// The latest codemode run's logs (up to 4 KiB).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codemode_last_logs: Option<String>,
    /// Where an `mcp_event` subscription resumes; `Some(None)` is a saved `null`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_cursor: Option<Option<String>>,
}

/// A trigger task as the shared event core sees it (`TaskTriggerRoutine`).
#[derive(Debug, Clone)]
pub struct TaskTriggerRoutine {
    pub id: String,
    pub name: String,
    pub prompt: String,
    /// The saved task this routine stands for.
    pub task: ScheduledTask,
    /// `updatedAt` for the core: the book's revision.
    pub revision: u64,
    /// The routine runs: the task is on and, for a connected app, its source is bound.
    pub enabled: bool,
    pub seen_event_ids: Vec<String>,
    pub last_run_at: Option<u64>,
    pub day: Option<DayCount>,
    pub held: Option<EventReceipt>,
    pub running: Vec<EventReceipt>,
    pub drop_notices: Vec<DropNotice>,
    pub watch: Option<WatchState>,
    /// Script checks that finished so far (`AIDEN_CHECK_RUNS`).
    pub check_runs: u64,
    pub connector_source: Option<TaskConnectorSource>,
    /// The codemode fields change only through [`ScheduledTaskTriggerStore::commit_codemode_state`].
    pub codemode_state: Option<serde_json::Value>,
    pub codemode_runs: Option<u64>,
    pub codemode_last_logs: Option<String>,
    pub event_cursor: Option<Option<String>>,
}

/// A change the caller applies to one routine (`mutate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mutation<T> {
    pub result: T,
    /// Whether the change is written to the book (a read that decides "no change" doesn't).
    pub persist: bool,
}

impl<T> Mutation<T> {
    /// Answer without writing.
    pub fn quiet(result: T) -> Self {
        Self { result, persist: false }
    }

    /// Answer and write the routine's book.
    pub fn persist(result: T) -> Self {
        Self { result, persist: true }
    }
}

/// Read-modify-write persistence for the bookkeeping document (`DataStore`).
pub trait TriggerBookPersistence: Send + Sync {
    fn load(&self) -> serde_json::Value;
    /// [`Self::load`] with a failed read reported, so a file that can't be read is never replaced.
    fn try_load(&self) -> Result<serde_json::Value, String> {
        Ok(self.load())
    }
    fn save(&self, document: &serde_json::Value) -> Result<(), String>;
}

/// In-memory persistence (tests).
#[derive(Debug, Default)]
pub struct MemoryTriggerBookPersistence {
    document: Mutex<serde_json::Value>,
}

impl MemoryTriggerBookPersistence {
    /// Start with a document (`{ version: 1, tasks: {} }` when absent).
    pub fn new(document: serde_json::Value) -> Self {
        Self { document: Mutex::new(document) }
    }

    /// The document as last saved.
    pub fn snapshot(&self) -> serde_json::Value {
        self.document.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl TriggerBookPersistence for MemoryTriggerBookPersistence {
    fn load(&self) -> serde_json::Value {
        self.snapshot()
    }

    fn save(&self, document: &serde_json::Value) -> Result<(), String> {
        *self.document.lock().unwrap_or_else(PoisonError::into_inner) = document.clone();
        Ok(())
    }
}

/// `<userData>/scheduled-task-triggers.json` through the shared `DataStore` (TS
/// `new DataStore(SCHEDULED_TASK_TRIGGERS_FILE, { version: 1, tasks: {} })`): published atomically,
/// and a file that doesn't parse is kept aside (`.invalid-…`) before the first write replaces it.
pub struct FileTriggerBookPersistence {
    path: PathBuf,
    data: aiden_fs::store::DataStore<serde_json::Value>,
}

impl std::fmt::Debug for FileTriggerBookPersistence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileTriggerBookPersistence").field("path", &self.path).finish_non_exhaustive()
    }
}

impl FileTriggerBookPersistence {
    /// The file at `profile_dir`.
    pub fn open(profile_dir: &Path) -> Self {
        Self {
            path: profile_dir.join(SCHEDULED_TASK_TRIGGERS_FILE),
            data: aiden_fs::store::DataStore::at(
                SCHEDULED_TASK_TRIGGERS_FILE,
                empty_document(),
                profile_dir.to_path_buf(),
                aiden_fs::store::DataStoreOptions::default(),
            ),
        }
    }

    /// The file path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn empty_document() -> serde_json::Value {
    serde_json::json!({ "version": 1, "tasks": {} })
}

impl TriggerBookPersistence for FileTriggerBookPersistence {
    fn load(&self) -> serde_json::Value {
        self.data.load().unwrap_or_else(|_| empty_document())
    }

    fn try_load(&self) -> Result<serde_json::Value, String> {
        self.data.load().map_err(|error| error.to_string())
    }

    fn save(&self, document: &serde_json::Value) -> Result<(), String> {
        self.data.save(document.clone(), &|| true).map_err(|error| error.to_string())
    }
}

/// What the store reads and changes on the schedule store (`ScheduledTaskTriggerStoreDependencies`).
#[async_trait]
pub trait TriggerBookTasks: Send + Sync {
    /// Every saved task; trigger tasks of the person's own (no Bot) become routines.
    async fn list(&self) -> Vec<ScheduledTask>;
    /// The event core turned a routine off: the task pauses.
    async fn pause(&self, task_id: &str, reason: &str, after_failures: bool) -> Result<(), String>;
    /// A task stopped being a link or script task, or lost its trigger.
    fn released(&self, task_id: &str) {
        let _ = task_id;
    }
}

type NowFn = Arc<dyn Fn() -> u64 + Send + Sync>;
type Tasks = Arc<dyn TriggerBookTasks>;

/// The persisted bookkeeping store (`createScheduledTaskTriggerStore`).
pub struct ScheduledTaskTriggerStore {
    persistence: Arc<dyn TriggerBookPersistence>,
    tasks: Tasks,
    now: NowFn,
    /// One change at a time across the file; every routine shares it.
    queue: tokio::sync::Mutex<()>,
    /// Link token hashes to task ids, kept from the saved bookkeeping so an unknown token is
    /// answered without reading the tasks or writing the file.
    token_index: Mutex<Option<HashMap<String, String>>>,
    /// Quiet checks' timestamps not written yet, and when each book was last written.
    quiet_checks: Mutex<HashMap<String, codemode_state::EphemeralCheck>>,
    persisted_at: Mutex<HashMap<String, u64>>,
}

/// The document as stored, with its parsed books; fields this app doesn't know stay.
struct StoredBooks {
    document: serde_json::Map<String, serde_json::Value>,
    books: BookDocument,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether two books differ in nothing but the watch's check times.
fn same_quiet_book(before: &TriggerBook, after: &TriggerBook) -> bool {
    let strip = |book: &TriggerBook| {
        let mut book = book.clone();
        if let Some(watch) = book.watch.as_mut() {
            watch.last_check_at = None;
            watch.next_check_at = None;
        }
        book
    };
    strip(before) == strip(after)
}

impl ScheduledTaskTriggerStore {
    /// Build the store over its persistence and the saved tasks.
    pub fn new(persistence: Arc<dyn TriggerBookPersistence>, tasks: Tasks, now: NowFn) -> Self {
        Self {
            persistence,
            tasks,
            now,
            queue: tokio::sync::Mutex::new(()),
            token_index: Mutex::new(None),
            quiet_checks: Mutex::default(),
            persisted_at: Mutex::default(),
        }
    }

    /// The task id a link token belongs to, from the in-memory index only (the file is read once,
    /// read-only, to build it); compared by hash in constant time. Never reads the tasks, never
    /// writes.
    pub async fn token_task(&self, token: &str) -> Option<String> {
        let valid = (20..=100).contains(&token.len())
            && token.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
        if !valid {
            return None;
        }
        let hash = hash_task_link_token(token);
        let mut slot = self.token_index.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(index_from(&book_document(&self.persistence.load())));
        }
        let mut found = None;
        if let Some(index) = slot.as_ref() {
            for (known, task_id) in index {
                if same_hash(known, &hash) {
                    found = Some(task_id.clone());
                }
            }
        }
        found
    }

    /// The link task a token opens, disabled tasks too. Read-only: the routine is built from the
    /// saved task and its book as `load()` would reconcile it, without writing.
    pub async fn find_by_token(&self, token: &str) -> Option<TaskTriggerRoutine> {
        let id = self.token_task(token).await?;
        let hash = hash_task_link_token(token);
        let task = self.tasks.list().await.into_iter().find(|candidate| candidate.id == id)?;
        if !is_trigger_task(&task) || !matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. })) {
            return None;
        }
        let stored = book_document(&self.persistence.load());
        let book = reconcile_task_trigger_book(stored.get(&id), &task, self.now_ms());
        let token_hash = book.token_hash.clone()?;
        same_hash(&token_hash, &hash).then(|| routine_of(task, &book))
    }

    fn now_ms(&self) -> u64 {
        (self.now)()
    }

    /// Every trigger task's routine, for the watches and replay (`all`).
    pub async fn all(&self) -> Vec<TaskTriggerRoutine> {
        let _guard = self.queue.lock().await;
        self.load_locked().await.unwrap_or_default()
    }

    /// [`Self::all`] with a failed read reported instead of read as "no routines" (a failed read
    /// is retried later, never taken to mean the event is settled).
    pub async fn try_all(&self) -> Result<Vec<TaskTriggerRoutine>, String> {
        let _guard = self.queue.lock().await;
        self.load_locked().await
    }

    /// The routine for one task (`list`).
    pub async fn list(&self, task_id: &str) -> Option<TaskTriggerRoutine> {
        self.all().await.into_iter().find(|routine| routine.id == task_id)
    }

    /// Read-modify-write one task's bookkeeping. A change that turns the routine off (three failed
    /// checks) pauses the task itself, since its trigger is the only thing that runs it.
    pub async fn mutate<T>(
        &self,
        task_id: &str,
        change: impl FnOnce(&mut TaskTriggerRoutine) -> Mutation<T>,
    ) -> Result<Option<T>, String> {
        let _guard = self.queue.lock().await;
        let mut routines = self.load_locked().await?;
        let Some(routine) = routines.iter_mut().find(|routine| routine.id == task_id) else {
            return Ok(None);
        };
        let was_enabled = routine.enabled;
        let mutation = change(routine);
        if !mutation.persist {
            return Ok(Some(mutation.result));
        }
        let mut fingerprint = None;
        if was_enabled && !routine.enabled {
            let reason = routine.watch.as_ref().and_then(|watch| watch.last_error.clone()).unwrap_or_default();
            let after_failures = routine.watch.as_ref().is_some_and(|watch| watch.failures >= 3);
            let paused_task = ScheduledTask { enabled: false, ..routine.task.clone() };
            self.tasks.pause(task_id, &reason, after_failures).await?;
            // The pause is part of this change: same revision, so the work it held stays tied to it.
            fingerprint = Some(fingerprint_of(&paused_task));
        }
        let mut stored = self.stored()?;
        let Some(base) = stored.books.get_mut(task_id) else { return Ok(Some(mutation.result)) };
        let mut book = book_of(routine, base);
        let paused = fingerprint.is_some();
        if let Some(fingerprint) = fingerprint {
            book.fingerprint = fingerprint;
        }
        let now = self.now_ms();
        if !paused && self.keep_quiet_check(task_id, base, &book, now) {
            return Ok(Some(mutation.result));
        }
        let watched = book.watch.is_some();
        *base = book;
        self.save_document(&stored)?;
        self.wrote_book(task_id, watched.then_some(now));
        Ok(Some(mutation.result))
    }

    /// A new link replaces the old one at once; `None` leaves the task with no link (`setTokenHash`).
    pub async fn set_token_hash(&self, task_id: &str, token_hash: Option<String>) -> bool {
        let _guard = self.queue.lock().await;
        let Ok(routines) = self.load_locked().await else { return false };
        let Some(routine) = routines.iter().find(|routine| routine.id == task_id) else { return false };
        if !matches!(routine.task.trigger, Some(ScheduledTaskTrigger::Webhook { .. })) {
            return false;
        }
        let Ok(mut stored) = self.stored() else { return false };
        let Some(book) = stored.books.get_mut(task_id) else { return false };
        book.token_hash = token_hash;
        book.needs_new_link = false;
        if self.save_document(&stored).is_err() {
            return false;
        }
        *lock(&self.token_index) = Some(index_from(&stored.books));
        true
    }

    /// The link's recent calls, newest first, whether it has a link at all and whether it needs a
    /// new one. Read-only: an open task panel polls it (`linkState`).
    pub async fn link_state(&self, task_id: &str) -> Option<LinkState> {
        let tasks = self.tasks.list().await;
        let task = tasks.into_iter().find(|task| task.id == task_id)?;
        if !is_trigger_task(&task) {
            return None;
        }
        let book = book_document(&self.persistence.load()).get(task_id).cloned();
        let has_link = matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. }))
            && book.as_ref().is_some_and(|book| book.token_hash.is_some());
        Some(LinkState {
            has_link,
            needs_new_link: has_link && book.as_ref().is_some_and(|book| book.needs_new_link),
            log: book.map(|book| book.log.into_iter().rev().collect()).unwrap_or_default(),
        })
    }

    /// Adds a line to the link's recent calls (`appendLog`).
    pub async fn append_log(
        &self,
        task_id: &str,
        entry: TaskLinkLogEntry,
        options: AppendLogOptions,
    ) -> Result<(), String> {
        let _guard = self.queue.lock().await;
        let mut stored = self.stored()?;
        let Some(book) = stored.books.get_mut(task_id) else { return Ok(()) };
        let keys = book.applied_log_keys.clone();
        if let Some(key) = &options.key {
            if keys.iter().any(|existing| existing == key) {
                return Ok(());
            }
            if keys.len() >= APPLIED_LOG_KEYS_MAX {
                return Err("Too many log lines are waiting to be confirmed; this one is tried again later.".into());
            }
        }
        let mut log = book.log.clone();
        if options.coalesce
            && let Some(last) = log.last_mut()
            && last.outcome == entry.outcome
            && entry.at.saturating_sub(last.at) < 60_000
        {
            last.repeats = Some(last.repeats.unwrap_or(0) + 1);
        } else {
            log.push(entry);
        }
        if log.len() > TASK_LINK_LOG_MAX {
            log.drain(..log.len() - TASK_LINK_LOG_MAX);
        }
        book.log = log;
        if let Some(key) = options.key {
            book.applied_log_keys = keys.into_iter().chain(std::iter::once(key)).collect();
        }
        self.save_document(&stored)
    }

    /// A save after Find sources binds the task's exact source. A new source starts over: a fresh
    /// baseline, checked right away (`setConnectorSource`).
    pub async fn set_connector_source(&self, task_id: &str, source: TaskConnectorSource) -> bool {
        let _guard = self.queue.lock().await;
        let Ok(routines) = self.load_locked().await else { return false };
        let Some(routine) = routines.iter().find(|routine| routine.id == task_id) else { return false };
        if !matches!(routine.task.trigger, Some(ScheduledTaskTrigger::Connector { .. })) {
            return false;
        }
        let Ok(mut stored) = self.stored() else { return false };
        let Some(book) = stored.books.get_mut(task_id) else { return false };
        book.held = None;
        book.running.clear();
        book.connector = Some(source);
        book.watch = Some(WatchState { next_check_at: Some(self.now_ms()), ..WatchState::default() });
        if self.save_document(&stored).is_err() {
            return false;
        }
        self.wrote_book(task_id, None);
        true
    }

    /// One more finished script check, for `AIDEN_CHECK_RUNS` (`countCheckRun`).
    pub async fn count_check_run(&self, task_id: &str) {
        let _guard = self.queue.lock().await;
        let Ok(mut stored) = self.stored() else { return };
        let Some(book) = stored.books.get_mut(task_id) else { return };
        book.check_runs = book.check_runs.saturating_add(1);
        drop(self.save_document(&stored));
    }

    /// The document as it is on disk now.
    fn stored(&self) -> Result<StoredBooks, String> {
        let document = match self.persistence.try_load()? {
            serde_json::Value::Object(document) => document,
            _ => serde_json::Map::new(),
        };
        let books = books_in(&document);
        Ok(StoredBooks { document, books })
    }

    /// Reconciles every trigger task's book with the saved tasks and drops what belongs to no task;
    /// the file is written only when that changed something.
    async fn load_locked(&self) -> Result<Vec<TaskTriggerRoutine>, String> {
        let mut stored = self.stored()?;
        let now = self.now_ms();
        let tasks: Vec<ScheduledTask> = self.tasks.list().await.into_iter().filter(is_trigger_task).collect();
        let mut changed = stored.document.get("version").and_then(serde_json::Value::as_u64) != Some(1);
        let mut next = BookDocument::default();
        let mut routines = Vec::with_capacity(tasks.len());
        let mut released = Vec::new();
        for task in tasks {
            let previous = stored.books.get(&task.id);
            let checked = previous.map(|book| self.with_quiet_check(&task.id, book));
            let book = reconcile_task_trigger_book(checked.as_ref(), &task, now);
            let kept = previous.filter(|previous| previous.fingerprint == book.fingerprint);
            if let Some(previous) = previous
                && kept.is_none()
            {
                let before = parse_fingerprint(&previous.fingerprint);
                let link_gone =
                    before.trigger_kind.as_deref() == Some("webhook") && book_kind(&task.trigger) != Some("webhook");
                let script_gone = before.watch_source_type.as_deref() == Some("script")
                    && !matches!(
                        task.trigger,
                        Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. })
                    );
                if link_gone || script_gone {
                    released.push(task.id.clone());
                }
                self.wrote_book(&task.id, None);
            }
            changed |= kept.is_none();
            // Timestamps that are only in memory stay off the disk.
            next.insert(task.id.clone(), kept.cloned().unwrap_or_else(|| book.clone()));
            routines.push(routine_of(task, &book));
        }
        let raw_ids = stored.document.get("tasks").and_then(serde_json::Value::as_object);
        changed |= raw_ids.is_some_and(|tasks| tasks.keys().any(|id| !next.contains_key(id)));
        for (id, book) in stored.books.iter().filter(|(id, _)| !next.contains_key(*id)) {
            let before = parse_fingerprint(&book.fingerprint);
            if before.trigger_kind.as_deref() == Some("webhook")
                || before.watch_source_type.as_deref() == Some("script")
            {
                released.push(id.clone());
            }
        }
        self.forget_quiet_checks(&next);
        *lock(&self.token_index) = Some(index_from(&next));
        if changed {
            stored.books = next;
            self.save_document(&stored)?;
        }
        for id in released {
            self.tasks.released(&id);
        }
        Ok(routines)
    }

    fn save_document(&self, stored: &StoredBooks) -> Result<(), String> {
        let tasks = stored
            .books
            .iter()
            .map(|(id, book)| (id.clone(), serde_json::to_value(book).unwrap_or_default()))
            .collect::<serde_json::Map<String, serde_json::Value>>();
        let mut document = stored.document.clone();
        document.insert("version".to_owned(), 1.into());
        document.insert("tasks".to_owned(), serde_json::Value::Object(tasks));
        self.persistence.save(&serde_json::Value::Object(document))
    }
}

/// A link's recent-call state (`linkState`'s answer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkState {
    pub has_link: bool,
    pub needs_new_link: bool,
    pub log: Vec<TaskLinkLogEntry>,
}

/// `appendLog`'s options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppendLogOptions {
    /// A refused call refused the same way as the newest entry within a minute only counts on it.
    pub coalesce: bool,
    /// A line already written under this key adds nothing.
    pub key: Option<String>,
}

type BookDocument = BTreeMap<String, TriggerBook>;

/// The stored books (`books(draft)`), read only from the document's `tasks` object.
fn book_document(document: &serde_json::Value) -> BookDocument {
    document.as_object().map(books_in).unwrap_or_default()
}

fn books_in(document: &serde_json::Map<String, serde_json::Value>) -> BookDocument {
    let Some(tasks) = document.get("tasks").and_then(serde_json::Value::as_object) else {
        return BookDocument::new();
    };
    tasks.iter().filter_map(|(id, value)| parse_book(value).map(|book| (id.clone(), book))).collect()
}

/// `isTriggerTask`: a saved task of the person's own with a trigger, in LLM mode.
pub fn is_trigger_task(task: &ScheduledTask) -> bool {
    task.trigger.is_some() && task.bot_id.is_none() && task.mode == ScheduledTaskMode::Llm
}

fn book_kind(trigger: &Option<ScheduledTaskTrigger>) -> Option<&'static str> {
    match trigger {
        Some(ScheduledTaskTrigger::Watch { .. }) => Some("watch"),
        Some(ScheduledTaskTrigger::Webhook { .. }) => Some("webhook"),
        Some(ScheduledTaskTrigger::Connector { .. }) => Some("connector"),
        Some(ScheduledTaskTrigger::McpEvent { .. }) => Some("mcp_event"),
        None => None,
    }
}

/// `triggerFingerprint`: the trigger, prompt, on/off state, reviewed bindings and expiry.
pub fn fingerprint_of(task: &ScheduledTask) -> String {
    let mut value = serde_json::Map::new();
    value.insert("trigger".into(), serde_json::to_value(&task.trigger).unwrap_or_default());
    value.insert("prompt".into(), serde_json::Value::String(task.prompt.clone().unwrap_or_default()));
    value.insert("enabled".into(), serde_json::Value::Bool(task.enabled));
    if let Some(binding) = &task.script_binding {
        value.insert("scriptBinding".into(), serde_json::to_value(binding).unwrap_or_default());
    }
    if let Some(binding) = &task.codemode_binding {
        value.insert("codemodeBinding".into(), serde_json::to_value(binding).unwrap_or_default());
    }
    if let Some(expires_at) = task.expires_at {
        value.insert("expiresAt".into(), expires_at.into());
    }
    serde_json::Value::Object(value).to_string()
}

#[derive(Debug, Default)]
struct ParsedFingerprint {
    trigger_kind: Option<String>,
    watch_source_type: Option<String>,
    signature_header: Option<String>,
    prompt: String,
    enabled: Option<bool>,
}

/// `parseFingerprint`: the parts reconciliation compares, without trusting the rest.
fn parse_fingerprint(value: &str) -> ParsedFingerprint {
    let Ok(serde_json::Value::Object(object)) = serde_json::from_str::<serde_json::Value>(value) else {
        return ParsedFingerprint::default();
    };
    let trigger =
        object.get("trigger").and_then(|trigger| serde_json::from_value::<ScheduledTaskTrigger>(trigger.clone()).ok());
    let (trigger_kind, watch_source_type, signature_header) = match &trigger {
        Some(ScheduledTaskTrigger::Watch { source, .. }) => (
            Some("watch".to_owned()),
            Some(
                match source {
                    ScheduledTaskWatchSource::Url { .. } => "url",
                    ScheduledTaskWatchSource::Script { .. } => "script",
                    ScheduledTaskWatchSource::Codemode { .. } => "codemode",
                }
                .to_owned(),
            ),
            None,
        ),
        Some(ScheduledTaskTrigger::Webhook { signature_header, .. }) => {
            (Some("webhook".to_owned()), None, signature_header.clone())
        }
        Some(ScheduledTaskTrigger::Connector { .. }) => (Some("connector".to_owned()), None, None),
        Some(ScheduledTaskTrigger::McpEvent { .. }) => (Some("mcp_event".to_owned()), None, None),
        None => (None, None, None),
    };
    ParsedFingerprint {
        trigger_kind,
        watch_source_type,
        signature_header,
        prompt: object.get("prompt").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned(),
        enabled: object.get("enabled").and_then(serde_json::Value::as_bool),
    }
}

/// `sourceKey`: what decides "a changed source starts over" (labels never do).
fn source_key(trigger: Option<&ScheduledTaskTrigger>) -> String {
    match trigger {
        Some(ScheduledTaskTrigger::Watch { source, .. }) => serde_json::json!(["watch", source]).to_string(),
        Some(ScheduledTaskTrigger::Connector { condition, source, .. }) => {
            serde_json::json!(["connector", condition, source]).to_string()
        }
        Some(ScheduledTaskTrigger::Webhook { .. }) => serde_json::json!(["webhook"]).to_string(),
        Some(ScheduledTaskTrigger::McpEvent { server_id, event, resource_uri, args, code }) => {
            serde_json::json!(["mcp_event", server_id, event, resource_uri, args, code]).to_string()
        }
        None => serde_json::Value::Null.to_string(),
    }
}

fn is_codemode_watch(trigger: Option<&ScheduledTaskTrigger>) -> bool {
    matches!(trigger, Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { .. }, .. }))
}

/// How often a trigger that checks does so (`watchIntervalMs`).
pub fn watch_interval_ms(trigger: Option<&ScheduledTaskTrigger>) -> Option<u64> {
    match trigger? {
        ScheduledTaskTrigger::Watch { every_seconds: Some(seconds), .. } => Some(u64::from(*seconds) * 1_000),
        ScheduledTaskTrigger::Watch { every_minutes, .. } | ScheduledTaskTrigger::Connector { every_minutes, .. } => {
            Some(u64::from(*every_minutes) * 60_000)
        }
        _ => None,
    }
}

fn same_condition_kind(left: &ConnectorWatchCondition, right: &ConnectorWatchCondition) -> bool {
    std::mem::discriminant(left) == std::mem::discriminant(right)
}

/// The bookkeeping for a task as saved now. A new trigger task starts with a check due right away.
/// A changed source starts over with a fresh baseline; a changed prompt retires what was queued for
/// the old one; turning the task back on clears the failure count and checks soon; any other change
/// keeps queued work, re-stamped with the new revision (`reconcileTaskTriggerBook`).
pub fn reconcile_task_trigger_book(book: Option<&TriggerBook>, task: &ScheduledTask, now: u64) -> TriggerBook {
    let fingerprint = fingerprint_of(task);
    let Some(book) = book else {
        return TriggerBook {
            fingerprint,
            revision: now,
            watch: Some(WatchState { next_check_at: Some(now), ..WatchState::default() }),
            ..TriggerBook::default()
        };
    };
    if book.fingerprint == fingerprint {
        return book.clone();
    }
    let before = parse_fingerprint(&book.fingerprint);
    let revision = now.max(book.revision.saturating_add(1));
    let mut next = TriggerBook { fingerprint, revision, ..book.clone() };
    let mut watch = book.watch.clone().unwrap_or_default();
    if before.trigger_kind.as_deref() == Some("webhook")
        && matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. }))
        && book.token_hash.is_some()
        && let Some(ScheduledTaskTrigger::Webhook { signature_header: Some(header), .. }) = &task.trigger
        && before.signature_header.as_deref() != Some(header.as_str())
    {
        next.needs_new_link = true;
    }
    let before_trigger = serde_json::from_str::<serde_json::Value>(&book.fingerprint)
        .ok()
        .and_then(|value| value.get("trigger").cloned())
        .and_then(|value| serde_json::from_value::<ScheduledTaskTrigger>(value).ok());
    if source_key(before_trigger.as_ref()) != source_key(task.trigger.as_ref()) {
        let unsettled = watch.unsettled_failure || watch.failures > 0 || watch.last_result.as_deref() == Some("error");
        next.watch = Some(WatchState {
            failures: 0,
            next_check_at: Some(now),
            unsettled_failure: unsettled,
            ..WatchState::default()
        });
        next.check_runs = 0;
        next.held = None;
        next.running.clear();
        if !matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. })) {
            next.token_hash = None;
            next.log.clear();
            next.applied_log_keys.clear();
            next.needs_new_link = false;
        }
        // A connected-app source stays bound through filter edits; switching between Mail and
        // Calendar needs a new one from Find sources.
        let keeps_connector = match (&task.trigger, before_trigger.as_ref()) {
            (
                Some(ScheduledTaskTrigger::Connector { condition, .. }),
                Some(ScheduledTaskTrigger::Connector { condition: before_condition, .. }),
            ) => same_condition_kind(condition, before_condition),
            _ => false,
        };
        if !keeps_connector {
            next.connector = None;
        }
        let same_mcp_target = match (&task.trigger, before_trigger.as_ref()) {
            (
                Some(ScheduledTaskTrigger::McpEvent { server_id, event, resource_uri, .. }),
                Some(ScheduledTaskTrigger::McpEvent {
                    server_id: before_server,
                    event: before_event,
                    resource_uri: before_uri,
                    ..
                }),
            ) => server_id == before_server && event == before_event && resource_uri == before_uri,
            _ => false,
        };
        if !same_mcp_target {
            next.event_cursor = None;
        }
        // An edited check of the same kind keeps its state.
        if !same_mcp_target && !(is_codemode_watch(before_trigger.as_ref()) && is_codemode_watch(task.trigger.as_ref()))
        {
            next.codemode_state = None;
            next.codemode_runs = None;
            next.codemode_last_logs = None;
        }
        return next;
    }
    if let (Some(before_every), Some(every)) =
        (watch_interval_ms(before_trigger.as_ref()), watch_interval_ms(task.trigger.as_ref()))
        && before_every != every
    {
        watch.next_check_at = Some(watch.last_check_at.unwrap_or(now) + every);
    }
    if before.enabled == Some(false) && task.enabled {
        watch.failures = 0;
        watch.next_check_at = Some(now);
    }
    if before.prompt != task.prompt.clone().unwrap_or_default() {
        watch.pending = None;
        next.held = None;
        next.running.clear();
    } else {
        if let Some(pending) = watch.pending.as_mut()
            && pending.revision == book.revision
        {
            pending.revision = revision;
        }
        if let Some(held) = next.held.as_mut()
            && held.watch_revision == Some(book.revision)
        {
            held.watch_revision = Some(revision);
        }
        for receipt in next.running.iter_mut() {
            if receipt.watch_revision == Some(book.revision) {
                receipt.watch_revision = Some(revision);
            }
        }
    }
    next.watch = Some(watch);
    next
}

/// `routineOf`: the trigger task as the shared event core sees it.
fn routine_of(task: ScheduledTask, book: &TriggerBook) -> TaskTriggerRoutine {
    let connector_trigger = matches!(task.trigger, Some(ScheduledTaskTrigger::Connector { .. }));
    TaskTriggerRoutine {
        id: task.id.clone(),
        name: task.name.clone(),
        prompt: task.prompt.clone().unwrap_or_default(),
        enabled: task.enabled && (!connector_trigger || book.connector.is_some()),
        revision: book.revision,
        seen_event_ids: book.seen_event_ids.clone(),
        last_run_at: book.last_run_at,
        day: book.day.clone(),
        held: book.held.clone(),
        running: book.running.clone(),
        drop_notices: book.drop_notices.clone(),
        watch: book.watch.clone(),
        check_runs: book.check_runs,
        connector_source: book.connector.clone(),
        codemode_state: book.codemode_state.clone(),
        codemode_runs: book.codemode_runs,
        codemode_last_logs: book.codemode_last_logs.clone(),
        event_cursor: book.event_cursor.clone(),
        task,
    }
}

/// `bookOf`: the routine's book, with the fields only their own methods change taken from `base`.
fn book_of(routine: &TaskTriggerRoutine, base: &TriggerBook) -> TriggerBook {
    let mut seen = routine.seen_event_ids.clone();
    if seen.len() > SEEN_EVENT_IDS_MAX {
        seen.drain(..seen.len() - SEEN_EVENT_IDS_MAX);
    }
    let mut running = routine.running.clone();
    if running.len() > EVENT_RUNNING_MAX {
        running.drain(..running.len() - EVENT_RUNNING_MAX);
    }
    let mut notices = routine.drop_notices.clone();
    if notices.len() > DROP_NOTICES_MAX {
        notices.drain(..notices.len() - DROP_NOTICES_MAX);
    }
    let applied_log_keys = base
        .applied_log_keys
        .iter()
        .filter(|key| notices.iter().any(|notice| format!("{}:log", notice.id) == **key))
        .cloned()
        .collect();
    TriggerBook {
        fingerprint: base.fingerprint.clone(),
        revision: base.revision,
        seen_event_ids: seen,
        last_run_at: routine.last_run_at,
        day: routine.day.clone(),
        held: routine.held.clone(),
        running,
        drop_notices: notices,
        watch: routine.watch.clone(),
        check_runs: routine.check_runs,
        token_hash: base.token_hash.clone(),
        log: base.log.clone(),
        connector: base.connector.clone(),
        needs_new_link: base.needs_new_link,
        applied_log_keys,
        codemode_state: base.codemode_state.clone(),
        codemode_runs: base.codemode_runs,
        codemode_last_logs: base.codemode_last_logs.clone(),
        event_cursor: base.event_cursor.clone(),
    }
}

type JsonRow = serde_json::Map<String, serde_json::Value>;

/// TS `finite`: a safe non-negative integer.
fn finite(value: Option<&serde_json::Value>) -> Option<u64> {
    value.and_then(serde_json::Value::as_u64).filter(|value| *value <= 9_007_199_254_740_991)
}

fn text(value: Option<&serde_json::Value>) -> Option<&str> {
    value.and_then(serde_json::Value::as_str)
}

/// A held or pending payload within the event bound, counted in code points as the dispatcher
/// cuts it (`payloadFits`).
fn payload_fits(text: &str) -> bool {
    text.chars().count() <= TASK_TRIGGER_PAYLOAD_CHARS
}

/// `parseReceipt`: an unreadable receipt is dropped; an out-of-range retry count only loses itself.
fn parse_receipt(value: Option<&serde_json::Value>) -> Option<EventReceipt> {
    let row = value?.as_object()?;
    let event_id = text(row.get("eventId")).filter(|id| id.encode_utf16().count() <= 200)?;
    let payload = text(row.get("payload")).filter(|payload| payload_fits(payload))?;
    let at = finite(row.get("at"))?;
    Some(EventReceipt {
        event_id: event_id.to_owned(),
        payload: payload.to_owned(),
        at,
        watch_revision: finite(row.get("watchRevision")),
        retries: finite(row.get("retries")).filter(|retries| (1..=100).contains(retries)).map(|retries| retries as u32),
    })
}

/// `parseWatch`: each field is read on its own; anything unreadable is left out (a connected-app
/// baseline that doesn't parse starts a new baseline).
fn parse_watch(value: Option<&serde_json::Value>) -> Option<WatchState> {
    let row = value?.as_object()?;
    let pending = row.get("pending").and_then(serde_json::Value::as_object).and_then(|pending| {
        let event_id = text(pending.get("eventId"))?;
        let payload = text(pending.get("payload")).filter(|payload| payload_fits(payload))?;
        Some(PendingChange {
            event_id: event_id.to_owned(),
            payload: payload.to_owned(),
            revision: finite(pending.get("revision"))?,
            next_attempt_at: finite(pending.get("nextAttemptAt"))?,
        })
    });
    let last_result = text(row.get("lastResult"))
        .filter(|result| matches!(*result, "baseline" | "no_change" | "changed" | "error"))
        .map(str::to_owned);
    Some(WatchState {
        failures: finite(row.get("failures")).map_or(0, |failures| u32::try_from(failures).unwrap_or(u32::MAX)),
        pending,
        hash: text(row.get("hash")).filter(|hash| valid_hex64(hash)).map(str::to_owned),
        snapshot: text(row.get("snapshot")).map(|snapshot| utf16_prefix(snapshot, WATCH_SNAPSHOT_CHARS)),
        same_since: finite(row.get("sameSince")),
        last_check_at: finite(row.get("lastCheckAt")),
        next_check_at: finite(row.get("nextCheckAt")),
        last_result,
        last_error: text(row.get("lastError")).map(|error| utf16_prefix(error, 200)),
        unsettled_failure: row.get("unsettledFailure") == Some(&serde_json::Value::Bool(true)),
        connector_baseline: row
            .get("connectorBaseline")
            .and_then(|baseline| serde_json::from_value(baseline.clone()).ok()),
        connector_item_count: finite(row.get("connectorItemCount")).and_then(|count| usize::try_from(count).ok()),
    })
}

/// JS `slice(0, n)`: the first `n` UTF-16 units, never splitting a scalar.
fn utf16_prefix(value: &str, units: usize) -> String {
    let mut used = 0;
    value
        .chars()
        .take_while(|character| {
            used += character.len_utf16();
            used <= units
        })
        .collect()
}

fn valid_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `parseConnectorSource`: a server fingerprint and a binding of a known adapter whose connection
/// belongs to the same connector, with the adapter's own tool count and non-empty labels.
fn parse_connector_source(value: Option<&serde_json::Value>) -> Option<TaskConnectorSource> {
    let source: TaskConnectorSource = serde_json::from_value(value?.clone()).ok()?;
    let binding = &source.binding;
    let label = |label: &str| !label.is_empty() && label.encode_utf16().count() <= 500;
    let valid = valid_hex64(&source.server_fingerprint)
        && !binding.server_id.is_empty()
        && binding.connection.source_id == binding.server_id
        && label(&binding.labels.provider_label)
        && label(&binding.labels.account_label)
        && label(&binding.labels.resource_label)
        && match binding.adapter.as_str() {
            "imcp-mail-v1" => {
                binding.tools.len() == 2
                    && binding.mailbox.as_deref().is_some_and(|mailbox| !mailbox.is_empty())
                    && binding.account.as_deref().is_some_and(|account| !account.is_empty())
            }
            "composio-calendar-v1" => {
                binding.tools.len() == 1
                    && binding.account_id.as_deref().is_some_and(|id| !id.is_empty())
                    && binding
                        .calendar_id
                        .as_deref()
                        .is_some_and(|id| !id.is_empty() && !id.eq_ignore_ascii_case("primary"))
                    && binding.contract.is_some()
            }
            _ => false,
        };
    valid.then_some(source)
}

fn keep_last<T>(items: &mut Vec<T>, maximum: usize) {
    if items.len() > maximum {
        items.drain(..items.len() - maximum);
    }
}

/// `parseBook`: a stored book read field by field, as TS does: a book needs its fingerprint and
/// revision; any other field that doesn't parse (or is past its bound) is left out on its own, so
/// a file TS wrote never loses its gap, day count or held change over one unreadable field.
fn parse_book(value: &serde_json::Value) -> Option<TriggerBook> {
    let row: &JsonRow = value.as_object()?;
    let fingerprint = text(row.get("fingerprint"))?.to_owned();
    let revision = finite(row.get("revision"))?;
    let array = |key: &str| row.get(key).and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
    let mut seen_event_ids: Vec<String> =
        array("seenEventIds").iter().filter_map(|id| id.as_str().map(str::to_owned)).collect();
    keep_last(&mut seen_event_ids, SEEN_EVENT_IDS_MAX);
    let mut running: Vec<EventReceipt> =
        array("running").iter().filter_map(|entry| parse_receipt(Some(entry))).collect();
    keep_last(&mut running, EVENT_RUNNING_MAX);
    let mut drop_notices: Vec<DropNotice> = array("dropNotices")
        .iter()
        .filter_map(|entry| {
            let item = entry.as_object()?;
            let id = text(item.get("id")).filter(|id| id.encode_utf16().count() <= 300)?;
            if text(item.get("reason")) != Some("retries") {
                return None;
            }
            let held = parse_receipt(item.get("held"))?;
            let mut done: Vec<String> = Vec::new();
            for part in item.get("done").and_then(serde_json::Value::as_array).into_iter().flatten() {
                if let Some(part @ ("card" | "log")) = part.as_str()
                    && !done.iter().any(|existing| existing == part)
                {
                    done.push(part.to_owned());
                }
            }
            Some(DropNotice {
                id: id.to_owned(),
                reason: "retries".to_owned(),
                held,
                done,
                failures: finite(item.get("failures"))
                    .filter(|failures| (1..=100).contains(failures))
                    .map(|failures| failures as u32),
            })
        })
        .collect();
    keep_last(&mut drop_notices, DROP_NOTICES_MAX);
    let mut log: Vec<TaskLinkLogEntry> = array("log")
        .iter()
        .filter_map(|entry| {
            let item = entry.as_object()?;
            let outcome = text(item.get("outcome")).filter(|outcome| {
                matches!(
                    *outcome,
                    "ran"
                        | "batched"
                        | "duplicate"
                        | "daily_limit"
                        | "dropped"
                        | "filtered"
                        | "bad_signature"
                        | "invalid"
                        | "off"
                )
            })?;
            Some(TaskLinkLogEntry {
                at: finite(item.get("at"))?,
                outcome: outcome.to_owned(),
                preview: utf16_prefix(text(item.get("preview"))?, TASK_LINK_PREVIEW_MAX),
                repeats: finite(item.get("repeats"))
                    .filter(|repeats| *repeats > 0)
                    .map(|repeats| u32::try_from(repeats).unwrap_or(u32::MAX)),
            })
        })
        .collect();
    keep_last(&mut log, TASK_LINK_LOG_MAX);
    let day = row.get("day").and_then(serde_json::Value::as_object).and_then(|day| {
        Some(DayCount {
            key: text(day.get("key"))?.to_owned(),
            count: usize::try_from(finite(day.get("count"))?).ok()?,
        })
    });
    let token_hash = text(row.get("tokenHash")).filter(|hash| valid_hex64(hash)).map(str::to_owned);
    let needs_new_link =
        row.get("needsNewLink") == Some(&serde_json::Value::Bool(true)) && text(row.get("tokenHash")).is_some();
    let mut applied_log_keys: Vec<String> = Vec::new();
    for key in array("appliedLogKeys") {
        if let Some(key) = key.as_str()
            && !key.is_empty()
            && key.encode_utf16().count() <= 300
            && !applied_log_keys.iter().any(|existing| existing == key)
        {
            applied_log_keys.push(key.to_owned());
        }
    }
    keep_last(&mut applied_log_keys, APPLIED_LOG_KEYS_MAX);
    Some(TriggerBook {
        fingerprint,
        revision,
        seen_event_ids,
        last_run_at: finite(row.get("lastRunAt")),
        day,
        held: parse_receipt(row.get("held")),
        running,
        drop_notices,
        watch: parse_watch(row.get("watch")),
        check_runs: finite(row.get("checkRuns")).unwrap_or(0),
        token_hash,
        log,
        connector: parse_connector_source(row.get("connector")),
        needs_new_link,
        applied_log_keys,
        codemode_state: row.get("codemodeState").filter(|state| codemode_state::codemode_state_fits(state)).cloned(),
        codemode_runs: finite(row.get("codemodeRuns")),
        codemode_last_logs: text(row.get("codemodeLastLogs"))
            .map(|logs| codemode_state::cap_utf8_bytes(logs, CODEMODE_LAST_LOGS_MAX_BYTES)),
        event_cursor: codemode_state::parse_event_cursor(row.get("eventCursor")),
    })
}

/// `hashTaskLinkToken`: SHA-256 hex (`main/services/scheduled-task-triggers-store.ts`).
pub fn hash_task_link_token(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn index_from(books: &BookDocument) -> HashMap<String, String> {
    let mut index = HashMap::new();
    for (id, book) in books {
        if let Some(hash) = &book.token_hash {
            index.insert(hash.clone(), id.clone());
        }
    }
    index
}

/// `sameHash`: equal SHA-256 hex strings compared in constant time over their bytes.
fn same_hash(left: &str, right: &str) -> bool {
    let decode = |text: &str| -> Option<Vec<u8>> {
        if !valid_hex64(text) {
            return None;
        }
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(32);
        for pair in bytes.as_chunks::<2>().0 {
            let high = (pair[0] as char).to_digit(16)?;
            let low = (pair[1] as char).to_digit(16)?;
            out.push(u8::try_from(high * 16 + low).ok()?);
        }
        Some(out)
    };
    let (Some(left), Some(right)) = (decode(left), decode(right)) else { return false };
    if left.is_empty() || left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(&right) {
        diff |= a ^ b;
    }
    diff == 0
}
