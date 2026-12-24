//! Trigger runtime for scheduled tasks: URL/script watches, connected-app checks, webhook links
//! (token hashing, HMAC verification, filters), 3-failure auto-pause, and the global
//! 4-concurrent-run cap.
//!
//! Mirrors `main/services/scheduled-task-triggers.ts` over the persisted book in
//! [`crate::trigger_book`] (`scheduled-task-triggers.json`): one run every 5 minutes and 48 a day
//! per task, held events and running receipts replayed after a restart, and the newest change kept
//! when one arrives inside the gap. A connected-app check goes through
//! [`crate::connector_trigger`]; it never connects, signs in or reconnects anything.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use tokio::sync::Semaphore;

use crate::codemode::ScheduledCodemodeOutcome;
use crate::codemode_triggers::{
    CodemodeCheckRequest, CodemodeWatches, TaskCompletion, base36, combine_held, day_key, watch_hash,
};
use crate::connector_trigger::{ConnectorCheckOutcome, ConnectorWatchBaseline, TaskConnectorSource};
use crate::link_trigger::{
    LinkAdmission, LinkEmitOutcome, LinkLogOptions, TaskLinkWebhook, TaskLinkWebhookDeps, signature_matches,
};
use crate::mcp_events::{McpEventSubscribe, McpEventSubscription, McpEvents};
use crate::script::{BoundScriptRunOptions, run_bound_scheduled_script, run_scheduled_script};
use crate::trigger::{
    ScheduledTaskLinkFilter, ScheduledTaskTrigger, ScheduledTaskWatchSource, TRIGGER_MIN_GAP_MS, TRIGGER_PER_DAY_LIMIT,
    is_private_watch_address,
};
use crate::trigger_book::{
    AppendLogOptions, DayCount, EventReceipt, Mutation, SCHEDULED_TASK_TRIGGERS_FILE, ScheduledTaskTriggerStore,
    TASK_TRIGGER_PAYLOAD_CHARS, TaskLinkLogEntry, TriggerBookPersistence, TriggerBookTasks, WATCH_SNAPSHOT_CHARS,
    WatchState, is_trigger_task,
};
use crate::types::{ScheduledRun, ScheduledRunResult, ScheduledScriptBinding, ScheduledTask};

pub use crate::trigger_book::{MemoryTriggerBookPersistence, hash_task_link_token};

pub const MAX_CONCURRENT_TRIGGER_RUNS: usize = 4;
pub const WATCH_FAILURES_BEFORE_PAUSE: u32 = 3;
pub const WATCH_STATE_MAX_BYTES: usize = 8 * 1024;
pub use crate::link_trigger::{REFUSED_LINK_CALLS_PER_MINUTE, UNKNOWN_LINK_CALLS_PER_MINUTE};
/// Times a run that delivered nothing is held again before its payload is dropped.
pub const TASK_TRIGGER_RETRIES: u32 = 6;
/// The first wait before a failed run is tried again; it doubles with each retry.
pub const TASK_TRIGGER_FAILURE_RETRY_MS: u64 = 60_000;
const TASK_TRIGGER_FAILURE_RETRY_MAX_MS: u64 = 60 * 60_000;
/// A chat out of task runs for the hour has room again within the hour.
pub const CHAT_BUDGET_RETRY_MS: u64 = 60 * 60_000;
/// The changed middle of a page diff (`DIFF_CHARS`).
const DIFF_CHARS: usize = 2_400;
/// Lines of context each diff hunk keeps.
const DIFF_CONTEXT_LINES: usize = 2;
/// A link's log changes at most this often reach the task list.
const LOG_BROADCAST_MS: u64 = 2_000;
/// Above this many old×new lines in the changed middle, list removed then added lines.
const DIFF_CELLS: usize = 250_000;

/// Pure-Rust HMAC-SHA256 for webhook signature verification (`sha256=<hex>`).
pub fn verify_webhook_hmac_sha256(secret: &str, body: &[u8], header: &str) -> bool {
    signature_matches(secret, body, Some(header))
}

/// Evaluate whether a JSON webhook payload matches all configured link filters.
pub fn webhook_matches_filters(payload: &serde_json::Value, filters: &[ScheduledTaskLinkFilter]) -> bool {
    crate::link_trigger::link_filters_match(payload, filters)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchFetchOutcome {
    Ok(Vec<u8>),
    Err(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchCheckOutcome {
    Baseline,
    NoChange,
    Changed,
    Error,
    Paused,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerEvent {
    pub event_id: String,
    pub source: String,
    pub payload: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedWatchScript {
    pub path: PathBuf,
    pub cwd: PathBuf,
    pub binding: Option<ScheduledScriptBinding>,
}

#[async_trait]
pub trait TriggerRuntimeDeps: Send + Sync {
    async fn list_tasks(&self) -> Vec<ScheduledTask>;
    async fn pause_task(&self, task_id: &str, reason: &str) -> Result<(), String>;
    async fn notify_paused(&self, task: &ScheduledTask, error: &str, after_failures: bool);
    async fn run_event(&self, task_id: &str, event: TriggerEvent, run_id: &str) -> Result<ScheduledRun, String>;
    /// The run recorded under this id, if any (a replayed event that already ran).
    async fn find_run(&self, task_id: &str, run_id: &str) -> Option<ScheduledRun> {
        let _ = (task_id, run_id);
        None
    }
    async fn fetch_url(&self, url: &str, public_only: bool) -> WatchFetchOutcome;
    async fn resolve_script(&self, task: &ScheduledTask, script: &str) -> Result<ResolvedWatchScript, String>;
    /// Connected-app checks (`scheduled-task-connector-trigger.ts`); they never connect or sign in.
    async fn connector_check(
        &self,
        task: &ScheduledTask,
        source: Option<&TaskConnectorSource>,
        baseline: Option<&ConnectorWatchBaseline>,
    ) -> ConnectorCheckOutcome {
        let _ = (task, source, baseline);
        ConnectorCheckOutcome::failed("Connected-app checks aren't available here.")
    }
    /// A task stopped being a link or script task, or lost its trigger.
    fn released(&self, task_id: &str) {
        let _ = task_id;
    }
    /// A connected-app task that is on but has no source bound.
    async fn needs_source(&self, task_id: &str) {
        let _ = task_id;
    }
    /// `dropped(task, card)`: what a task was holding was dropped (the day's runs were used up, or
    /// it couldn't be delivered after its retries); the card goes to the task's landing chat. An
    /// error keeps a retries notice so the card is tried again.
    async fn dropped(&self, task: &ScheduledTask, summary: &str, text: &str) -> Result<(), String> {
        let _ = (task, summary, text);
        Ok(())
    }
    /// Whether an error from `run_event` means the task was deleted, paused, turned off or lost its
    /// trigger (`ScheduledTaskIneligible`): the event is dropped, never retried.
    fn is_ineligible_error(&self, error: &str) -> bool {
        let _ = error;
        false
    }
    /// Whether scheduled tasks are running at all (`isActive()`).
    fn is_active(&self) -> bool {
        true
    }
    async fn check_state_dir(&self) -> PathBuf;
    fn now_ms(&self) -> u64;
    /// The app's time zone (`timeZone()`): a day's 48 runs count in it.
    fn time_zone(&self) -> String {
        crate::tz::system_timezone()
    }
    /// A link's signing secret (`aiden-internal:task-hook:<taskId>`), when it has one.
    async fn link_secret(&self, task_id: &str) -> Option<String> {
        let _ = task_id;
        None
    }
    /// A check's result or a call's log changed, so the task's row may show something new
    /// (`changed(taskId)`).
    fn changed(&self, task_id: &str) {
        let _ = task_id;
    }
    /// A trigger step did not finish (`onError(error)`).
    fn on_error(&self, message: &str) {
        let _ = message;
    }
    /// Runs a zero-token JS watch check or MCP event filter (`runCodemode`).
    async fn run_codemode(&self, check: CodemodeCheckRequest) -> ScheduledCodemodeOutcome {
        let _ = check;
        ScheduledCodemodeOutcome::unavailable("Codemode checks aren't available here.")
    }
    /// Marks an expired or self-completed task as completed and off (`completeTask`).
    async fn complete_task(&self, task_id: &str, reason: TaskCompletion) -> Result<(), String>;
    /// Opens a push event stream on an MCP server that is already connected, or `None`
    /// (`subscribeMcpEvent`).
    async fn subscribe_mcp_event(
        &self,
        subscribe: McpEventSubscribe,
    ) -> Result<Option<Arc<dyn McpEventSubscription>>, String> {
        let _ = subscribe;
        Ok(None)
    }
    /// `setTimer(fn, ms)`: runs `run` once after `ms`.
    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) {
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            run();
        });
    }
}

/// `lineOps`: a longest-common-subsequence diff over the changed middle only (`(kind, line)`).
fn line_ops<'a>(before: &'a [&'a str], after: &'a [&'a str]) -> Vec<(char, &'a str)> {
    let mut start = 0;
    while start < before.len() && start < after.len() && before[start] == after[start] {
        start += 1;
    }
    let mut end_before = before.len();
    let mut end_after = after.len();
    while end_before > start && end_after > start && before[end_before - 1] == after[end_after - 1] {
        end_before -= 1;
        end_after -= 1;
    }
    let mut ops: Vec<(char, &str)> = before[..start].iter().map(|line| (' ', *line)).collect();
    let a = &before[start..end_before];
    let b = &after[start..end_after];
    if a.len() * b.len() <= DIFF_CELLS {
        let width = b.len() + 1;
        let mut table = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                table[i * width + j] = if a[i] == b[j] {
                    table[(i + 1) * width + j + 1] + 1
                } else {
                    table[(i + 1) * width + j].max(table[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                ops.push((' ', a[i]));
                i += 1;
                j += 1;
            } else if j < b.len() && (i >= a.len() || table[i * width + j + 1] >= table[(i + 1) * width + j]) {
                ops.push(('+', b[j]));
                j += 1;
            } else {
                ops.push(('-', a[i]));
                i += 1;
            }
        }
    } else {
        ops.extend(a.iter().map(|line| ('-', *line)));
        ops.extend(b.iter().map(|line| ('+', *line)));
    }
    ops.extend(before[end_before..].iter().map(|line| (' ', *line)));
    ops
}

/// `botWatchDiff`: a unified diff with two lines of context, cut at whole lines to `max_chars`.
pub fn bot_watch_diff(before: &str, after: &str, max_chars: usize) -> String {
    let before_lines: Vec<&str> = before.split('\n').collect();
    let after_lines: Vec<&str> = after.split('\n').collect();
    let ops = line_ops(&before_lines, &after_lines);
    let changed: Vec<usize> =
        ops.iter().enumerate().filter(|(_, (kind, _))| *kind != ' ').map(|(index, _)| index).collect();
    if changed.is_empty() {
        return String::new();
    }
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for index in changed {
        let from = index.saturating_sub(DIFF_CONTEXT_LINES);
        let to = (index + DIFF_CONTEXT_LINES).min(ops.len().saturating_sub(1));
        match hunks.last_mut() {
            Some(last) if from <= last.1 + 1 => last.1 = to,
            _ => hunks.push((from, to)),
        }
    }
    let mut old_no = 0usize;
    let mut new_no = 0usize;
    let mut line_numbers: Vec<(usize, usize)> = Vec::with_capacity(ops.len());
    for (kind, _) in &ops {
        line_numbers.push((old_no, new_no));
        match kind {
            ' ' => {
                old_no += 1;
                new_no += 1;
            }
            '-' => old_no += 1,
            _ => new_no += 1,
        }
    }
    let mut lines: Vec<String> = vec!["--- before".to_owned(), "+++ now".to_owned()];
    for (from, to) in hunks {
        let slice = &ops[from..=to];
        let old_count = slice.iter().filter(|(kind, _)| *kind != '+').count();
        let new_count = slice.iter().filter(|(kind, _)| *kind != '-').count();
        let (old_start, new_start) = line_numbers[from];
        lines.push(format!("@@ -{},{} +{},{} @@", old_start + 1, old_count, new_start + 1, new_count));
        for (kind, line) in slice {
            lines.push(format!("{kind}{line}"));
        }
    }
    let mut used = 0usize;
    let mut kept: Vec<&str> = Vec::new();
    for line in &lines {
        if used + line.chars().count() + 1 > max_chars {
            break;
        }
        used += line.chars().count() + 1;
        kept.push(line);
    }
    let left = lines.len() - kept.len();
    let mut text = kept.join("\n");
    if left > 0 {
        text.push_str(&format!("\n… {left} more diff line{}", if left == 1 { "" } else { "s" }));
    }
    text
}

/// `botWatchEventPayload`: the diff, then the new output (trimmed), within the event bound.
pub fn bot_watch_event_payload(before: &str, after: &str) -> String {
    let diff = bot_watch_diff(before, after, DIFF_CHARS);
    let header = "Now:\n";
    let room = TASK_TRIGGER_PAYLOAD_CHARS.saturating_sub(diff.chars().count() + header.chars().count() + 4);
    let trimmed = after.trim();
    let shown = if trimmed.chars().count() > room {
        let mut text: String = trimmed.chars().take(room.saturating_sub(1)).collect();
        text.push('…');
        text
    } else {
        trimmed.to_owned()
    };
    let now = format!("{header}{}", if shown.is_empty() { "(empty)" } else { &shown });
    if diff.is_empty() { now } else { format!("{diff}\n\n{now}") }
}

/// The runtime's stop/generation state, shared with timers so a stop reaches them.
struct Lifecycle {
    stopped: AtomicBool,
    generation: AtomicU64,
    /// Work started by a timer that `idle()` waits for.
    pending: AtomicUsize,
}

pub(crate) struct Inner {
    pub(crate) deps: Arc<dyn TriggerRuntimeDeps>,
    pub(crate) store: Arc<ScheduledTaskTriggerStore>,
    pub(crate) concurrency: Arc<Semaphore>,
    life: Arc<Lifecycle>,
    pub(crate) codemode: Arc<CodemodeWatches>,
    pub(crate) mcp_events: Arc<McpEvents>,
    /// Receipts whose run is under way in this process (`dispatcher.ts` `active`): a replay or a
    /// second hand-off of the same event never starts it twice.
    active: Arc<Mutex<HashSet<String>>>,
    /// Drop notices being shown right now, so two passes never show one card twice.
    showing_notices: Arc<Mutex<HashSet<String>>>,
    /// What this process already showed of each notice, whatever became of the write saying so.
    shown_parts: Arc<Mutex<HashMap<String, Vec<String>>>>,
    /// When each link's log last reached the task list, and whether a later broadcast is armed.
    log_broadcasts: Arc<Mutex<HashMap<String, LogBroadcast>>>,
}

/// One link's place in the 2-second log broadcast window.
#[derive(Clone, Copy)]
struct LogBroadcast {
    at: u64,
    pending: bool,
}

pub(crate) fn guard<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    pub(crate) fn is_stopped(&self) -> bool {
        self.life.stopped.load(Ordering::SeqCst)
    }

    /// The start the runtime is in; work begun under another one is void.
    pub(crate) fn epoch(&self) -> u64 {
        self.life.generation.load(Ordering::SeqCst)
    }

    pub(crate) fn is_live(&self, epoch: u64) -> bool {
        !self.is_stopped() && self.epoch() == epoch
    }

    /// The shared parts as an owned handle, so a timer can run without borrowing the runtime.
    fn shared(&self) -> Arc<Inner> {
        Arc::new(Inner {
            deps: Arc::clone(&self.deps),
            store: Arc::clone(&self.store),
            concurrency: Arc::clone(&self.concurrency),
            life: Arc::clone(&self.life),
            codemode: Arc::clone(&self.codemode),
            mcp_events: Arc::clone(&self.mcp_events),
            active: Arc::clone(&self.active),
            showing_notices: Arc::clone(&self.showing_notices),
            shown_parts: Arc::clone(&self.shown_parts),
            log_broadcasts: Arc::clone(&self.log_broadcasts),
        })
    }

    /// `broadcastLog`: a busy link tells the task list at most once every 2 seconds, and always
    /// about its latest call.
    fn broadcast_log(&self, task_id: &str) {
        let now = self.deps.now_ms();
        let wait = {
            let mut broadcasts = guard(&self.log_broadcasts);
            match broadcasts.get_mut(task_id) {
                Some(state) if state.pending => return,
                Some(state) if now.saturating_sub(state.at) < LOG_BROADCAST_MS => {
                    state.pending = true;
                    Some((state.at + LOG_BROADCAST_MS).saturating_sub(now))
                }
                _ => {
                    broadcasts.insert(task_id.to_owned(), LogBroadcast { at: now, pending: false });
                    None
                }
            }
        };
        let Some(wait) = wait else {
            self.deps.changed(task_id);
            return;
        };
        let id = task_id.to_owned();
        schedule_later(&self.shared(), wait, move |inner| async move {
            let at = inner.deps.now_ms();
            guard(&inner.log_broadcasts).insert(id.clone(), LogBroadcast { at, pending: false });
            inner.deps.changed(&id);
        });
    }

    async fn emit_link_event(&self, task_id: &str, event_id: &str, payload: &str) -> Result<LinkEmitOutcome, String> {
        Ok(match self.emit_event(task_id, event_id.to_owned(), payload.to_owned(), None).await? {
            Admission::Queued => LinkEmitOutcome::Queued,
            Admission::Held { .. } => LinkEmitOutcome::Held,
            Admission::Duplicate => LinkEmitOutcome::Duplicate,
            Admission::DailyLimit => LinkEmitOutcome::DailyLimit,
            Admission::Disabled => LinkEmitOutcome::Disabled,
        })
    }
}

/// The webhook's dependencies over one runtime (`createTaskLinkWebhook`).
struct RuntimeWebhookDeps {
    inner: Arc<Inner>,
}

#[async_trait]
impl TaskLinkWebhookDeps for RuntimeWebhookDeps {
    fn active(&self) -> bool {
        !self.inner.life.stopped.load(Ordering::SeqCst) && self.inner.deps.is_active()
    }
    async fn token_task(&self, token: &str) -> Option<String> {
        self.inner.store.token_task(token).await
    }
    async fn find_by_token(&self, token: &str) -> Option<crate::trigger_book::TaskTriggerRoutine> {
        self.inner.store.find_by_token(token).await
    }
    async fn secret(&self, task_id: &str) -> Option<String> {
        self.inner.deps.link_secret(task_id).await
    }
    async fn emit(&self, task_id: &str, event_id: &str, payload: &str) -> Result<LinkEmitOutcome, String> {
        self.inner.emit_link_event(task_id, event_id, payload).await
    }
    async fn log(&self, task_id: &str, entry: TaskLinkLogEntry, options: LinkLogOptions) -> Result<(), String> {
        let result = self
            .inner
            .store
            .append_log(task_id, entry, AppendLogOptions { coalesce: options.coalesce, key: None })
            .await;
        if result.is_ok() {
            self.inner.broadcast_log(task_id);
        }
        result
    }
    fn now_ms(&self) -> u64 {
        self.inner.deps.now_ms()
    }
}

/// The trigger runtime (`createScheduledTaskTriggers`).
pub struct ScheduledTaskTriggers {
    inner: Arc<Inner>,
    webhook: TaskLinkWebhook<RuntimeWebhookDeps>,
    /// One re-arm at a time, in the order they were asked for.
    rearming: tokio::sync::Mutex<()>,
}

impl ScheduledTaskTriggers {
    /// Build over the deps with an in-memory book (tests, or a host without a profile).
    pub fn new(deps: Arc<dyn TriggerRuntimeDeps>) -> Self {
        let persistence: Arc<dyn TriggerBookPersistence> =
            Arc::new(MemoryTriggerBookPersistence::new(serde_json::json!({ "version": 1, "tasks": {} })));
        let tasks: Arc<dyn TriggerBookTasks> = Arc::new(RuntimeBookTasks { deps: Arc::clone(&deps) });
        let now = now_arc(&deps);
        let store = Arc::new(ScheduledTaskTriggerStore::new(persistence, tasks, now));
        Self::with_store(deps, store)
    }

    /// Build over a store the host opened (the desktop's `scheduled-task-triggers.json`).
    pub fn with_store(deps: Arc<dyn TriggerRuntimeDeps>, store: Arc<ScheduledTaskTriggerStore>) -> Self {
        let inner = Arc::new(Inner {
            deps,
            store,
            concurrency: Arc::new(Semaphore::new(MAX_CONCURRENT_TRIGGER_RUNS)),
            life: Arc::new(Lifecycle {
                stopped: AtomicBool::new(false),
                generation: AtomicU64::new(0),
                pending: AtomicUsize::new(0),
            }),
            codemode: Arc::default(),
            mcp_events: Arc::default(),
            active: Arc::default(),
            showing_notices: Arc::default(),
            shown_parts: Arc::default(),
            log_broadcasts: Arc::default(),
        });
        let webhook = TaskLinkWebhook::new(Arc::new(RuntimeWebhookDeps { inner: Arc::clone(&inner) }));
        Self { inner, webhook, rearming: tokio::sync::Mutex::default() }
    }

    /// The persisted book's routine for one task (the whole object the watches read).
    pub async fn routine(&self, task_id: &str) -> Option<crate::trigger_book::TaskTriggerRoutine> {
        self.inner.store.list(task_id).await
    }

    /// The book store (tests seed a held event or a receipt through it; hosts read link state).
    pub fn store(&self) -> Arc<ScheduledTaskTriggerStore> {
        Arc::clone(&self.inner.store)
    }

    /// `POST /hooks/tasks/<token>` before the body is read (`admit`).
    pub async fn admit(&self, token: &str, content_type: Option<&str>) -> LinkAdmission {
        self.webhook.admit(token, content_type).await
    }

    /// `POST /hooks/tasks/<token>` with a body over 256 KB (`tooLarge`).
    pub async fn too_large(&self, token: &str, admission: Option<&str>) -> u16 {
        self.webhook.too_large(token, admission).await
    }

    /// `POST /hooks/tasks/<token>` with the body and optional signature (`deliver`).
    pub async fn deliver(
        &self,
        token: &str,
        admission: Option<&str>,
        content_type: Option<&str>,
        signature: Option<&str>,
        body: &[u8],
    ) -> u16 {
        self.webhook.deliver(token, admission, content_type, signature, body).await
    }

    /// Arms every enabled watch and replays accepted events after a restart (`start`).
    pub async fn start(&self) {
        self.inner.life.stopped.store(false, Ordering::SeqCst);
        self.inner.life.generation.fetch_add(1, Ordering::SeqCst);
        self.rearm().await;
        // A connected-app task that is on without a bound source says so.
        for routine in self.inner.store.all().await {
            if routine.task.enabled
                && matches!(&routine.task.trigger, Some(ScheduledTaskTrigger::Connector { .. }))
                && routine.connector_source.is_none()
            {
                self.inner.deps.needs_source(&routine.id).await;
            }
        }
    }

    /// Re-read the tasks: watch what is new, stop watching what is gone, replay what was accepted.
    pub async fn rearm(&self) {
        if self.inner.is_stopped() {
            return;
        }
        self.replay().await;
        let _turn = self.rearming.lock().await;
        let epoch = self.inner.epoch();
        for armed in [self.inner.rearm_codemode_watches(epoch).await, self.inner.reconcile_mcp_events(epoch).await] {
            if let Err(error) = armed {
                self.inner.deps.on_error(&error);
            }
        }
    }

    /// Writes the quiet checks still in memory (`flush`, at quit).
    pub async fn flush(&self) -> Result<(), String> {
        self.inner.store.flush().await
    }

    async fn replay(&self) {
        for routine in self.inner.store.all().await {
            if !routine.enabled {
                continue;
            }
            // TS `track(claimAndStart(...))`: each replay runs on its own, so a long chat run never
            // holds up the caller (a save's re-arm, or the watch timer's start).
            for receipt in routine.running.clone() {
                let inner = Arc::clone(&self.inner);
                let task_id = routine.id.clone();
                let event_id = receipt.event_id.clone();
                spawn_tracked(inner.clone(), async move {
                    claim_and_start(inner, task_id, event_id).await;
                });
            }
            // Drops saved before a stop whose cards weren't shown yet.
            if !routine.drop_notices.is_empty() {
                show_drops_task(Arc::clone(&self.inner), routine.id.clone(), 0).await;
            }
            if routine.held.is_some() {
                let at = routine.last_run_at.unwrap_or(0).saturating_add(gap_ms(&routine.task));
                arm_held(&self.inner, &routine.id, at.saturating_sub(self.inner.deps.now_ms()));
            }
        }
    }

    /// A save after Find sources: bind the task's exact source and check it right away.
    pub async fn bind_connector_source(&self, task_id: &str, source: TaskConnectorSource) -> bool {
        let bound = self.inner.store.set_connector_source(task_id, source).await;
        self.rearm().await;
        bound
    }

    /// `stop`: no check runs after quit and no held change is armed.
    pub fn stop(&self) {
        self.inner.life.stopped.store(true, Ordering::SeqCst);
        self.inner.life.generation.fetch_add(1, Ordering::SeqCst);
        self.inner.codemode.stop();
        self.inner.mcp_events.stop();
        guard(&self.inner.log_broadcasts).clear();
    }

    /// One check now (tests and the timer).
    pub async fn check_now(&self, task_id: &str) -> WatchCheckOutcome {
        let Some(routine) = self.inner.store.list(task_id).await else {
            return WatchCheckOutcome::Skipped;
        };
        if let Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { .. }, .. }) =
            &routine.task.trigger
        {
            return self.inner.check_codemode_watch(task_id).await;
        }
        if !routine.enabled || !self.inner.deps.is_active() {
            return WatchCheckOutcome::Skipped;
        }
        match routine.task.trigger.clone() {
            Some(ScheduledTaskTrigger::Connector { .. }) => self.inner.check_connector(routine).await,
            Some(ScheduledTaskTrigger::Watch { source, agent_proposed, .. }) => {
                self.inner.check_watch(routine, source, agent_proposed.unwrap_or(false)).await
            }
            _ => WatchCheckOutcome::Skipped,
        }
    }

    /// Checks already started, including their durable hand-offs, have settled (`idle`).
    pub async fn idle(&self) {
        for _ in 0..10_000 {
            if self.inner.life.pending.load(Ordering::SeqCst) == 0 {
                return;
            }
            tokio::task::yield_now().await;
        }
    }
}

/// Spawns work tracked by `idle()`; the count rises before the task can run so `idle()` never
/// sees a gap between the timer going off and the work starting.
pub(crate) fn spawn_tracked(inner: Arc<Inner>, fut: impl std::future::Future<Output = ()> + Send + 'static) {
    inner.life.pending.fetch_add(1, Ordering::SeqCst);
    tokio::spawn(async move {
        fut.await;
        inner.life.pending.fetch_sub(1, Ordering::SeqCst);
    });
}

/// Schedules `run(inner)` after `ms`, unless the runtime stopped or was restarted meanwhile.
pub(crate) fn schedule_later<F, Fut>(inner: &Arc<Inner>, ms: u64, make: F)
where
    F: FnOnce(Arc<Inner>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let generation = inner.life.generation.load(Ordering::SeqCst);
    if inner.life.stopped.load(Ordering::SeqCst) {
        return;
    }
    let timer_inner = Arc::clone(inner);
    let deps = Arc::clone(&inner.deps);
    deps.set_timer(
        Box::new(move || {
            if timer_inner.life.stopped.load(Ordering::SeqCst)
                || generation != timer_inner.life.generation.load(Ordering::SeqCst)
            {
                return;
            }
            if tokio::runtime::Handle::try_current().is_err() {
                return;
            }
            let task_inner = Arc::clone(&timer_inner);
            let fut = make(task_inner);
            spawn_tracked(Arc::clone(&timer_inner), fut);
        }),
        ms,
    );
}

fn now_arc(deps: &Arc<dyn TriggerRuntimeDeps>) -> Arc<dyn Fn() -> u64 + Send + Sync> {
    let deps = Arc::clone(deps);
    Arc::new(move || deps.now_ms())
}

/// `limits(routine).minGapMs`: a link chooses its own gap (1–60 minutes); every other trigger waits 5.
fn gap_ms(task: &ScheduledTask) -> u64 {
    match &task.trigger {
        Some(ScheduledTaskTrigger::Webhook { gap_minutes, .. }) => u64::from(*gap_minutes) * 60_000,
        _ => TRIGGER_MIN_GAP_MS as u64,
    }
}

fn undelivered(run: &ScheduledRun) -> bool {
    run.result == ScheduledRunResult::Skipped && matches!(run.skip_reason.as_deref(), Some("chat_busy" | "chat_budget"))
}

struct RuntimeBookTasks {
    deps: Arc<dyn TriggerRuntimeDeps>,
}

#[async_trait]
impl TriggerBookTasks for RuntimeBookTasks {
    async fn list(&self) -> Vec<ScheduledTask> {
        self.deps.list_tasks().await
    }

    async fn pause(&self, task_id: &str, reason: &str, after_failures: bool) -> Result<(), String> {
        let _ = after_failures;
        self.deps.pause_task(task_id, reason).await
    }

    fn released(&self, task_id: &str) {
        self.deps.released(task_id);
    }
}

/// One admission's decision (`dispatcher.emit`).
enum Admission {
    Queued,
    Held { at: u64, arm: bool },
    Duplicate,
    DailyLimit,
    Disabled,
}

impl Admission {
    fn accepted(&self) -> bool {
        matches!(self, Self::Queued | Self::Held { .. } | Self::Duplicate | Self::DailyLimit)
    }
}

/// The first wait before a failed requeue reconcile is tried again; it doubles each time.
const REQUEUE_RECONCILE_MS: u64 = 5_000;
/// The longest wait between requeue reconcile tries.
const REQUEUE_RECONCILE_MAX_MS: u64 = 5 * 60_000;
/// Showing a drop notice is given up after this many failures (`BOT_EVENT_DROP_NOTICE_TRIES`).
const DROP_NOTICE_TRIES: u32 = 6;

fn retry_wait(attempt: u32) -> u64 {
    REQUEUE_RECONCILE_MAX_MS.min(REQUEUE_RECONCILE_MS.saturating_mul(1u64 << attempt.min(20)))
}

/// `showDrops`: each saved drop notice's card (and a link's log line) is shown once, then the
/// notice is cleared once every part is shown. A notice whose showing fails is kept with its
/// progress and tried again later, waiting longer each time; after
/// `BOT_EVENT_DROP_NOTICE_TRIES` failures it is given up and logged.
fn show_drops_task(
    inner: Arc<Inner>,
    task_id: String,
    attempt: u32,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async move {
        if inner.life.stopped.load(Ordering::SeqCst) {
            return;
        }
        let routines = match inner.store.try_all().await {
            Ok(routines) => routines,
            Err(error) => {
                inner.deps.on_error(&error);
                let id = task_id.clone();
                schedule_later(&inner, retry_wait(attempt), move |inner| show_drops_task(inner, id, attempt + 1));
                return;
            }
        };
        let Some(routine) = routines.into_iter().find(|routine| routine.id == task_id) else { return };
        if routine.drop_notices.is_empty() {
            return;
        }
        let mut outcomes: HashMap<String, (Vec<String>, bool)> = HashMap::new();
        for notice in &routine.drop_notices {
            let key = notice_key(&task_id, &notice.id);
            if !guard(&inner.showing_notices).insert(key.clone()) {
                continue;
            }
            let showing = Showing { notices: Arc::clone(&inner.showing_notices), key: key.clone() };
            let reason = if notice.reason == "retries" { DropReason::Retries } else { DropReason::DailyLimit };
            let already = guard(&inner.shown_parts).get(&key).cloned().unwrap_or_else(|| notice.done.clone());
            let outcome = inner.held_dropped(&routine, &notice.held, reason, already).await;
            guard(&inner.shown_parts).insert(key, outcome.done.clone());
            drop(showing);
            if let Some(error) = &outcome.failed {
                inner.deps.on_error(error);
            }
            outcomes.insert(notice.id.clone(), (outcome.done, outcome.failed.is_some()));
        }
        if outcomes.is_empty() {
            return;
        }
        let mut retry = false;
        let mut given_up: Vec<String> = Vec::new();
        let result = {
            let outcomes = &outcomes;
            let retry = &mut retry;
            let given_up = &mut given_up;
            inner
                .store
                .mutate(&task_id, |current| {
                    let mut kept = Vec::new();
                    for notice in std::mem::take(&mut current.drop_notices) {
                        let Some((done, failed)) = outcomes.get(&notice.id) else {
                            kept.push(notice);
                            continue;
                        };
                        if !failed {
                            continue;
                        }
                        let failures = notice.failures.unwrap_or(0) + 1;
                        if failures >= DROP_NOTICE_TRIES {
                            given_up.push(notice.id.clone());
                            continue;
                        }
                        *retry = true;
                        kept.push(crate::trigger_book::DropNotice {
                            done: done.clone(),
                            failures: Some(failures),
                            ..notice
                        });
                    }
                    current.drop_notices = kept;
                    Mutation::persist(())
                })
                .await
        };
        for id in &given_up {
            inner.deps.on_error(&format!(
                "A dropped event's notice couldn't be shown after {DROP_NOTICE_TRIES} tries; it is given up. ({id})"
            ));
        }
        if let Err(error) = result {
            inner.deps.on_error(&error);
            retry = true;
        }
        {
            let mut shown = guard(&inner.shown_parts);
            for (id, (_, failed)) in &outcomes {
                if !failed {
                    shown.remove(&notice_key(&task_id, id));
                }
            }
        }
        if retry {
            let id = task_id.clone();
            schedule_later(&inner, retry_wait(attempt), move |inner| show_drops_task(inner, id, attempt + 1));
        }
    })
}

fn notice_key(task_id: &str, notice_id: &str) -> String {
    format!("{task_id}\u{0}{notice_id}")
}

/// Leaves the showing set when a notice's pass ends, however it ends.
struct Showing {
    notices: Arc<Mutex<HashSet<String>>>,
    key: String,
}

impl Drop for Showing {
    fn drop(&mut self) {
        guard(&self.notices).remove(&self.key);
    }
}

fn utf16_prefix(value: &str, units: usize) -> String {
    let mut used = 0usize;
    let mut out = String::new();
    for character in value.chars() {
        let width = character.len_utf16();
        if used + width > units {
            break;
        }
        out.push(character);
        used += width;
    }
    out
}

/// `armHeld`: when the gap ends, the held change runs (or is dropped when the day is full).
fn arm_held(inner: &Arc<Inner>, task_id: &str, ms: u64) {
    let task_id = task_id.to_owned();
    schedule_later(inner, ms, move |inner| async move {
        run_held(inner, task_id).await;
    });
}

/// `claimAndStart`: reads the routine again, checks the run is still owed, and starts it.
async fn claim_and_start(inner: Arc<Inner>, task_id: String, event_id: String) {
    if inner.life.stopped.load(Ordering::SeqCst) || !inner.deps.is_active() {
        return;
    }
    let Ok(routines) = inner.store.try_all().await else { return };
    let Some(routine) = routines.into_iter().find(|routine| routine.id == task_id) else { return };
    let Some(receipt) = routine.running.iter().find(|receipt| receipt.event_id == event_id).cloned() else {
        return;
    };
    if !routine.enabled {
        return;
    }
    if receipt.watch_revision.is_some_and(|revision| revision != routine.revision) {
        inner.settle_receipt(&task_id, &event_id).await;
        return;
    }
    if inner.life.stopped.load(Ordering::SeqCst) || !inner.deps.is_active() {
        return;
    }
    run_once(&inner, &routine, receipt).await;
}

/// `releaseHeld`: when the gap ends, the held payload runs once, or is dropped when the day's
/// runs are used up.
async fn run_held(inner: Arc<Inner>, task_id: String) {
    if inner.life.stopped.load(Ordering::SeqCst) || !inner.deps.is_active() {
        return;
    }
    let Some(routine) = inner.store.list(&task_id).await else { return };
    if !routine.enabled || routine.held.is_none() {
        return;
    }
    let now = inner.deps.now_ms();
    let today = day_key(now, &inner.deps.time_zone());
    let gap = gap_ms(&routine.task);
    let full = routine.running.len() >= crate::trigger_book::EVENT_RUNNING_MAX;
    let gap_ends = routine.last_run_at.unwrap_or(0).saturating_add(gap);
    if full || now < gap_ends {
        let at = gap_ends.max(if full { now.saturating_add(gap) } else { now });
        arm_held(&inner, &task_id, at.saturating_sub(now));
        return;
    }
    let count = routine.day.as_ref().map_or(0, |day| day.count_for(&today));
    if count >= TRIGGER_PER_DAY_LIMIT {
        let held = inner
            .store
            .mutate(&task_id, |fresh| {
                if !fresh.enabled {
                    return Mutation::quiet(None);
                }
                match fresh.held.take() {
                    Some(held) => Mutation::persist(Some(held)),
                    None => Mutation::quiet(None),
                }
            })
            .await
            .ok()
            .flatten()
            .flatten();
        if let Some(held) = held {
            let outcome = inner.held_dropped(&routine, &held, DropReason::DailyLimit, Vec::new()).await;
            if let Some(error) = &outcome.failed {
                inner.deps.on_error(error);
            }
        }
        return;
    }
    let claimed = inner
        .store
        .mutate(&task_id, |fresh| {
            if !fresh.enabled {
                return Mutation::quiet(None);
            }
            let Some(held) = fresh.held.take() else { return Mutation::quiet(None) };
            let receipt = EventReceipt {
                event_id: held.event_id.clone(),
                payload: held.payload.clone(),
                at: now,
                watch_revision: held.watch_revision,
                retries: held.retries,
            };
            fresh.running.push(receipt.clone());
            fresh.last_run_at = Some(now);
            fresh.day = Some(DayCount { key: today.clone(), count: count + 1 });
            Mutation::persist(Some(receipt))
        })
        .await
        .ok()
        .flatten()
        .flatten();
    let Some(receipt) = claimed else { return };
    claim_and_start(inner, task_id, receipt.event_id).await;
}

/// `reconcileRequeue`: a requeue write reported failed, so whether it landed is unknown. Reads
/// the routine again and carries on from what is there: a held event is armed, a still-running
/// receipt replays once the wait is over, and a drop the write saved is shown. A failed read is
/// tried again later, waiting longer each time.
fn reconcile_requeue(
    inner: Arc<Inner>,
    task_id: String,
    settles: Option<String>,
    not_before: Option<u64>,
    attempt: u32,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async move {
        if inner.life.stopped.load(Ordering::SeqCst) {
            return;
        }
        let routines = match inner.store.try_all().await {
            Ok(routines) => routines,
            Err(error) => {
                inner.deps.on_error(&error);
                schedule_later(&inner, retry_wait(attempt), move |inner| {
                    reconcile_requeue(inner, task_id, settles, not_before, attempt + 1)
                });
                return;
            }
        };
        let Some(routine) = routines.into_iter().find(|routine| routine.id == task_id) else { return };
        if inner.life.stopped.load(Ordering::SeqCst) {
            return;
        }
        let now = inner.deps.now_ms();
        let gap_ends = routine.last_run_at.unwrap_or(0).saturating_add(gap_ms(&routine.task));
        if routine.held.is_some() {
            arm_held(&inner, &task_id, gap_ends.saturating_sub(now));
        }
        if let Some(settles) = settles
            && let Some(receipt) = routine.running.iter().find(|entry| entry.event_id == settles).cloned()
            && routine.enabled
        {
            let due = not_before.unwrap_or(gap_ends).max(now.saturating_add(1));
            let event_id = receipt.event_id;
            let id = task_id.clone();
            schedule_later(&inner, due.saturating_sub(now), move |inner| async move {
                claim_and_start(inner, id, event_id).await;
            });
        }
        if !routine.drop_notices.is_empty() {
            show_drops_task(Arc::clone(&inner), task_id.clone(), 0).await;
        }
    })
}

impl Inner {
    async fn check_connector(&self, routine: crate::trigger_book::TaskTriggerRoutine) -> WatchCheckOutcome {
        let revision = routine.revision;
        let every = match &routine.task.trigger {
            Some(ScheduledTaskTrigger::Connector { every_minutes, .. }) => u64::from(*every_minutes) * 60_000,
            _ => TRIGGER_MIN_GAP_MS as u64,
        };
        let baseline = routine.watch.as_ref().and_then(|watch| watch.connector_baseline.clone());
        let checked_at = self.deps.now_ms();
        let check =
            self.deps.connector_check(&routine.task, routine.connector_source.as_ref(), baseline.as_ref()).await;
        if check.skipped {
            return WatchCheckOutcome::Skipped;
        }
        if !check.ok {
            let error = check.error.clone().unwrap_or_else(|| "The connected app couldn't be read.".to_owned());
            return self.record_error(&routine, revision, &error, check.pause, checked_at, every).await;
        }
        let Some(semantic) = check.connector.clone() else {
            return WatchCheckOutcome::Skipped;
        };
        let bytes = check.bytes.clone().unwrap_or_default();
        let hash = watch_hash(&bytes);
        let had_baseline = routine.watch.as_ref().is_some_and(|watch| watch.connector_baseline.is_some());
        let outcome = if semantic.change_count == 0 {
            if had_baseline { WatchCheckOutcome::NoChange } else { WatchCheckOutcome::Baseline }
        } else {
            WatchCheckOutcome::Changed
        };
        let decision = self
            .store
            .mutate(&routine.id, |fresh| {
                if !fresh.enabled || fresh.revision != revision {
                    return Mutation::quiet(None);
                }
                let watch = fresh.watch.get_or_insert_with(WatchState::default);
                watch.failures = 0;
                watch.hash = Some(hash.clone());
                watch.connector_baseline = Some(semantic.baseline.clone());
                watch.connector_item_count = Some(semantic.item_count);
                watch.last_check_at = Some(checked_at);
                watch.next_check_at = Some(checked_at + every);
                watch.last_error = None;
                watch.unsettled_failure = false;
                if outcome == WatchCheckOutcome::Changed {
                    watch.pending = Some(crate::trigger_book::PendingChange {
                        event_id: format!("{}-{}", &hash[..24.min(hash.len())], base36(checked_at)),
                        payload: semantic.payload.clone(),
                        revision: fresh.revision,
                        next_attempt_at: checked_at,
                    });
                    watch.last_result = Some("changed".into());
                } else {
                    watch.last_result =
                        Some(if outcome == WatchCheckOutcome::Baseline { "baseline" } else { "no_change" }.into());
                }
                Mutation::persist(Some(outcome))
            })
            .await
            .ok()
            .flatten()
            .flatten();
        let Some(outcome) = decision else { return WatchCheckOutcome::Skipped };
        if outcome != WatchCheckOutcome::Changed {
            return outcome;
        }
        let Some(fresh) = self.store.list(&routine.id).await else { return WatchCheckOutcome::Skipped };
        let Some(pending) = fresh.watch.as_ref().and_then(|watch| watch.pending.clone()) else {
            return WatchCheckOutcome::Skipped;
        };
        if self.deliver_pending(&fresh, pending).await {
            WatchCheckOutcome::Changed
        } else {
            WatchCheckOutcome::Skipped
        }
    }

    async fn check_watch(
        &self,
        routine: crate::trigger_book::TaskTriggerRoutine,
        source: ScheduledTaskWatchSource,
        agent_proposed: bool,
    ) -> WatchCheckOutcome {
        if let Some(pending) = routine.watch.as_ref().and_then(|watch| watch.pending.clone()) {
            return if self.deliver_pending(&routine, pending).await {
                WatchCheckOutcome::Changed
            } else {
                WatchCheckOutcome::Skipped
            };
        }
        let revision = routine.revision;
        let every = match &routine.task.trigger {
            Some(ScheduledTaskTrigger::Watch { every_minutes, .. }) => u64::from(*every_minutes) * 60_000,
            _ => 5 * 60_000,
        };
        let checked_at = self.deps.now_ms();
        match &source {
            ScheduledTaskWatchSource::Url { url } => {
                if agent_proposed && is_private_watch_address(url) {
                    let message = "Agent-proposed watches may only check public addresses.";
                    return self.pause_now(&routine, message, false, checked_at, every).await;
                }
                match self.deps.fetch_url(url, agent_proposed).await {
                    WatchFetchOutcome::Err(error) => {
                        self.record_error(&routine, revision, &error, false, checked_at, every).await
                    }
                    WatchFetchOutcome::Ok(bytes) => {
                        let hash = watch_hash(&bytes);
                        let text = String::from_utf8_lossy(&bytes).into_owned();
                        let decision = self
                            .store
                            .mutate(&routine.id, |fresh| {
                                if !fresh.enabled || fresh.revision != revision {
                                    return Mutation::quiet(None);
                                }
                                let watch = fresh.watch.get_or_insert_with(WatchState::default);
                                watch.failures = 0;
                                watch.last_check_at = Some(checked_at);
                                watch.next_check_at = Some(checked_at + every);
                                watch.last_error = None;
                                watch.unsettled_failure = false;
                                if watch.hash.is_none() {
                                    watch.hash = Some(hash.clone());
                                    watch.snapshot = Some(text.chars().take(WATCH_SNAPSHOT_CHARS).collect());
                                    watch.same_since = Some(checked_at);
                                    watch.last_result = Some("baseline".into());
                                    return Mutation::persist(Some(WatchCheckOutcome::Baseline));
                                }
                                if watch.hash.as_deref() == Some(hash.as_str()) {
                                    watch.last_result = Some("no_change".into());
                                    return Mutation::persist(Some(WatchCheckOutcome::NoChange));
                                }
                                let before = watch.snapshot.clone().unwrap_or_default();
                                let payload = bot_watch_event_payload(&before, &text);
                                watch.hash = Some(hash.clone());
                                watch.snapshot = Some(text.chars().take(WATCH_SNAPSHOT_CHARS).collect());
                                watch.same_since = Some(checked_at);
                                watch.pending = Some(crate::trigger_book::PendingChange {
                                    event_id: format!("{}-{}", &hash[..24.min(hash.len())], base36(checked_at)),
                                    payload,
                                    revision: fresh.revision,
                                    next_attempt_at: checked_at,
                                });
                                watch.last_result = Some("changed".into());
                                Mutation::persist(Some(WatchCheckOutcome::Changed))
                            })
                            .await
                            .ok()
                            .flatten()
                            .flatten();
                        let Some(outcome) = decision else { return WatchCheckOutcome::Skipped };
                        if outcome != WatchCheckOutcome::Changed {
                            return outcome;
                        }
                        let Some(fresh) = self.store.list(&routine.id).await else {
                            return WatchCheckOutcome::Skipped;
                        };
                        let Some(pending) = fresh.watch.as_ref().and_then(|watch| watch.pending.clone()) else {
                            return WatchCheckOutcome::Skipped;
                        };
                        if self.deliver_pending(&fresh, pending).await {
                            WatchCheckOutcome::Changed
                        } else {
                            WatchCheckOutcome::Skipped
                        }
                    }
                }
            }
            // This watch runs through codemode (`check_now`).
            ScheduledTaskWatchSource::Codemode { .. } => WatchCheckOutcome::Skipped,
            ScheduledTaskWatchSource::Script { script } => {
                let resolved = match self.deps.resolve_script(&routine.task, script).await {
                    Ok(resolved) => resolved,
                    Err(error) => {
                        let bounded: String = error.chars().take(200).collect();
                        if error == crate::store::SCRIPT_REVIEW_REQUIRED {
                            return self.pause_now(&routine, &bounded, false, checked_at, every).await;
                        }
                        return self.record_error(&routine, revision, &bounded, false, checked_at, every).await;
                    }
                };
                let state_dir = self.deps.check_state_dir().await;
                drop(std::fs::create_dir_all(&state_dir));
                let state_file = state_dir.join(task_check_state_file_name(&routine.id));
                let run_index = routine.check_runs;
                let mut options = BoundScriptRunOptions::new(&resolved.cwd);
                options.env.insert("AIDEN_CHECK_STATE".to_owned(), state_file.to_string_lossy().into_owned());
                options.env.insert("AIDEN_CHECK_RUNS".to_owned(), run_index.to_string());
                let executed = match &resolved.binding {
                    Some(binding) => {
                        run_bound_scheduled_script(Some(binding), options, None::<fn() -> std::future::Ready<()>>).await
                    }
                    None => run_scheduled_script(&resolved.path, options).await,
                };
                if let Ok(bytes) = std::fs::read(&state_file)
                    && bytes.len() > WATCH_STATE_MAX_BYTES
                {
                    drop(std::fs::write(&state_file, &bytes[..WATCH_STATE_MAX_BYTES]));
                }
                enum ScriptOutcome {
                    Failed(String),
                    Exited(String),
                    Output(String),
                }
                let outcome = match executed {
                    Err(error) => ScriptOutcome::Failed(error.chars().take(200).collect()),
                    Ok(out) if out.exit_code != Some(0) => ScriptOutcome::Exited(if out.stderr.trim().is_empty() {
                        match out.exit_code {
                            Some(code) => format!("{script} exited with code {code}."),
                            None => format!("{script} was stopped by a signal."),
                        }
                    } else {
                        out.stderr.trim().chars().take(200).collect()
                    }),
                    Ok(out) => ScriptOutcome::Output(out.stdout),
                };
                self.store.count_check_run(&routine.id).await;
                match outcome {
                    ScriptOutcome::Failed(error) | ScriptOutcome::Exited(error) => {
                        self.record_error(&routine, revision, &error, false, checked_at, every).await
                    }
                    ScriptOutcome::Output(stdout) => {
                        let said = stdout.trim();
                        let decision = self
                            .store
                            .mutate(&routine.id, |fresh| {
                                if !fresh.enabled || fresh.revision != revision {
                                    return Mutation::quiet(None);
                                }
                                let watch = fresh.watch.get_or_insert_with(WatchState::default);
                                watch.failures = 0;
                                watch.last_check_at = Some(checked_at);
                                watch.next_check_at = Some(checked_at + every);
                                watch.last_error = None;
                                watch.unsettled_failure = false;
                                if said.is_empty() {
                                    watch.last_result = Some("no_change".into());
                                    return Mutation::persist(Some(WatchCheckOutcome::NoChange));
                                }
                                watch.pending = Some(crate::trigger_book::PendingChange {
                                    event_id: format!("{}-{}", &watch_hash(said.as_bytes())[..24], base36(checked_at)),
                                    payload: said.chars().take(TASK_TRIGGER_PAYLOAD_CHARS).collect(),
                                    revision: fresh.revision,
                                    next_attempt_at: checked_at,
                                });
                                watch.last_result = Some("changed".into());
                                Mutation::persist(Some(WatchCheckOutcome::Changed))
                            })
                            .await
                            .ok()
                            .flatten()
                            .flatten();
                        let Some(outcome) = decision else { return WatchCheckOutcome::Skipped };
                        if outcome != WatchCheckOutcome::Changed {
                            return outcome;
                        }
                        let Some(fresh) = self.store.list(&routine.id).await else {
                            return WatchCheckOutcome::Skipped;
                        };
                        let Some(pending) = fresh.watch.as_ref().and_then(|watch| watch.pending.clone()) else {
                            return WatchCheckOutcome::Skipped;
                        };
                        if self.deliver_pending(&fresh, pending).await {
                            WatchCheckOutcome::Changed
                        } else {
                            WatchCheckOutcome::Skipped
                        }
                    }
                }
            }
        }
    }

    pub(crate) async fn record_error(
        &self,
        routine: &crate::trigger_book::TaskTriggerRoutine,
        revision: u64,
        error: &str,
        pause: bool,
        checked_at: u64,
        every: u64,
    ) -> WatchCheckOutcome {
        let decision = self
            .store
            .mutate(&routine.id, |fresh| {
                if !fresh.enabled || fresh.revision != revision {
                    return Mutation::quiet(None);
                }
                let watch = fresh.watch.get_or_insert_with(WatchState::default);
                let failures = watch.failures + 1;
                watch.failures = failures;
                watch.last_error = Some(error.chars().take(200).collect());
                watch.last_result = Some("error".into());
                watch.last_check_at = Some(checked_at);
                watch.next_check_at = Some(checked_at + every);
                let pause = pause || failures >= WATCH_FAILURES_BEFORE_PAUSE;
                if pause {
                    fresh.enabled = false;
                }
                Mutation::persist(Some((pause, failures)))
            })
            .await
            .ok()
            .flatten()
            .flatten();
        match decision {
            Some((true, failures)) => {
                self.deps.notify_paused(&routine.task, error, failures >= WATCH_FAILURES_BEFORE_PAUSE).await;
                WatchCheckOutcome::Paused
            }
            Some((false, _)) => WatchCheckOutcome::Error,
            None => WatchCheckOutcome::Skipped,
        }
    }

    async fn pause_now(
        &self,
        routine: &crate::trigger_book::TaskTriggerRoutine,
        error: &str,
        after_failures: bool,
        checked_at: u64,
        every: u64,
    ) -> WatchCheckOutcome {
        let decision = self
            .store
            .mutate(&routine.id, |fresh| {
                let watch = fresh.watch.get_or_insert_with(WatchState::default);
                watch.last_error = Some(error.chars().take(200).collect());
                watch.last_result = Some("error".into());
                watch.last_check_at = Some(checked_at);
                watch.next_check_at = Some(checked_at + every);
                if after_failures {
                    watch.failures = watch.failures.max(WATCH_FAILURES_BEFORE_PAUSE);
                }
                fresh.enabled = false;
                Mutation::persist(WatchCheckOutcome::Paused)
            })
            .await
            .ok()
            .flatten();
        self.deps.notify_paused(&routine.task, error, after_failures).await;
        decision.unwrap_or(WatchCheckOutcome::Paused)
    }

    /// Hand the saved transition to the dispatcher; a rejected hand-off is retried next check.
    pub(crate) async fn deliver_pending(
        &self,
        routine: &crate::trigger_book::TaskTriggerRoutine,
        pending: crate::trigger_book::PendingChange,
    ) -> bool {
        let admission = self
            .emit_event(&routine.id, pending.event_id.clone(), pending.payload.clone(), Some(pending.revision))
            .await;
        // A hand-off the book couldn't save is retried like a refused one.
        let accepted = match &admission {
            Ok(admission) => admission.accepted(),
            Err(error) => {
                self.deps.on_error(error);
                false
            }
        };
        let health_unchanged = routine.watch.as_ref().is_some_and(|watch| watch.failures == 0);
        let decision = self
            .store
            .mutate(&routine.id, |fresh| {
                let Some(watch) = fresh.watch.as_mut() else { return Mutation::quiet(false) };
                let Some(current) = watch.pending.as_ref() else { return Mutation::quiet(false) };
                if current.event_id != pending.event_id || current.revision != pending.revision {
                    return Mutation::quiet(false);
                }
                if accepted {
                    watch.pending = None;
                    if health_unchanged {
                        watch.failures = 0;
                        watch.last_result = Some("changed".into());
                    }
                    Mutation::persist(true)
                } else {
                    let mut retry = pending.clone();
                    retry.next_attempt_at = self.deps.now_ms() + 60_000;
                    watch.pending = Some(retry);
                    Mutation::quiet(false)
                }
            })
            .await
            .ok()
            .flatten();
        decision == Some(true)
    }

    /// `dispatcher.emit`: dedupe, the day's cap, the gap, and the receipt that owns the run.
    async fn emit_event(
        &self,
        task_id: &str,
        event_id: String,
        payload: String,
        watch_revision: Option<u64>,
    ) -> Result<Admission, String> {
        if self.life.stopped.load(Ordering::SeqCst) || !self.deps.is_active() {
            return Ok(Admission::Disabled);
        }
        let payload: String = payload.chars().take(TASK_TRIGGER_PAYLOAD_CHARS).collect();
        let now = self.deps.now_ms();
        let today = day_key(now, &self.deps.time_zone());
        let decision = self
            .store
            .mutate(task_id, |routine| {
                if !routine.enabled || watch_revision.is_some_and(|revision| routine.revision != revision) {
                    return Mutation::quiet(Admission::Disabled);
                }
                if routine.seen_event_ids.iter().any(|seen| seen == &event_id)
                    || routine.held.as_ref().is_some_and(|held| held.event_id == event_id)
                    || routine.running.iter().any(|receipt| receipt.event_id == event_id)
                {
                    return Mutation::quiet(Admission::Duplicate);
                }
                routine.seen_event_ids.push(event_id.clone());
                if routine.seen_event_ids.len() > crate::trigger_book::SEEN_EVENT_IDS_MAX {
                    let excess = routine.seen_event_ids.len() - crate::trigger_book::SEEN_EVENT_IDS_MAX;
                    routine.seen_event_ids.drain(..excess);
                }
                let gap = gap_ms(&routine.task);
                let count = routine.day.as_ref().map_or(0, |day| day.count_for(&today));
                if count >= TRIGGER_PER_DAY_LIMIT {
                    return Mutation::persist(Admission::DailyLimit);
                }
                let gap_ends = routine.last_run_at.unwrap_or(0).saturating_add(gap);
                let full = routine.running.len() >= crate::trigger_book::EVENT_RUNNING_MAX;
                let next_allowed = if full { gap_ends.max(now.saturating_add(gap)) } else { gap_ends };
                if now < next_allowed {
                    let already_held = routine.held.is_some();
                    let link = matches!(routine.task.trigger, Some(ScheduledTaskTrigger::Webhook { .. }));
                    let merged = match routine.held.as_ref() {
                        Some(held) => combine_held(link, &held.payload, Some(&payload)),
                        None => payload.clone(),
                    };
                    routine.held = Some(EventReceipt {
                        event_id: event_id.clone(),
                        payload: merged,
                        at: now,
                        watch_revision,
                        retries: None,
                    });
                    return Mutation::persist(Admission::Held { at: next_allowed, arm: !already_held });
                }
                routine.running.push(EventReceipt {
                    event_id: event_id.clone(),
                    payload: payload.clone(),
                    at: now,
                    watch_revision,
                    retries: None,
                });
                routine.last_run_at = Some(now);
                routine.day = Some(DayCount { key: today, count: count + 1 });
                Mutation::persist(Admission::Queued)
            })
            .await?
            .unwrap_or(Admission::Disabled);
        if let Admission::Held { at, arm } = &decision
            && *arm
        {
            arm_held(&self.shared(), task_id, at.saturating_sub(now));
        }
        if matches!(&decision, Admission::Queued) {
            // TS `track(start(...))`: the run goes on by itself, so a link's caller gets its 202 (and
            // a check its result) as soon as the receipt is saved, never after the model is done.
            let shared = self.shared();
            spawn_tracked(Arc::clone(&shared), claim_and_start(shared, task_id.to_owned(), event_id));
        }
        Ok(decision)
    }

    /// `heldDropped`: shows the drop card and, for a link, its log line; each part shown once.
    async fn held_dropped(
        &self,
        routine: &crate::trigger_book::TaskTriggerRoutine,
        held: &EventReceipt,
        reason: DropReason,
        already: Vec<String>,
    ) -> HeldDropOutcome {
        let link = matches!(routine.task.trigger, Some(ScheduledTaskTrigger::Webhook { .. }));
        let mut done = already;
        let attempt: Result<(), String> = async {
            if !done.iter().any(|part| part == "card") {
                let (summary, text) = drop_card(&routine.task, reason);
                self.deps.dropped(&routine.task, &summary, &text).await?;
                done.push("card".to_owned());
            }
            if link && !done.iter().any(|part| part == "log") {
                let (entry, options) = match reason {
                    DropReason::DailyLimit => (
                        TaskLinkLogEntry {
                            at: self.deps.now_ms(),
                            outcome: "daily_limit".to_owned(),
                            preview: "Held calls dropped: today's runs were used up.".to_owned(),
                            repeats: None,
                        },
                        AppendLogOptions::default(),
                    ),
                    DropReason::Retries => (
                        TaskLinkLogEntry {
                            at: self.deps.now_ms(),
                            outcome: "dropped".to_owned(),
                            preview: "Held calls dropped: they couldn't be delivered.".to_owned(),
                            repeats: None,
                        },
                        AppendLogOptions { coalesce: false, key: Some(format!("{}:retries:log", held.event_id)) },
                    ),
                };
                self.store.append_log(&routine.id, entry, options).await?;
            }
            if !done.iter().any(|part| part == "log") {
                done.push("log".to_owned());
            }
            Ok(())
        }
        .await;
        self.deps.changed(&routine.id);
        HeldDropOutcome { done, failed: attempt.err() }
    }

    /// `settleReceipt`: drop the run's receipt once its run is recorded.
    async fn settle_receipt(&self, task_id: &str, event_id: &str) {
        drop(
            self.store
                .mutate(task_id, |fresh| {
                    let before = fresh.running.len();
                    fresh.running.retain(|receipt| receipt.event_id != event_id);
                    if before == fresh.running.len() { Mutation::quiet(()) } else { Mutation::persist(()) }
                })
                .await,
        );
    }

    /// `requeue`: hold a payload again for the next allowed run, in the write that settles this
    /// run's receipt; refund its place in the day's count, and keep `not_before` waiting. Past
    /// `TASK_TRIGGER_RETRIES` the payload is dropped instead, with a saved drop notice shown once.
    async fn hold_again(
        &self,
        routine: &crate::trigger_book::TaskTriggerRoutine,
        event: EventReceipt,
        settles: &str,
        refund: bool,
        not_before: Option<u64>,
    ) -> Result<Option<u64>, String> {
        let now = self.deps.now_ms();
        let retries = event.retries.unwrap_or(0) + 1;
        let link = matches!(routine.task.trigger, Some(ScheduledTaskTrigger::Webhook { .. }));
        let mut dropped = false;
        let saved = self
            .store
            .mutate(&routine.id, |fresh| {
                if fresh.held.as_ref().is_some_and(|held| held.event_id == event.event_id) {
                    return Mutation::quiet(None);
                }
                if !fresh.running.iter().any(|receipt| receipt.event_id == settles) {
                    return Mutation::quiet(None);
                }
                fresh.running.retain(|receipt| receipt.event_id != settles);
                if refund
                    && let Some(day) = fresh.day.as_mut()
                    && day.count > 0
                {
                    day.count -= 1;
                }
                if !fresh.enabled {
                    return Mutation::persist(None);
                }
                if retries > TASK_TRIGGER_RETRIES {
                    dropped = true;
                    let notice = crate::trigger_book::DropNotice {
                        id: format!("{}:retries", event.event_id),
                        reason: "retries".into(),
                        held: EventReceipt {
                            event_id: event.event_id.clone(),
                            payload: event.payload.clone(),
                            at: now,
                            watch_revision: event.watch_revision,
                            retries: Some(retries - 1),
                        },
                        done: Vec::new(),
                        failures: None,
                    };
                    fresh.drop_notices.retain(|existing| existing.id != notice.id);
                    fresh.drop_notices.push(notice);
                    return Mutation::persist(None);
                }
                let combined =
                    combine_held(link, &event.payload, fresh.held.as_ref().map(|held| held.payload.as_str()));
                let held = match fresh.held.take() {
                    Some(existing) => EventReceipt {
                        payload: combined,
                        retries: Some(existing.retries.unwrap_or(0).max(retries)),
                        ..existing
                    },
                    None => EventReceipt {
                        event_id: event.event_id.clone(),
                        payload: combined,
                        at: now,
                        watch_revision: event.watch_revision,
                        retries: Some(retries),
                    },
                };
                fresh.held = Some(held);
                let gap = gap_ms(&fresh.task);
                if let Some(not_before) = not_before {
                    fresh.last_run_at = Some(fresh.last_run_at.unwrap_or(0).max(not_before.saturating_sub(gap)));
                }
                Mutation::persist(Some(fresh.last_run_at.unwrap_or(0).saturating_add(gap)))
            })
            .await?;
        let at = saved.flatten();
        if dropped {
            show_drops_task(self.shared(), routine.id.clone(), 0).await;
        }
        Ok(at)
    }
}

/// What showing a drop notice achieved so far.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldDropOutcome {
    done: Vec<String>,
    failed: Option<String>,
}

/// `runOnce`: one run per event id, held again when its chat was busy, backed off on failure.
async fn run_once(inner: &Inner, routine: &crate::trigger_book::TaskTriggerRoutine, event: EventReceipt) {
    let key = format!("{}\u{0}{}", routine.id, event.event_id);
    if !inner.active.lock().unwrap_or_else(PoisonError::into_inner).insert(key.clone()) {
        return;
    }
    let _active = ActiveRun { active: Arc::clone(&inner.active), key };
    let Ok(_permit) = Arc::clone(&inner.concurrency).acquire_owned().await else { return };
    if inner.life.stopped.load(Ordering::SeqCst) {
        return;
    }
    let run_id = format!("event:{}:{}", routine.id, event.event_id);
    if let Some(recorded) = inner.deps.find_run(&routine.id, &run_id).await
        && recorded.result != ScheduledRunResult::Blocked
        && !undelivered(&recorded)
    {
        inner.settle_receipt(&routine.id, &event.event_id).await;
        return;
    }
    let Some(task) = inner.store.list(&routine.id).await else { return };
    let link = matches!(routine.task.trigger, Some(ScheduledTaskTrigger::Webhook { .. }));
    let source = if link { "webhook" } else { "watch" };
    let payload = if link {
        crate::link_trigger::link_event_text(&event.payload, TASK_TRIGGER_PAYLOAD_CHARS)
    } else {
        event.payload.clone()
    };
    let trigger_event = TriggerEvent { event_id: event.event_id.clone(), source: source.to_owned(), payload };
    match inner.deps.run_event(&routine.id, trigger_event, &run_id).await {
        Ok(run) => {
            if inner.life.stopped.load(Ordering::SeqCst) {
                return;
            }
            if undelivered(&run) {
                let budget = run.skip_reason.as_deref() == Some("chat_budget");
                let now = inner.deps.now_ms();
                let new_id = format!("{}~{}", utf16_prefix(&event.event_id, 120), base36(now));
                let requeue_event = EventReceipt {
                    event_id: new_id,
                    payload: event.payload.clone(),
                    at: event.at,
                    watch_revision: event.watch_revision,
                    retries: event.retries,
                };
                let not_before = budget.then(|| now.saturating_add(CHAT_BUDGET_RETRY_MS));
                match inner.hold_again(&task, requeue_event, &event.event_id, true, not_before).await {
                    Ok(Some(at)) => {
                        arm_held(&inner.shared(), &task.id, at.saturating_sub(inner.deps.now_ms()));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        inner.deps.on_error(&error);
                        let shared = inner.shared();
                        reconcile_requeue(
                            Arc::clone(&shared),
                            task.id.clone(),
                            Some(event.event_id.clone()),
                            not_before,
                            0,
                        )
                        .await;
                    }
                }
            } else {
                inner.settle_receipt(&routine.id, &event.event_id).await;
            }
        }
        Err(error) => {
            if inner.life.stopped.load(Ordering::SeqCst) {
                return;
            }
            inner.deps.on_error(&error);
            if inner.deps.is_ineligible_error(&error) {
                inner.settle_receipt(&routine.id, &event.event_id).await;
                return;
            }
            let retries = event.retries.unwrap_or(0);
            let wait = TASK_TRIGGER_FAILURE_RETRY_MS
                .saturating_mul(1u64 << retries.min(20))
                .min(TASK_TRIGGER_FAILURE_RETRY_MAX_MS);
            let not_before = Some(inner.deps.now_ms().saturating_add(wait));
            let requeue_event = EventReceipt {
                event_id: event.event_id.clone(),
                payload: event.payload.clone(),
                at: event.at,
                watch_revision: event.watch_revision,
                retries: event.retries,
            };
            match inner.hold_again(&task, requeue_event, &event.event_id, true, not_before).await {
                Ok(Some(at)) => {
                    arm_held(&inner.shared(), &task.id, at.saturating_sub(inner.deps.now_ms()));
                }
                Ok(None) => {}
                Err(error) => {
                    inner.deps.on_error(&error);
                    let shared = inner.shared();
                    reconcile_requeue(
                        Arc::clone(&shared),
                        task.id.clone(),
                        Some(event.event_id.clone()),
                        not_before,
                        0,
                    )
                    .await;
                }
            }
        }
    }
}

/// Why a held change was dropped (`heldDropped`'s reason).
#[derive(Clone, Copy)]
enum DropReason {
    DailyLimit,
    Retries,
}

/// `heldDropped`'s card, word for word (a watch holds "the change").
fn drop_card(task: &ScheduledTask, reason: DropReason) -> (String, String) {
    let link = matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. }));
    let (what, were) = if link { ("the calls", "were") } else { ("the change", "was") };
    match reason {
        DropReason::DailyLimit => (
            format!("Today's {TRIGGER_PER_DAY_LIMIT} runs were used up"),
            format!(
                "Scheduled task \"{}\" already ran {TRIGGER_PER_DAY_LIMIT} times today, so {what} it was holding {were} dropped. It runs again tomorrow.",
                task.name
            ),
        ),
        DropReason::Retries => (
            "Couldn't deliver, dropped".to_owned(),
            format!(
                "Scheduled task \"{}\" tried {} times but couldn't deliver (its chat was busy or out of task runs, or the run couldn't start), so {what} it was holding {were} dropped. It runs again on the next {}.",
                task.name,
                TASK_TRIGGER_RETRIES + 1,
                if link { "call" } else { "change" }
            ),
        ),
    }
}

/// Leaves the in-flight set when its run settles, however it settles.
struct ActiveRun {
    active: Arc<Mutex<HashSet<String>>>,
    key: String,
}

impl Drop for ActiveRun {
    fn drop(&mut self) {
        self.active.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.key);
    }
}

/// `taskCheckStateFile`: an id's non-file characters become `_`.
pub fn task_check_state_file_name(task_id: &str) -> String {
    let safe: String =
        task_id
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || character == '_' || character == '-' { character } else { '_' }
            })
            .collect();
    format!("{safe}.state")
}

/// The book file's name, for the profile allowlist and the desktop wiring.
pub const TRIGGERS_FILE: &str = SCHEDULED_TASK_TRIGGERS_FILE;

/// A store over a file under `profile_dir` and the app's tasks (`scheduled-task-triggers-main.ts`).
pub fn file_trigger_store(
    profile_dir: &std::path::Path,
    tasks: Arc<dyn TriggerBookTasks>,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
) -> Arc<ScheduledTaskTriggerStore> {
    Arc::new(ScheduledTaskTriggerStore::new(
        Arc::new(crate::trigger_book::FileTriggerBookPersistence::open(profile_dir)),
        tasks,
        now,
    ))
}

/// Whether a task is a trigger task the runtime owns (re-exported for hosts).
pub fn owns_trigger_task(task: &ScheduledTask) -> bool {
    is_trigger_task(task)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_check_state_file_sanitizes_the_id() {
        assert_eq!(task_check_state_file_name("task-1"), "task-1.state");
        assert_eq!(task_check_state_file_name("a/b c"), "a_b_c.state");
    }

    #[test]
    fn the_page_diff_keeps_the_heading_and_both_sides() {
        let payload = bot_watch_event_payload("Status: all good", "Status: degraded");
        assert!(payload.contains("--- before"));
        assert!(payload.contains("-Status: all good"));
        assert!(payload.contains("+Status: degraded"));
        assert!(payload.contains("Now:\nStatus: degraded"));
    }
}
