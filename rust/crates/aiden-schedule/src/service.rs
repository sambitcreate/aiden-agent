//! Core scheduler service runtime (TS `main/services/schedule-service-core.ts`): one Cron job per
//! enabled timer task with an ownership token, `dispatch` (the running-slot reservation every run
//! takes before its task lookup), the startup lifecycle (per-task read, read-failure quarantine,
//! catch-up claim of exactly the missed fire), the Cron `catch` that records a failure outside the
//! execution boundary, the global kill switch, per-task lifecycle serialization, workspace
//! revocation/restoration and live-run cancellation settlement.
//!
//! The Cron jobs are timers the owner drives: the desktop's tick calls
//! [`ScheduleServiceCore::fire_due_jobs`] (croner fires a job when its next time arrives) and
//! [`ScheduleServiceCore::pump_catch_up`] (the catch-up queue's stagger timer).

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::{Mutex, watch};

use crate::store::{ScheduleStore, scheduled_task_script_name};
use crate::types::{ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskInput};

#[derive(Debug, Clone, Default)]
pub struct ServiceMutationOptions {
    pub expected_updated_at: Option<i64>,
    pub run_id: Option<String>,
    pub cancel: Option<watch::Receiver<bool>>,
}

impl ServiceMutationOptions {
    fn aborted(&self) -> bool {
        self.cancel.as_ref().is_some_and(|rx| *rx.borrow())
    }
}

/// TS `ScheduledRunTrigger` (the chat-task kinds; Bot routine kinds are v0.5): what started a run.
/// An automatic run carries the exact fire time it claimed; a manual run its own key; an event
/// run what a trigger saw happen (untrusted data for the model).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduledRunTrigger {
    Automatic { fire_time: i64 },
    Manual { key: String },
    Event { event_id: String, source: String, payload: String },
}

/// TS `ScheduleExecutionLike`: runs one task. A rejected run (`Err`) is a failure outside the
/// execution boundary: an automatic one is recorded by the Cron `catch`, a manual one is the
/// caller's error. The execution records the runs it finishes itself.
#[async_trait]
pub trait ScheduleExecutionPort: Send + Sync {
    async fn run(
        &self,
        task: ScheduledTask,
        run_id: Option<String>,
        trigger: ScheduledRunTrigger,
    ) -> Result<ScheduledRun, String>;
    fn cancel(&self, task_id: &str) -> bool;
    fn cancel_all(&self);
    /// Whether Bot routines can run here. While they can't, the service never arms them: claiming a
    /// fire nothing can run would spend it (and turn a one-time routine off) for good.
    fn runs_bot_routines(&self) -> bool {
        true
    }
}

pub trait ScheduleServiceEvents: Send + Sync {
    fn broadcast(&self, payload: Value);
    fn warn(&self, _message: &str) {}
    fn error(&self, _message: &str) {}
    /// TS `error(message, cause)`. The default reports the message alone.
    fn error_with(&self, message: &str, _cause: &str) {
        self.error(message);
    }
    /// TS `pausedAfterFailures(task, error)`: three failed runs in a row paused a chat task; one
    /// card where its runs land.
    fn paused_after_failures(&self, _task: &ScheduledTask, _error: &str) {}
}

#[derive(Default)]
pub struct NoopScheduleEvents;
impl ScheduleServiceEvents for NoopScheduleEvents {
    fn broadcast(&self, _payload: Value) {}
}

/// TS `verifyScriptBinding`: rechecks a script task's or script watch's reviewed file before it
/// is turned back on; an error (SCRIPT_REVIEW_REQUIRED) keeps it paused.
pub type ScriptBindingVerifier = Arc<dyn Fn(&ScheduledTask) -> Result<(), String> + Send + Sync>;

/// Why a task can no longer run at all (TS `ScheduledTaskIneligible.reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IneligibleReason {
    Missing,
    Paused,
    NoTrigger,
}

/// TS `latestBotOccurrence`: structured Bot recurrences coalesce sleep into their newest due occurrence.
pub fn latest_bot_occurrence(task: &ScheduledTask, due: i64, now: i64) -> Result<i64, String> {
    let Some(schedule) = task.routine_schedule.as_ref() else { return Ok(due) };
    if task.bot_id.is_none() || matches!(schedule, crate::types::BotRoutineSchedule::Once { .. }) || due > now {
        return Ok(due);
    }
    let window_start = due.max(now - 8 * 24 * 60 * 60_000) - 1;
    let mut next = crate::cron::next_scheduled_run(&task.cron, &task.timezone, window_start)?;
    let mut latest = due;
    let mut count = 0;
    while next <= now && count < 32 {
        latest = next;
        let following = crate::cron::next_scheduled_run(&task.cron, &task.timezone, next + 1)?;
        if following <= next {
            return Err("This routine's occurrences could not be determined safely.".to_owned());
        }
        next = following;
        count += 1;
    }
    if next <= now {
        return Err("This routine has too many due occurrences.".to_owned());
    }
    Ok(latest)
}

/// A dispatch that did not produce a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchError {
    /// TS `UnclaimableScheduledFire`: an automatic dispatch with no fire left to claim (its missed
    /// fire was already claimed, or its fire time has not arrived).
    Unclaimable(String),
    /// TS `ScheduledTaskIneligible`: deleted, paused or turned off, or no longer has a trigger.
    Ineligible { reason: IneligibleReason, message: String },
    /// Any other failure (cancelled, changed, a store or execution error).
    Failed(String),
}

impl DispatchError {
    pub fn message(&self) -> &str {
        match self {
            Self::Unclaimable(message) | Self::Failed(message) | Self::Ineligible { message, .. } => message,
        }
    }
}

impl From<String> for DispatchError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// TS `DispatchResult`.
pub enum Dispatched {
    /// `{ kind: "skipped", reason: "already-running" }`.
    Skipped,
    /// The reserved run; its completion.
    Started(tokio::task::JoinHandle<Result<ScheduledRun, DispatchError>>),
}

async fn completion(
    handle: tokio::task::JoinHandle<Result<ScheduledRun, DispatchError>>,
) -> Result<ScheduledRun, DispatchError> {
    match handle.await {
        Ok(result) => result,
        Err(error) => Err(DispatchError::Failed(format!("Scheduled task run stopped: {error}"))),
    }
}

pub type IsCurrent = Arc<dyn Fn() -> bool + Send + Sync>;
type DeferPolicy = Arc<dyn Fn() -> bool + Send + Sync>;

/// A started catch-up entry; hand it back to [`CatchUpAdmission::finish`] when its run settles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatchUpTicket {
    generation: u64,
}

/// TS `createCatchUpQueue`: bounded, staggered admission for missed scheduled runs, so a restart
/// after a long sleep does not start every overdue automation at once. Time is passed in (the
/// caller's clock) instead of a `setTimeout`: [`CatchUpAdmission::admit`] returns what may start
/// now, and [`CatchUpAdmission::next_start_at`] when a staggered entry may start. Deferred work
/// waits for the next `admit`; entries that stop being current are dropped.
pub struct CatchUpAdmission<T> {
    concurrency: usize,
    stagger_ms: i64,
    should_defer: DeferPolicy,
    pending: VecDeque<(T, IsCurrent)>,
    active: usize,
    generation: u64,
    last_start_at: Option<i64>,
}

impl<T> CatchUpAdmission<T> {
    pub fn new(concurrency: usize, stagger_ms: i64) -> Self {
        Self {
            concurrency: concurrency.max(1),
            stagger_ms: stagger_ms.max(0),
            should_defer: Arc::new(|| false),
            pending: VecDeque::new(),
            active: 0,
            generation: 0,
            last_start_at: None,
        }
    }

    pub fn enqueue(&mut self, entry: T, is_current: impl Fn() -> bool + Send + Sync + 'static) {
        self.pending.push_back((entry, Arc::new(is_current)));
    }

    /// True while catch-up should wait, for example while the screen is locked.
    pub fn set_defer_policy(&mut self, policy: impl Fn() -> bool + Send + Sync + 'static) {
        self.should_defer = Arc::new(policy);
    }

    /// TS `pump`: the entries that may start at `now` (dropping stale heads), at most
    /// `concurrency` running and `stagger_ms` between starts.
    pub fn admit(&mut self, now: i64) -> Vec<(T, CatchUpTicket)> {
        let mut started = Vec::new();
        loop {
            while self.pending.front().is_some_and(|(_, current)| !current()) {
                self.pending.pop_front();
            }
            if self.pending.is_empty() || self.active >= self.concurrency || (self.should_defer)() {
                break;
            }
            if self.last_start_at.is_some_and(|at| at + self.stagger_ms > now) {
                break;
            }
            let Some((entry, _)) = self.pending.pop_front() else { break };
            self.last_start_at = Some(now);
            self.active += 1;
            started.push((entry, CatchUpTicket { generation: self.generation }));
        }
        started
    }

    /// A started entry settled; frees its slot unless the queue was cleared since.
    pub fn finish(&mut self, ticket: CatchUpTicket) {
        if ticket.generation == self.generation {
            self.active = self.active.saturating_sub(1);
        }
    }

    /// When the stagger lets the next entry start (`None`: nothing is waiting on the stagger).
    pub fn next_start_at(&self) -> Option<i64> {
        if self.pending.is_empty() || self.active >= self.concurrency {
            return None;
        }
        self.last_start_at.map(|at| at + self.stagger_ms)
    }

    /// Drop queued work; runs already started are being cancelled and stop counting.
    pub fn clear(&mut self) {
        self.generation += 1;
        self.active = 0;
        self.last_start_at = None;
        self.pending.clear();
    }

    pub fn active(&self) -> usize {
        self.active
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    pub fn pending_entries(&self) -> impl Iterator<Item = &T> {
        self.pending.iter().map(|(entry, _)| entry)
    }
}

// ── Constants ────────────────────────────────────────────────────────────────────────────────

/// TS `CHAT_TASK_LATE_LIMIT_MS`: a chat task's automatic fire this late is skipped.
pub const CHAT_TASK_LATE_LIMIT_MS: i64 = 12 * 60 * 60_000;
/// TS `CHAT_TASK_FAILURES_TO_PAUSE`: failed runs in a row that pause a chat task.
pub const CHAT_TASK_FAILURES_TO_PAUSE: usize = 3;
/// TS `CATCH_UP_CONCURRENCY`: missed runs allowed to execute at once.
pub const CATCH_UP_CONCURRENCY: usize = 2;
/// TS `CATCH_UP_STAGGER_MS`: minimum spacing between catch-up starts.
pub const CATCH_UP_STAGGER_MS: i64 = 3_000;
/// TS `TOO_LATE_OUTPUT`.
pub const TOO_LATE_OUTPUT: &str = "Skipped: this run was more than 12 hours late (the computer was asleep or Aiden was closed). The task runs again at its next time.";
/// Prefix of the run ids the desktop and Remote mint for runs started by hand. Whether a run was
/// started by hand is its `by_hand` flag (TS `byHand`), not its id.
pub const MANUAL_RUN_ID_PREFIX: &str = "manual-";
/// TS `stopAndSettle`'s wait for cancelled runs.
const STOP_SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const CANCELLED: &str = "This scheduled task was cancelled.";
const CHANGED: &str = "This automation changed. Refresh it before trying again.";

/// TS `chatFireTooLate`: a chat task's missed fire runs once only when its most recent missed
/// time is under 12 hours ago.
pub fn chat_fire_too_late(task: &ScheduledTask, fire_time: i64, now: i64) -> bool {
    if task.bot_id.is_some() || now - fire_time <= CHAT_TASK_LATE_LIMIT_MS {
        return false;
    }
    match crate::cron::next_scheduled_run(&task.cron, &task.timezone, now - CHAT_TASK_LATE_LIMIT_MS) {
        Ok(next) => next > now,
        Err(_) => true,
    }
}

/// TS `failedRun`: a run that failed or was refused; a stopped run isn't a failure.
pub fn failed_run(run: &ScheduledRun) -> bool {
    run.result == ScheduledRunResult::Error
        || (run.result == ScheduledRunResult::Blocked && run.cancelled != Some(true))
}

fn always_current() -> bool {
    true
}

fn always() -> IsCurrent {
    Arc::new(always_current)
}

// ── Jobs and run slots ───────────────────────────────────────────────────────────────────────

/// TS `new Cron(task.cron, { name: "scheduled:<id>", paused: true, timezone, protect, catch })`:
/// one per enabled timer task. Its identity is the ownership token: a callback, claim or error
/// of a job that was replaced or stopped can never touch the task's current job.
pub struct ScheduledJob {
    task_id: String,
    cron: String,
    timezone: String,
    next_run: std::sync::Mutex<Option<i64>>,
    paused: AtomicBool,
    stopped: AtomicBool,
    /// croner `protect`: a callback still running blocks an overlapping one.
    busy: AtomicBool,
    /// The `isCurrent` the job was scheduled under.
    is_current: IsCurrent,
}

impl ScheduledJob {
    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    /// croner `name`.
    pub fn name(&self) -> String {
        format!("scheduled:{}", self.task_id)
    }

    /// croner `nextRun()`.
    pub fn next_run(&self) -> Option<i64> {
        *lock_std(&self.next_run)
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

/// TS `RunningTask`: the run slot a dispatch reserves before its task lookup.
struct RunningTask {
    cancel_requested: AtomicBool,
    automatic: bool,
    execution_started: AtomicBool,
    /// An automatic dispatch's owner (`options.isCurrent`).
    owner: Option<IsCurrent>,
    workspace_id: std::sync::Mutex<Option<String>>,
    workspace_ready: watch::Sender<bool>,
    done: watch::Sender<bool>,
}

impl RunningTask {
    /// TS `state.isCurrent`: `!cancelRequested && (!automatic || options.isCurrent())`.
    fn is_current(&self) -> bool {
        !self.cancel_requested.load(Ordering::SeqCst) && self.owner.as_ref().is_none_or(|owner| owner())
    }

    async fn settled(&self) {
        let mut done = self.done.subscribe();
        drop(done.wait_for(|done| *done).await);
    }

    async fn workspace_resolved(&self) {
        let mut ready = self.workspace_ready.subscribe();
        drop(ready.wait_for(|ready| *ready).await);
    }
}

/// What a dispatch runs.
#[derive(Clone)]
enum DispatchKind {
    /// A Cron fire or startup catch-up; `missed_at` is the overdue fire a catch-up claims.
    Automatic { is_current: IsCurrent, missed_at: Option<i64> },
    /// Run now.
    Manual,
    /// TS `runEvent`: a trigger's event.
    Event(ScheduledRunTrigger),
}

#[derive(Clone)]
struct DispatchOptions {
    run_id: Option<String>,
    expected_updated_at: Option<i64>,
    kind: DispatchKind,
}

/// A startup catch-up entry: claim exactly `missed_at` while `is_current` (the job it was queued
/// for is still the task's job).
struct MissedFire {
    task: ScheduledTask,
    missed_at: i64,
    is_current: IsCurrent,
}

struct ServiceState {
    started: bool,
    globally_enabled: bool,
    /// TS `startupRevision`: stop, restart and the kill switch make older startups (and the
    /// catch-up they queued) obsolete.
    startup_revision: u64,
    jobs: HashMap<String, Arc<ScheduledJob>>,
    running: HashMap<String, Arc<RunningTask>>,
    blocked_workspaces: HashSet<String>,
    /// Per task: runs started at or before this time do not count toward the failure streak
    /// (kept with the persisted `failure_paused_at`; the later of the two wins).
    streak_marks: HashMap<String, i64>,
}

impl Default for ServiceState {
    fn default() -> Self {
        Self {
            started: false,
            globally_enabled: true,
            startup_revision: 0,
            jobs: HashMap::new(),
            running: HashMap::new(),
            blocked_workspaces: HashSet::new(),
            streak_marks: HashMap::new(),
        }
    }
}

fn lock_std<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub struct ScheduleServiceCore {
    store: Arc<ScheduleStore>,
    execution: Arc<dyn ScheduleExecutionPort>,
    events: Arc<dyn ScheduleServiceEvents>,
    /// Never held across an await, and never while an `is_current` closure runs (they lock it).
    state: Arc<std::sync::Mutex<ServiceState>>,
    /// TS `withTaskLifecycle`: per-task FIFO serialization of lifecycle changes.
    task_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    manual_run_sequence: AtomicU64,
    missed_runs: std::sync::Mutex<CatchUpAdmission<MissedFire>>,
    script_verifier: std::sync::Mutex<Option<ScriptBindingVerifier>>,
}

impl ScheduleServiceCore {
    pub fn new(
        store: Arc<ScheduleStore>,
        execution: Arc<dyn ScheduleExecutionPort>,
        events: Arc<dyn ScheduleServiceEvents>,
    ) -> Self {
        Self {
            store,
            execution,
            events,
            state: Arc::new(std::sync::Mutex::new(ServiceState::default())),
            task_locks: Mutex::new(HashMap::new()),
            manual_run_sequence: AtomicU64::new(0),
            missed_runs: std::sync::Mutex::new(CatchUpAdmission::new(CATCH_UP_CONCURRENCY, CATCH_UP_STAGGER_MS)),
            script_verifier: std::sync::Mutex::new(None),
        }
    }

    /// Wire TS `verifyScriptBinding`. Without it, resuming a script task fails closed.
    pub fn set_script_verifier(&self, verifier: Option<ScriptBindingVerifier>) {
        *lock_std(&self.script_verifier) = verifier;
    }

    fn st(&self) -> std::sync::MutexGuard<'_, ServiceState> {
        lock_std(&self.state)
    }

    fn weak_state(&self) -> Weak<std::sync::Mutex<ServiceState>> {
        Arc::downgrade(&self.state)
    }

    async fn task_lock(&self, task_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.task_locks.lock().await;
        map.entry(task_id.to_string()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    /// TS `startupRevision`-scoped `isCurrent`: `started && startupRevision === revision`.
    fn startup_owner(&self, revision: u64) -> IsCurrent {
        let state = self.weak_state();
        Arc::new(move || {
            state.upgrade().is_some_and(|state| {
                let st = lock_std(&state);
                st.started && st.startup_revision == revision
            })
        })
    }

    /// TS `ownsJob`: `isCurrent() && started && globallyEnabled && jobs.get(id) === job`.
    fn job_owner(&self, job: &Arc<ScheduledJob>) -> IsCurrent {
        let state = self.weak_state();
        let job = Arc::downgrade(job);
        Arc::new(move || {
            let Some(job) = job.upgrade() else { return false };
            if !(job.is_current)() {
                return false;
            }
            state.upgrade().is_some_and(|state| {
                let st = lock_std(&state);
                st.started
                    && st.globally_enabled
                    && st.jobs.get(&job.task_id).is_some_and(|current| Arc::ptr_eq(current, &job))
            })
        })
    }

    /// TS `ownsCatchup`: the startup is current and `job` is still the task's job.
    fn catch_up_owner(&self, is_current: IsCurrent, job: &Arc<ScheduledJob>) -> IsCurrent {
        let state = self.weak_state();
        let job = Arc::downgrade(job);
        Arc::new(move || {
            if !is_current() {
                return false;
            }
            let Some(job) = job.upgrade() else { return false };
            state.upgrade().is_some_and(|state| {
                lock_std(&state).jobs.get(&job.task_id).is_some_and(|current| Arc::ptr_eq(current, &job))
            })
        })
    }

    /// TS `stopJob`.
    fn stop_job(&self, task_id: &str) {
        if let Some(job) = self.st().jobs.remove(task_id) {
            job.stop();
        }
    }

    fn stop_all_jobs(&self) {
        let jobs: Vec<Arc<ScheduledJob>> = self.st().jobs.drain().map(|(_, job)| job).collect();
        for job in jobs {
            job.stop();
        }
    }

    // ── Queries ──────────────────────────────────────────────────────────────────────────────

    /// TS `isActive()`: started and switched on.
    pub async fn is_active(&self) -> bool {
        self.try_is_active()
    }

    /// TS `isActive()` (synchronous, as TS): what a link or a check asks before it does anything.
    pub fn try_is_active(&self) -> bool {
        let st = self.st();
        st.started && st.globally_enabled
    }

    /// Whether scheduled tasks are switched on (`isActive` without `started`).
    pub async fn is_globally_enabled(&self) -> bool {
        self.st().globally_enabled
    }

    /// TS `isRunning(id)`.
    pub async fn is_running(&self, task_id: &str) -> bool {
        self.try_is_running(task_id)
    }

    /// TS `isRunning(id)` (synchronous, as TS).
    pub fn try_is_running(&self, task_id: &str) -> bool {
        self.st().running.contains_key(task_id)
    }

    /// Whether the task has a live Cron job (TS `scheduledJobs.some(name === "scheduled:<id>")`).
    pub async fn is_armed(&self, task_id: &str) -> bool {
        self.st().jobs.contains_key(task_id)
    }

    /// The task's current Cron job (TS `scheduledJobs.find(name === "scheduled:<id>")`).
    pub fn job(&self, task_id: &str) -> Option<Arc<ScheduledJob>> {
        self.st().jobs.get(task_id).cloned()
    }

    /// The earliest next fire of a live job, for the owner's timer.
    pub fn next_job_fire_at(&self) -> Option<i64> {
        self.st()
            .jobs
            .values()
            .filter(|job| !job.paused.load(Ordering::SeqCst) && !job.is_stopped())
            .filter_map(|job| job.next_run())
            .min()
    }

    async fn streak_since(&self, task_id: &str) -> i64 {
        self.st().streak_marks.get(task_id).copied().unwrap_or(0)
    }

    /// A task turned back on starts a new failure streak. The store persists this as
    /// `failure_paused_at` when a task is turned on (TS `failurePausedAt`); this in-memory mark
    /// only adds to it.
    pub async fn mark_streak_start(&self, task_id: &str) {
        let now = self.store.now_ms();
        self.st().streak_marks.insert(task_id.to_string(), now);
    }

    // ── Lifecycle ────────────────────────────────────────────────────────────────────────────

    /// TS `start()` with the current kill-switch state (see [`ScheduleServiceCore::start_with_settings`]).
    pub async fn start(self: &Arc<Self>) -> Result<(), String> {
        let enabled = self.st().globally_enabled;
        self.start_with_settings(async move { Ok(enabled) }).await
    }

    /// TS `start()`: reads whether scheduled tasks are on, then, per enabled task under its
    /// lifecycle lock, settles a cancelled predecessor run, re-reads the task, schedules its job
    /// (an overdue task keeps its `nextRunAt`) and queues a catch-up that claims exactly the missed
    /// fire. A task whose read or scheduling fails is turned off with "Needs attention: …"; that
    /// quarantine is refused once this startup is obsolete. A stop, restart or kill-switch change
    /// makes the whole startup obsolete: it neither applies settings, schedules, quarantines nor
    /// fails the newer one. A current settings or list failure leaves the service stopped, so a
    /// later start retries.
    pub async fn start_with_settings(
        self: &Arc<Self>,
        globally_enabled: impl Future<Output = Result<bool, String>>,
    ) -> Result<(), String> {
        let revision = {
            let mut st = self.st();
            if st.started {
                return Ok(());
            }
            st.started = true;
            st.startup_revision += 1;
            st.startup_revision
        };
        let is_current = self.startup_owner(revision);
        match self.start_current(globally_enabled, &is_current).await {
            Ok(()) => Ok(()),
            Err(error) => {
                if !is_current() {
                    return Ok(());
                }
                self.st().started = false;
                self.stop_all_jobs();
                Err(error)
            }
        }
    }

    async fn start_current(
        self: &Arc<Self>,
        globally_enabled: impl Future<Output = Result<bool, String>>,
        is_current: &IsCurrent,
    ) -> Result<(), String> {
        let enabled = globally_enabled.await?;
        if !is_current() {
            return Ok(());
        }
        self.st().globally_enabled = enabled;
        if !enabled {
            return Ok(());
        }
        let now = self.store.now_ms();
        let tasks = self.store.list_checked().await?;
        if !is_current() {
            return Ok(());
        }
        for task in tasks {
            if !task.enabled {
                continue;
            }
            let lock = self.task_lock(&task.id).await;
            let latest = {
                let _guard = lock.lock().await;
                if !is_current() {
                    None
                } else {
                    match self.start_task(&task.id, is_current, now).await {
                        Ok(latest) => latest,
                        Err(error) => {
                            self.quarantine(&task.id, &error, is_current).await?;
                            None
                        }
                    }
                }
            };
            if !is_current() {
                return Ok(());
            }
            let Some(latest) = latest else { continue };
            let Some(missed_at) = latest.next_run_at.filter(|at| *at < now) else { continue };
            let Some(job) = self.job(&latest.id) else { continue };
            // Claim exactly the fire that was missed: if the Cron claims it first while this
            // entry waits (deferred or staggered), there is nothing to run.
            let owns_catch_up = self.catch_up_owner(Arc::clone(is_current), &job);
            let entry_current = Arc::clone(&owns_catch_up);
            lock_std(&self.missed_runs)
                .enqueue(MissedFire { task: latest, missed_at, is_current: owns_catch_up }, move || entry_current());
            self.pump_catch_up(self.store.now_ms());
        }
        Ok(())
    }

    /// One task of TS `start()`'s loop, inside its lifecycle lock.
    async fn start_task(
        &self,
        task_id: &str,
        is_current: &IsCurrent,
        now: i64,
    ) -> Result<Option<ScheduledTask>, String> {
        // A restart must not lose its catch-up to the cancelled predecessor still occupying the
        // run slot while its persistence settles.
        let cancelled_predecessor =
            self.st().running.get(task_id).is_some_and(|run| run.cancel_requested.load(Ordering::SeqCst));
        if cancelled_predecessor {
            self.cancel_and_settle(Some(task_id)).await;
        }
        if !is_current() {
            return Ok(None);
        }
        let current = self.store.get_checked(task_id).await?;
        let Some(current) = current.filter(|current| current.enabled) else { return Ok(None) };
        if !is_current() {
            return Ok(None);
        }
        let missed = current.next_run_at.is_some_and(|at| at < now);
        self.schedule(&current, Arc::clone(is_current), missed).await?;
        Ok(Some(current))
    }

    /// TS `start()`'s catch: the task is turned off with why, unless this startup is obsolete.
    async fn quarantine(&self, task_id: &str, error: &str, is_current: &IsCurrent) -> Result<(), String> {
        if !is_current() {
            return Ok(());
        }
        self.stop_job(task_id);
        let patch = crate::store::RuntimePatch {
            enabled: Some(false),
            next_run_at: Some(None),
            last_result: Some(ScheduledRunResult::Error),
            last_error: Some(Some(format!("Needs attention: {error}"))),
            ..Default::default()
        };
        let owner = Arc::clone(is_current);
        self.store.update_runtime_if(task_id, patch, &move || owner()).await?;
        if !is_current() {
            return Ok(());
        }
        self.events.error_with(&format!("Could not schedule task {task_id}; it was disabled."), error);
        Ok(())
    }

    /// TS `stop()`: makes running startups obsolete, drops queued catch-up, stops every job and
    /// cancels every run.
    pub async fn stop(&self) {
        self.stop_now();
    }

    /// [`ScheduleServiceCore::stop`] from synchronous code.
    pub fn stop_now(&self) {
        let jobs: Vec<Arc<ScheduledJob>> = {
            let mut st = self.st();
            st.startup_revision += 1;
            st.started = false;
            for run in st.running.values() {
                run.cancel_requested.store(true, Ordering::SeqCst);
            }
            st.jobs.drain().map(|(_, job)| job).collect()
        };
        for job in jobs {
            job.stop();
        }
        lock_std(&self.missed_runs).clear();
        self.execution.cancel_all();
    }

    /// TS `stopAndSettle()`: stop, then wait (at most five seconds) for the cancelled runs.
    pub async fn stop_and_settle(&self) {
        self.stop_now();
        if tokio::time::timeout(STOP_SETTLE_TIMEOUT, self.cancel_and_settle(None)).await.is_err() {
            let left = self.st().running.len();
            self.events.warn(&format!("Timed out waiting for {left} scheduled task run(s) during shutdown."));
        }
    }

    /// TS `setGlobalEnabled(enabled)`: explicit settings changes own scheduling from here on
    /// (pending startup reads must not restore old settings or dispatch catch-up). Off stops every
    /// job and settles every run; on reschedules every enabled task from now.
    pub async fn set_global_enabled(&self, enabled: bool) -> Result<(), String> {
        {
            let mut st = self.st();
            st.startup_revision += 1;
            st.globally_enabled = enabled;
        }
        if enabled {
            self.reschedule_all().await?;
        } else {
            self.stop_all_jobs();
            self.cancel_and_settle(None).await;
        }
        self.events.broadcast(serde_json::json!({ "globallyEnabled": enabled }));
        Ok(())
    }

    /// TS `rescheduleAll()`.
    async fn reschedule_all(&self) -> Result<(), String> {
        self.stop_all_jobs();
        {
            let st = self.st();
            if !st.started || !st.globally_enabled {
                return Ok(());
            }
        }
        for task in self.store.list_checked().await? {
            if !task.enabled {
                continue;
            }
            let lock = self.task_lock(&task.id).await;
            let _guard = lock.lock().await;
            if let Some(latest) = self.store.get_checked(&task.id).await?.filter(|t| t.enabled) {
                self.schedule(&latest, always(), false).await?;
            }
        }
        Ok(())
    }

    /// TS `schedule(task, isCurrent, preserveNextRunAt)`: replaces the task's job. While the
    /// service runs and the task is on (and its workspace is not blocked), a new job is made
    /// (paused), the task's `nextRunAt` is set to the job's next time unless an overdue startup
    /// task keeps its missed fire, and the job resumes only while it still owns the task.
    async fn schedule(
        &self,
        task: &ScheduledTask,
        is_current: IsCurrent,
        preserve_next_run_at: bool,
    ) -> Result<(), String> {
        self.stop_job(&task.id);
        {
            let st = self.st();
            let blocked = task.workspace_id.as_ref().is_some_and(|id| st.blocked_workspaces.contains(id));
            if !st.started || !st.globally_enabled || !task.enabled || blocked {
                return Ok(());
            }
        }
        // A trigger task has no cron: its watch or link starts it (`runEvent`).
        if task.trigger.is_some() || (task.bot_id.is_some() && !self.execution.runs_bot_routines()) {
            return Ok(());
        }
        let now = self.store.now_ms();
        let next = crate::cron::next_scheduled_run(&task.cron, &task.timezone, now)?;
        let job = Arc::new(ScheduledJob {
            task_id: task.id.clone(),
            cron: task.cron.clone(),
            timezone: task.timezone.clone(),
            next_run: std::sync::Mutex::new(Some(next)),
            paused: AtomicBool::new(true),
            stopped: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            is_current: Arc::clone(&is_current),
        });
        if let Some(previous) = self.st().jobs.insert(task.id.clone(), Arc::clone(&job)) {
            previous.stop();
        }
        let owns_job = self.job_owner(&job);
        // An overdue startup task stays due until dispatch publishes its claim.
        if !preserve_next_run_at {
            let patch = crate::store::RuntimePatch { next_run_at: Some(Some(next)), ..Default::default() };
            self.store.update_runtime_if(&task.id, patch, &move || is_current()).await?;
        }
        if !owns_job() {
            job.stop();
            return Ok(());
        }
        job.paused.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// TS `rearmCurrentTask(id)`.
    async fn rearm_current(&self, task_id: &str) -> Result<(), String> {
        if let Some(current) = self.store.get_checked(task_id).await?.filter(|t| t.enabled) {
            self.schedule(&current, always(), false).await?;
        }
        Ok(())
    }

    /// TS `cancelAndSettle(id?)`.
    async fn cancel_and_settle(&self, task_id: Option<&str>) {
        let selected: Vec<Arc<RunningTask>> = {
            let st = self.st();
            st.running
                .iter()
                .filter(|(id, _)| task_id.is_none_or(|task_id| task_id == id.as_str()))
                .map(|(_, run)| Arc::clone(run))
                .collect()
        };
        for run in &selected {
            run.cancel_requested.store(true, Ordering::SeqCst);
        }
        match task_id {
            Some(id) => drop(self.execution.cancel(id)),
            None => self.execution.cancel_all(),
        }
        for run in selected {
            run.settled().await;
        }
    }

    /// TS `cancelWorkspaceAndSettle(workspaceId)`: settles a snapshot of the slots, once each
    /// knows its workspace, and cancels a run only through the slot that still owns its task.
    async fn cancel_workspace_and_settle(&self, workspace_id: &str) {
        let snapshot: Vec<(String, Arc<RunningTask>)> =
            self.st().running.iter().map(|(id, run)| (id.clone(), Arc::clone(run))).collect();
        for (_, run) in &snapshot {
            run.workspace_resolved().await;
        }
        let selected: Vec<(String, Arc<RunningTask>)> = snapshot
            .into_iter()
            .filter(|(_, run)| lock_std(&run.workspace_id).as_deref() == Some(workspace_id))
            .collect();
        for (task_id, run) in &selected {
            run.cancel_requested.store(true, Ordering::SeqCst);
            let owns_slot = self.st().running.get(task_id).is_some_and(|current| Arc::ptr_eq(current, run));
            if owns_slot {
                self.execution.cancel(task_id);
            }
        }
        for (_, run) in selected {
            run.settled().await;
        }
    }

    /// TS `cancelWorkspace(workspaceId)`: blocks the workspace first (so a failed enumeration still
    /// leaves it blocked until `resumeWorkspace`), stops its tasks' jobs and settles their runs.
    pub async fn cancel_workspace(&self, workspace_id: &str) -> Result<(), String> {
        self.st().blocked_workspaces.insert(workspace_id.to_string());
        for task in self.store.list_checked().await? {
            if task.workspace_id.as_deref() == Some(workspace_id) {
                self.stop_job(&task.id);
            }
        }
        self.cancel_workspace_and_settle(workspace_id).await;
        Ok(())
    }

    /// TS `resumeWorkspace(workspaceId)`: clears the block, then reschedules its enabled tasks.
    pub async fn resume_workspace(&self, workspace_id: &str) -> Result<(), String> {
        {
            let mut st = self.st();
            st.blocked_workspaces.remove(workspace_id);
            if !st.started || !st.globally_enabled {
                return Ok(());
            }
        }
        for task in self.store.list_checked().await? {
            if task.workspace_id.as_deref() != Some(workspace_id) || !task.enabled {
                continue;
            }
            let lock = self.task_lock(&task.id).await;
            let _guard = lock.lock().await;
            if let Some(latest) = self.store.get_checked(&task.id).await?
                && latest.enabled
                && latest.workspace_id.as_deref() == Some(workspace_id)
            {
                self.schedule(&latest, always(), false).await?;
            }
        }
        Ok(())
    }

    // ── Mutations ────────────────────────────────────────────────────────────────────────────

    /// TS `save(input, { expectedUpdatedAt, signal })`: an edit stops the task's job and settles
    /// its live run first; a cancelled save rolls the stored task back (only while nothing newer
    /// replaced it) and reschedules what was there.
    pub async fn save(
        &self,
        input: ScheduledTaskInput,
        options: ServiceMutationOptions,
    ) -> Result<ScheduledTask, String> {
        if options.expected_updated_at.is_some() && input.id.is_none() {
            return Err("An expected task revision requires an existing task ID.".to_string());
        }
        match input.id.clone() {
            Some(id) => {
                let lock = self.task_lock(&id).await;
                let _guard = lock.lock().await;
                self.perform_save(input, &options).await
            }
            None => self.perform_save(input, &options).await,
        }
    }

    async fn perform_save(
        &self,
        input: ScheduledTaskInput,
        options: &ServiceMutationOptions,
    ) -> Result<ScheduledTask, String> {
        const SAVE_CANCELLED: &str = "Scheduled task save was cancelled.";
        if options.aborted() {
            return Err(SAVE_CANCELLED.to_string());
        }
        let edited = input.id.clone();
        if let Some(id) = edited.as_deref() {
            self.stop_job(id);
            self.cancel_and_settle(Some(id)).await;
            if options.aborted() {
                self.reschedule_edited(edited.as_deref()).await?;
                return Err(SAVE_CANCELLED.to_string());
            }
        }
        let aborted = || options.aborted();
        let saved = match self.store.save_with_rollback(&input, options.expected_updated_at, &|| !aborted()).await {
            Ok(saved) => saved,
            Err(error) => {
                self.reschedule_edited(edited.as_deref()).await?;
                return Err(error);
            }
        };
        let task = saved.task.clone();
        if options.aborted() {
            return self.rollback_save(&saved, task.updated_at, edited.as_deref()).await;
        }
        if let Err(error) = self.schedule(&task, always(), false).await {
            // Cancellation can refuse the scheduling write after the save committed.
            if !options.aborted() {
                return Err(error);
            }
            let revision = self.store.get_checked(&task.id).await?.map_or(task.updated_at, |t| t.updated_at);
            return self.rollback_save(&saved, revision, edited.as_deref()).await;
        }
        let latest = self.store.get_checked(&task.id).await?.unwrap_or(task);
        if options.aborted() {
            return self.rollback_save(&saved, latest.updated_at, edited.as_deref()).await;
        }
        self.events.broadcast(serde_json::json!({ "taskId": latest.id }));
        Ok(latest)
    }

    /// TS `rescheduleCurrent` in `save`.
    async fn reschedule_edited(&self, edited_id: Option<&str>) -> Result<(), String> {
        let Some(id) = edited_id else { return Ok(()) };
        if let Some(current) = self.store.get_checked(id).await? {
            self.schedule(&current, always(), false).await?;
        }
        Ok(())
    }

    /// TS `rollbackCancellation(expectedUpdatedAt)`.
    async fn rollback_save(
        &self,
        saved: &crate::store::SavedWithRollback,
        expected_updated_at: i64,
        edited_id: Option<&str>,
    ) -> Result<ScheduledTask, String> {
        self.stop_job(&saved.task.id);
        self.store.restore_if_revision(&saved.task.id, expected_updated_at, saved.previous.clone()).await?;
        self.reschedule_edited(edited_id).await?;
        Err("Scheduled task save was cancelled.".to_string())
    }

    /// TS `pause(id, { signal, expectedUpdatedAt })`: settles a live run before persisting the
    /// pause; a cancelled pause rolls back (keeping anything newer) and reschedules the task.
    pub async fn pause(&self, task_id: &str, options: ServiceMutationOptions) -> Result<ScheduledTask, String> {
        const PAUSE_CANCELLED: &str = "Scheduled task pause was cancelled.";
        let lock = self.task_lock(task_id).await;
        let _guard = lock.lock().await;
        let current = self.store.get_checked(task_id).await?;
        if let Some(expected) = options.expected_updated_at
            && current.as_ref().map(|t| t.updated_at) != Some(expected)
        {
            return Err(CHANGED.to_string());
        }
        if options.aborted() {
            return Err(PAUSE_CANCELLED.to_string());
        }
        self.stop_job(task_id);
        self.cancel_and_settle(Some(task_id)).await;
        if options.aborted() {
            self.rearm_current(task_id).await?;
            return Err(PAUSE_CANCELLED.to_string());
        }
        let (paused, previous) = match self.store.pause_with_rollback(task_id).await {
            Ok(paused) => paused,
            Err(error) => {
                self.rearm_current(task_id).await?;
                return Err(error);
            }
        };
        if options.aborted() {
            self.store.restore_if_revision(task_id, paused.updated_at, Some(previous)).await?;
            self.rearm_current(task_id).await?;
            return Err(PAUSE_CANCELLED.to_string());
        }
        self.events.broadcast(serde_json::json!({ "taskId": task_id }));
        Ok(paused)
    }

    /// TS `resume(id, { signal, expectedUpdatedAt })`: a script task's reviewed file is rechecked
    /// first (fails closed without a verifier); a cancelled resume restores the prior state.
    pub async fn resume(&self, task_id: &str, options: ServiceMutationOptions) -> Result<ScheduledTask, String> {
        const RESUME_CANCELLED: &str = "Scheduled task resume was cancelled.";
        let lock = self.task_lock(task_id).await;
        let _guard = lock.lock().await;
        let current = self.store.get_checked(task_id).await?;
        if let Some(expected) = options.expected_updated_at
            && current.as_ref().map(|t| t.updated_at) != Some(expected)
        {
            return Err(CHANGED.to_string());
        }
        if options.aborted() {
            return Err(RESUME_CANCELLED.to_string());
        }
        if let Some(current) = current.as_ref()
            && scheduled_task_script_name(current).is_some()
        {
            // A replaced or moved script stays paused until it is reviewed and saved again.
            let verifier = lock_std(&self.script_verifier).clone();
            let Some(verifier) = verifier else {
                return Err(crate::store::SCRIPT_REVIEW_REQUIRED.to_string());
            };
            verifier(current)?;
            if options.aborted() {
                return Err(RESUME_CANCELLED.to_string());
            }
        }
        let task = self.store.set_enabled(task_id, true).await?;
        if options.aborted() {
            self.restore_enabled(task_id, current.as_ref()).await?;
            return Err(RESUME_CANCELLED.to_string());
        }
        if let Err(error) = self.schedule(&task, always(), false).await
            && !options.aborted()
        {
            return Err(error);
        }
        if options.aborted() {
            self.stop_job(task_id);
            self.restore_enabled(task_id, current.as_ref()).await?;
            return Err(RESUME_CANCELLED.to_string());
        }
        self.events.broadcast(serde_json::json!({ "taskId": task_id }));
        Ok(self.store.get_checked(task_id).await?.unwrap_or(task))
    }

    /// TS `restore` in `resume`.
    async fn restore_enabled(&self, task_id: &str, current: Option<&ScheduledTask>) -> Result<(), String> {
        let Some(current) = current else { return Ok(()) };
        let restored = self.store.set_enabled(task_id, current.enabled).await?;
        if current.enabled {
            self.schedule(&restored, always(), false).await?;
        } else {
            self.stop_job(task_id);
        }
        Ok(())
    }

    /// TS `remove(id, { signal, expectedUpdatedAt })`: settles a live run before deleting; a
    /// cancelled or refused removal reschedules the task.
    pub async fn remove(&self, task_id: &str, options: ServiceMutationOptions) -> Result<(), String> {
        const REMOVE_CANCELLED: &str = "Scheduled task removal was cancelled.";
        let lock = self.task_lock(task_id).await;
        let _guard = lock.lock().await;
        let current = self.store.get_checked(task_id).await?;
        if let Some(expected) = options.expected_updated_at
            && current.as_ref().map(|t| t.updated_at) != Some(expected)
        {
            return Err(CHANGED.to_string());
        }
        let Some(current) = current else {
            return Err("Scheduled task not found.".to_string());
        };
        if options.aborted() {
            return Err(REMOVE_CANCELLED.to_string());
        }
        self.stop_job(task_id);
        self.cancel_and_settle(Some(task_id)).await;
        if options.aborted() {
            if current.enabled {
                self.schedule(&current, always(), false).await?;
            }
            return Err(REMOVE_CANCELLED.to_string());
        }
        if let Err(error) = self.store.remove(task_id).await {
            self.rearm_current(task_id).await?;
            return Err(error);
        }
        self.events.broadcast(serde_json::json!({ "taskId": task_id, "removed": true }));
        Ok(())
    }

    // ── Runs ─────────────────────────────────────────────────────────────────────────────────

    /// TS `dispatch(taskId, options)`: reserves the task's run slot (before the task is even
    /// read) and starts the run. A slot held by a manual run, by a run whose execution started,
    /// or by a still-current automatic preparation answers `Skipped`; an obsolete automatic
    /// preparation is superseded (it can no longer enter execution or publish its claim).
    fn dispatch(self: &Arc<Self>, task_id: &str, options: DispatchOptions) -> Result<Dispatched, DispatchError> {
        if let DispatchKind::Automatic { is_current, .. } = &options.kind
            && !is_current()
        {
            return Err(DispatchError::Failed(CANCELLED.to_string()));
        }
        let automatic_owner = match &options.kind {
            DispatchKind::Automatic { is_current, .. } => Some(Arc::clone(is_current)),
            _ => None,
        };
        let (ready_tx, _) = watch::channel(false);
        let (done_tx, _) = watch::channel(false);
        let slot = Arc::new(RunningTask {
            cancel_requested: AtomicBool::new(false),
            automatic: automatic_owner.is_some(),
            execution_started: AtomicBool::new(false),
            owner: automatic_owner,
            workspace_id: std::sync::Mutex::new(None),
            workspace_ready: ready_tx,
            done: done_tx,
        });
        loop {
            let previous = self.st().running.get(task_id).cloned();
            if let Some(previous) = previous.as_ref() {
                if !previous.automatic || previous.execution_started.load(Ordering::SeqCst) || previous.is_current() {
                    return Ok(Dispatched::Skipped);
                }
                // Supersede only obsolete automatic preparation. It cannot enter execution or
                // publish its pending claim once cancelled; real runs retain their slot.
                previous.cancel_requested.store(true, Ordering::SeqCst);
            }
            let mut st = self.st();
            let unchanged = match (st.running.get(task_id), previous.as_ref()) {
                (Some(current), Some(previous)) => Arc::ptr_eq(current, previous),
                (None, None) => true,
                _ => false,
            };
            if unchanged {
                st.running.insert(task_id.to_string(), Arc::clone(&slot));
                break;
            }
        }
        let core = Arc::clone(self);
        let id = task_id.to_string();
        let handle = tokio::spawn(async move {
            let result = core.operate(&id, &slot, options).await;
            slot.workspace_ready.send_replace(true);
            {
                let mut st = core.st();
                if st.running.get(&id).is_some_and(|current| Arc::ptr_eq(current, &slot)) {
                    st.running.remove(&id);
                }
            }
            slot.done.send_replace(true);
            result
        });
        Ok(Dispatched::Started(handle))
    }

    /// The body of TS `dispatch`'s operation.
    async fn operate(
        &self,
        task_id: &str,
        slot: &Arc<RunningTask>,
        options: DispatchOptions,
    ) -> Result<ScheduledRun, DispatchError> {
        let current = {
            let slot = Arc::clone(slot);
            move || slot.is_current()
        };
        let task = self.store.get_checked(task_id).await?.ok_or_else(|| DispatchError::Ineligible {
            reason: IneligibleReason::Missing,
            message: format!("Scheduled task {task_id} not found."),
        })?;
        if options.expected_updated_at.is_some_and(|expected| expected != task.updated_at) {
            return Err(DispatchError::Failed(CHANGED.to_string()));
        }
        if let Some(script_name) = scheduled_task_script_name(&task) {
            let bound = task.script_binding.as_ref().is_some_and(|binding| {
                std::path::Path::new(&binding.selection).file_name().and_then(|name| name.to_str()) == Some(script_name)
            });
            if !bound {
                return Err(DispatchError::Failed(crate::store::SCRIPT_REVIEW_REQUIRED.to_string()));
            }
        }
        *lock_std(&slot.workspace_id) = task.workspace_id.clone();
        slot.workspace_ready.send_replace(true);
        let (started, globally_enabled, blocked) = {
            let st = self.st();
            let blocked = task.workspace_id.as_ref().is_some_and(|id| st.blocked_workspaces.contains(id));
            (st.started, st.globally_enabled, blocked)
        };
        if blocked {
            return Err(DispatchError::Failed(
                "This scheduled task's workspace is changing or unavailable.".to_string(),
            ));
        }
        let automatic = matches!(options.kind, DispatchKind::Automatic { .. });
        let event = match &options.kind {
            DispatchKind::Event(event) => Some(event.clone()),
            _ => None,
        };
        let paused = || DispatchError::Ineligible {
            reason: IneligibleReason::Paused,
            message: "This scheduled task is paused.".to_string(),
        };
        if (automatic || event.is_some()) && (!started || !globally_enabled || (!task.enabled && !automatic)) {
            return Err(paused());
        }
        // A trigger's event only runs the task that still has a trigger; a task turned back
        // into a scheduled one ignores what was queued.
        if event.is_some() && (task.trigger.is_none() || task.bot_id.is_some()) {
            return Err(DispatchError::Ineligible {
                reason: IneligibleReason::NoTrigger,
                message: "This scheduled task no longer has a trigger.".to_string(),
            });
        }
        if automatic && !task.enabled {
            return Err(paused());
        }
        if !current() {
            return Err(DispatchError::Failed(CANCELLED.to_string()));
        }
        let now = self.store.now_ms();
        let missed_at = match &options.kind {
            DispatchKind::Automatic { missed_at, .. } => *missed_at,
            _ => None,
        };
        let fire_time = automatic.then(|| missed_at.or(task.next_run_at).unwrap_or(now));
        let missed_fire_claimed = automatic && missed_at.is_some() && task.next_run_at != missed_at;
        if missed_fire_claimed || fire_time.is_some_and(|fire| fire > now) {
            return Err(DispatchError::Unclaimable(format!("Scheduled task {task_id} has no due fire to claim.")));
        }
        // A chat task's fire more than 12 hours late (startup catch-up or a timer that woke from
        // sleep) is recorded skipped; the claim moves the task on to its next time.
        if let Some(fire) = fire_time
            && chat_fire_too_late(&task, fire, now)
        {
            let claimed = self.advance_before_run(&task, fire, &current, fire).await?;
            if !current() {
                return Err(DispatchError::Failed(CANCELLED.to_string()));
            }
            let at = self.store.now_ms();
            let skipped = ScheduledRun {
                id: format!("late:{}:{fire}", task.id),
                task_id: task.id.clone(),
                started_at: at,
                finished_at: at,
                result: ScheduledRunResult::Skipped,
                output: TOO_LATE_OUTPUT.to_string(),
                error: None,
                chat_id: claimed.chat_id.clone(),
                cancelled: None,
                skip_reason: Some("too_late".to_string()),
                by_hand: None,
            };
            let skipped = self.store.record_run_if(skipped, &current).await?;
            if !claimed.enabled {
                self.stop_job(&task.id);
            }
            self.events.broadcast(serde_json::json!({ "taskId": task.id }));
            return Ok(skipped);
        }
        let occurrence_time =
            if automatic { latest_bot_occurrence(&task, fire_time.unwrap_or(now), now)? } else { now };
        let claimed = if automatic {
            self.advance_before_run(&task, fire_time.unwrap_or(now), &current, occurrence_time).await?
        } else {
            task.clone()
        };
        if !current() {
            return Err(DispatchError::Failed(CANCELLED.to_string()));
        }
        if automatic && !claimed.enabled {
            self.stop_job(&task.id);
            self.events.broadcast(serde_json::json!({ "taskId": task.id }));
        }
        slot.execution_started.store(true, Ordering::SeqCst);
        let trigger = match (&options.kind, fire_time) {
            // The occurrence the claim recorded, so the run settles that exact pending fire.
            (DispatchKind::Automatic { .. }, Some(_)) => ScheduledRunTrigger::Automatic { fire_time: occurrence_time },
            (DispatchKind::Event(event), _) => event.clone(),
            _ => ScheduledRunTrigger::Manual {
                key: options.run_id.clone().unwrap_or_else(|| {
                    let sequence = self.manual_run_sequence.fetch_add(1, Ordering::SeqCst) + 1;
                    format!("{now}-{sequence}")
                }),
            },
        };
        let run = self.execution.run(claimed, options.run_id.clone(), trigger).await?;
        // Only unattended runs pause a task; one you started by hand never does.
        if task.bot_id.is_none() && (automatic || event.is_some()) {
            self.pause_after_repeated_failures(&task.id, &run, &current).await;
        }
        Ok(run)
    }

    /// TS `advanceBeforeRun`: a chat task's claim moves the task on to its next time; a Bot
    /// routine's claim records the fire and advances the schedule in the same durable write.
    async fn advance_before_run(
        &self,
        task: &ScheduledTask,
        fire_time: i64,
        is_current: &(dyn Fn() -> bool + Sync),
        occurrence_time: i64,
    ) -> Result<ScheduledTask, String> {
        if task.bot_id.is_some() {
            let next_run_at = if matches!(task.routine_schedule, Some(crate::types::BotRoutineSchedule::Once { .. })) {
                None
            } else {
                Some(crate::cron::next_scheduled_run(&task.cron, &task.timezone, self.store.now_ms() + 1)?)
            };
            return self
                .store
                .claim_routine_fire_if(&task.id, fire_time, next_run_at, occurrence_time, None, is_current)
                .await;
        }
        let next = if task.enabled {
            crate::cron::next_scheduled_run(&task.cron, &task.timezone, self.store.now_ms() + 1).ok()
        } else {
            None
        };
        let patch = crate::store::RuntimePatch { next_run_at: Some(next), ..Default::default() };
        self.store.update_runtime_if(&task.id, patch, is_current).await
    }

    /// TS `recordUnexpectedFailure(task, cause, isCurrent)`: a failure outside the execution
    /// boundary is recorded as an error run and broadcast, unless its owner is obsolete.
    async fn record_unexpected_failure(&self, task: &ScheduledTask, cause: &str, is_current: &IsCurrent) {
        if !is_current() {
            return;
        }
        let now = self.store.now_ms();
        let run = ScheduledRun {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: task.id.clone(),
            started_at: now,
            finished_at: now,
            result: ScheduledRunResult::Error,
            output: String::new(),
            error: Some(cause.to_string()),
            chat_id: task.chat_id.clone(),
            cancelled: None,
            skip_reason: None,
            by_hand: None,
        };
        let owner = Arc::clone(is_current);
        match self.store.record_run_if(run, &move || owner()).await {
            Ok(_) => {
                if !is_current() {
                    return;
                }
                self.events
                    .error_with(&format!("Scheduled task {} failed outside its execution boundary.", task.id), cause);
                self.events.broadcast(serde_json::json!({ "taskId": task.id }));
            }
            Err(record_error) => {
                if !is_current() {
                    return;
                }
                self.events
                    .error_with(&format!("Could not record failure for scheduled task {}.", task.id), &record_error);
            }
        }
    }

    /// TS `pauseAfterRepeatedFailures`: the third failed unattended run in a row (since the last
    /// such pause, or since the task was turned back on) turns a chat task off with one card.
    async fn pause_after_repeated_failures(
        &self,
        task_id: &str,
        run: &ScheduledRun,
        is_current: &(dyn Fn() -> bool + Sync),
    ) {
        if !failed_run(run) || !is_current() {
            return;
        }
        if let Err(error) = self.pause_after_failures_inner(task_id, run, is_current).await
            && is_current()
        {
            self.events
                .error_with(&format!("Could not pause scheduled task {task_id} after repeated failures."), &error);
        }
    }

    async fn pause_after_failures_inner(
        &self,
        task_id: &str,
        run: &ScheduledRun,
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        let Some(task) = self.store.get_checked(task_id).await? else { return Ok(()) };
        if task.bot_id.is_some() || !task.enabled {
            return Ok(());
        }
        if run.error.as_deref() == Some(crate::store::SCRIPT_REVIEW_REQUIRED) {
            if !is_current() {
                return Ok(());
            }
            let patch = crate::store::RuntimePatch {
                enabled: Some(false),
                next_run_at: Some(None),
                last_error: Some(Some(crate::store::SCRIPT_REVIEW_REQUIRED.to_string())),
                ..Default::default()
            };
            self.store.update_runtime_if(task_id, patch, is_current).await?;
            self.stop_job(task_id);
            self.events.broadcast(serde_json::json!({ "taskId": task_id }));
            return Ok(());
        }
        // Since the last pause or since the task was turned back on. Skipped and stopped runs
        // don't count; a failed run started by hand doesn't either, though one that worked still
        // ends the streak. A refusal counts.
        let since = self.streak_since(task_id).await.max(task.failure_paused_at.unwrap_or(0));
        let recent: Vec<ScheduledRun> = self
            .store
            .runs(task_id, 50)
            .await
            .into_iter()
            .filter(|r| {
                r.started_at > since
                    && r.result != ScheduledRunResult::Skipped
                    && r.cancelled != Some(true)
                    && !(r.by_hand == Some(true) && failed_run(r))
            })
            .take(CHAT_TASK_FAILURES_TO_PAUSE)
            .collect();
        if recent.len() < CHAT_TASK_FAILURES_TO_PAUSE || !recent.iter().all(failed_run) {
            return Ok(());
        }
        if !is_current() {
            return Ok(());
        }
        let error = run.error.clone().unwrap_or_default();
        let message = if error.is_empty() {
            format!("Paused after {CHAT_TASK_FAILURES_TO_PAUSE} failed runs in a row.")
        } else {
            format!("Paused after {CHAT_TASK_FAILURES_TO_PAUSE} failed runs in a row: {error}")
        };
        let now = self.store.now_ms();
        let patch = crate::store::RuntimePatch {
            enabled: Some(false),
            next_run_at: Some(None),
            failure_paused_at: Some(Some(now)),
            last_error: Some(Some(message.chars().take(4_096).collect())),
            ..Default::default()
        };
        let paused = self.store.update_runtime_if(task_id, patch, is_current).await?;
        self.stop_job(task_id);
        self.st().streak_marks.insert(task_id.to_string(), now);
        self.events.broadcast(serde_json::json!({ "taskId": task_id }));
        self.events.paused_after_failures(&paused, &error);
        Ok(())
    }

    /// TS `runNow(id, { signal, runId, expectedUpdatedAt })`: an explicit run, allowed while the
    /// task or scheduling is paused. A cancel signal stops the run only through the slot it took.
    pub async fn run_now(
        self: &Arc<Self>,
        task_id: &str,
        options: ServiceMutationOptions,
    ) -> Result<ScheduledRun, String> {
        if options.aborted() {
            return Err("Scheduled task run was cancelled.".to_string());
        }
        let dispatched = self
            .dispatch(
                task_id,
                DispatchOptions {
                    run_id: options.run_id.clone(),
                    expected_updated_at: options.expected_updated_at,
                    kind: DispatchKind::Manual,
                },
            )
            .map_err(|error| error.message().to_string())?;
        let Dispatched::Started(handle) = dispatched else {
            return Err("This scheduled task is already running.".to_string());
        };
        let slot = self.st().running.get(task_id).cloned();
        let watcher = options.cancel.clone().map(|mut cancel| {
            let core = Arc::clone(self);
            let id = task_id.to_string();
            tokio::spawn(async move {
                if cancel.wait_for(|cancelled| *cancelled).await.is_err() {
                    return;
                }
                let owns = core
                    .st()
                    .running
                    .get(&id)
                    .zip(slot.as_ref())
                    .is_some_and(|(current, slot)| Arc::ptr_eq(current, slot));
                if !owns {
                    return;
                }
                if let Some(slot) = slot.as_ref() {
                    slot.cancel_requested.store(true, Ordering::SeqCst);
                }
                core.execution.cancel(&id);
            })
        });
        let result = completion(handle).await;
        if let Some(watcher) = watcher {
            watcher.abort();
        }
        result.map_err(|error| error.message().to_string())
    }

    /// TS `runEvent(id, event, runId)`: a trigger task's run for one event, under the same gates
    /// as an automatic run (started, switched on, task on and still a trigger task). A run already
    /// going is waited out first, so one task's events run one at a time.
    pub async fn run_event(
        self: &Arc<Self>,
        task_id: &str,
        event: ScheduledRunTrigger,
        run_id: &str,
    ) -> Result<ScheduledRun, DispatchError> {
        loop {
            let options = DispatchOptions {
                run_id: Some(run_id.to_string()),
                expected_updated_at: None,
                kind: DispatchKind::Event(event.clone()),
            };
            match self.dispatch(task_id, options)? {
                Dispatched::Started(handle) => return completion(handle).await,
                Dispatched::Skipped => {
                    let running = self.st().running.get(task_id).cloned();
                    if let Some(running) = running {
                        running.settled().await;
                    }
                }
            }
        }
    }

    // ── Cron jobs ────────────────────────────────────────────────────────────────────────────

    /// The owner's timer: fire every live job whose next time has come (croner moves the job on
    /// to its following time when it fires). Returns how many fired.
    pub fn fire_due_jobs(self: &Arc<Self>, now: i64) -> usize {
        let due: Vec<Arc<ScheduledJob>> = self
            .st()
            .jobs
            .values()
            .filter(|job| !job.paused.load(Ordering::SeqCst) && !job.is_stopped())
            .filter(|job| job.next_run().is_some_and(|at| at <= now))
            .cloned()
            .collect();
        for job in &due {
            *lock_std(&job.next_run) = crate::cron::next_scheduled_run(&job.cron, &job.timezone, now).ok();
            let core = Arc::clone(self);
            let job = Arc::clone(job);
            tokio::spawn(async move { core.trigger(&job).await });
        }
        due.len()
    }

    /// croner `job.trigger()`: runs the job's callback now (TS: `dispatch` an automatic run owned
    /// by the job; an unclaimable fire is ignored, any other failure goes to the job's `catch`).
    /// An overlapping callback is skipped (croner `protect`).
    pub async fn trigger(self: &Arc<Self>, job: &Arc<ScheduledJob>) {
        if job.busy.swap(true, Ordering::SeqCst) {
            self.events.warn(&format!("Skipped overlapping cron callback for task {}.", job.task_id));
            return;
        }
        let owns_job = self.job_owner(job);
        let options = DispatchOptions {
            run_id: None,
            expected_updated_at: None,
            kind: DispatchKind::Automatic { is_current: owns_job, missed_at: None },
        };
        let outcome = match self.dispatch(&job.task_id, options) {
            Ok(Dispatched::Skipped) => Ok(()),
            Ok(Dispatched::Started(handle)) => completion(handle).await.map(drop),
            Err(error) => Err(error),
        };
        match outcome {
            Ok(()) | Err(DispatchError::Unclaimable(_)) => {}
            Err(error) => self.catch_job_error(job, error.message()).await,
        }
        job.busy.store(false, Ordering::SeqCst);
    }

    /// The job's croner `catch(error, job)`: while the job still owns its task, the failure is
    /// recorded on the task's latest state; an error from a replaced or obsolete job is dropped.
    pub async fn catch_job_error(&self, job: &Arc<ScheduledJob>, cause: &str) {
        let owns_job = self.job_owner(job);
        if !owns_job() {
            return;
        }
        match self.store.get_checked(&job.task_id).await {
            Ok(Some(latest)) => self.record_unexpected_failure(&latest, cause, &owns_job).await,
            Ok(None) => {}
            Err(read_error) => {
                if owns_job() {
                    self.events
                        .error_with(&format!("Could not read failed scheduled task {}.", job.task_id), &read_error);
                }
            }
        }
    }

    // ── Catch-up ─────────────────────────────────────────────────────────────────────────────

    /// TS `setCatchUpDeferPolicy`: missed runs wait while `policy` says so (e.g. screen locked).
    pub fn set_catch_up_defer_policy(&self, policy: impl Fn() -> bool + Send + Sync + 'static) {
        lock_std(&self.missed_runs).set_defer_policy(policy);
    }

    /// When a staggered catch-up may next start.
    pub fn catch_up_next_start_at(&self) -> Option<i64> {
        lock_std(&self.missed_runs).next_start_at()
    }

    /// TS catch-up `pump`: start the missed runs admitted at `now`, each claiming exactly its
    /// missed fire (a fire the Cron already claimed runs nothing). Returns how many started.
    pub fn pump_catch_up(self: &Arc<Self>, now: i64) -> usize {
        let admitted = lock_std(&self.missed_runs).admit(now);
        let count = admitted.len();
        for (fire, ticket) in admitted {
            let core = Arc::clone(self);
            tokio::spawn(async move {
                core.run_missed(fire).await;
                lock_std(&core.missed_runs).finish(ticket);
                let now = core.store.now_ms();
                core.pump_catch_up(now);
            });
        }
        count
    }

    /// One startup catch-up entry (TS `catchUp.enqueue(() => dispatch(..).completion.catch(..))`).
    async fn run_missed(self: &Arc<Self>, fire: MissedFire) {
        let options = DispatchOptions {
            run_id: None,
            expected_updated_at: None,
            kind: DispatchKind::Automatic { is_current: Arc::clone(&fire.is_current), missed_at: Some(fire.missed_at) },
        };
        // A dispatch refused outright (its owner went stale) is dropped, as the queue's pump does.
        let Ok(Dispatched::Started(handle)) = self.dispatch(&fire.task.id, options) else { return };
        match completion(handle).await {
            Ok(_) | Err(DispatchError::Unclaimable(_)) => {}
            Err(error) => self.record_unexpected_failure(&fire.task, error.message(), &fire.is_current).await,
        }
    }

    /// TS `reevaluateCatchUp()`: retry deferred or waiting catch-up, for example after unlock.
    pub fn reevaluate_catch_up(self: &Arc<Self>) -> usize {
        let now = self.store.now_ms();
        self.pump_catch_up(now)
    }
}

#[cfg(test)]
mod timer_tests {
    use super::*;
    use crate::types::{ScheduledTaskInput, ScheduledTaskMode};
    use std::sync::atomic::{AtomicI64, AtomicUsize};

    /// 2026-01-01T00:00:00Z.
    const T0: i64 = 1_767_225_600_000;
    const HOUR: i64 = 3_600_000;

    /// Records its runs the way the real execution does.
    struct Exec {
        result: std::sync::Mutex<ScheduledRunResult>,
        clock: Arc<AtomicI64>,
        store: Arc<ScheduleStore>,
        runs: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl ScheduleExecutionPort for Exec {
        async fn run(
            &self,
            task: ScheduledTask,
            run_id: Option<String>,
            trigger: ScheduledRunTrigger,
        ) -> Result<ScheduledRun, String> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            let now = self.clock.load(Ordering::SeqCst);
            let result = *self.result.lock().unwrap();
            self.store
                .record_run(ScheduledRun {
                    id: run_id.unwrap_or_else(|| format!("run-{now}")),
                    task_id: task.id,
                    started_at: now,
                    finished_at: now,
                    result,
                    output: "done".into(),
                    error: (result != ScheduledRunResult::Success).then(|| "boom".to_string()),
                    chat_id: None,
                    cancelled: None,
                    skip_reason: None,
                    by_hand: matches!(trigger, ScheduledRunTrigger::Manual { .. }).then_some(true),
                })
                .await
        }
        fn cancel(&self, _task_id: &str) -> bool {
            false
        }
        fn cancel_all(&self) {}
    }

    struct Harness {
        _tmp: tempfile::TempDir,
        clock: Arc<AtomicI64>,
        store: Arc<ScheduleStore>,
        exec: Arc<Exec>,
        core: Arc<ScheduleServiceCore>,
    }

    fn harness(result: ScheduledRunResult) -> Harness {
        let tmp = tempfile::TempDir::new().unwrap();
        let clock = Arc::new(AtomicI64::new(T0));
        let now_clock = clock.clone();
        let store =
            Arc::new(ScheduleStore::open_with_now(tmp.path(), Arc::new(move || now_clock.load(Ordering::SeqCst))));
        let exec = Arc::new(Exec {
            result: std::sync::Mutex::new(result),
            clock: clock.clone(),
            store: store.clone(),
            runs: AtomicUsize::new(0),
        });
        let core = Arc::new(ScheduleServiceCore::new(store.clone(), exec.clone(), Arc::new(NoopScheduleEvents)));
        Harness { _tmp: tmp, clock, store, exec, core }
    }

    fn daily_nine() -> ScheduledTaskInput {
        ScheduledTaskInput {
            name: "Daily brief".into(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: "0 9 * * *".into(),
            timezone: Some("UTC".into()),
            prompt: Some("Summarize.".into()),
            ..ScheduledTaskInput::default()
        }
    }

    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn the_timer_fires_a_due_job_which_claims_runs_and_moves_on_to_the_next_day() {
        let h = harness(ScheduledRunResult::Success);
        let task = h.store.save(&daily_nine()).await.unwrap();
        h.core.start().await.unwrap();
        let nine = T0 + 9 * HOUR;
        assert_eq!(h.store.get(&task.id).await.unwrap().next_run_at, Some(nine));
        assert_eq!(h.core.next_job_fire_at(), Some(nine));
        assert_eq!(h.core.fire_due_jobs(nine - 1), 0);

        h.clock.store(nine + 5, Ordering::SeqCst);
        assert_eq!(h.core.fire_due_jobs(nine + 5), 1);
        settle().await;
        assert_eq!(h.exec.runs.load(Ordering::SeqCst), 1);
        assert_eq!(h.store.runs(&task.id, 10).await.len(), 1);
        assert_eq!(h.store.get(&task.id).await.unwrap().next_run_at, Some(nine + 24 * HOUR));
        assert_eq!(h.core.fire_due_jobs(nine + 5), 0, "the job moved on to its next time");
    }

    #[tokio::test]
    async fn a_fire_missed_while_asleep_is_caught_up_once_and_a_stale_one_is_skipped() {
        let h = harness(ScheduledRunResult::Success);
        let task = h.store.save(&daily_nine()).await.unwrap();
        let nine = T0 + 9 * HOUR;
        // The app slept through 09:00 and starts at 11:00: the missed fire still runs once.
        h.clock.store(nine + 2 * HOUR, Ordering::SeqCst);
        h.core.start().await.unwrap();
        settle().await;
        assert_eq!(h.exec.runs.load(Ordering::SeqCst), 1);
        assert_eq!(h.store.get(&task.id).await.unwrap().next_run_at, Some(nine + 24 * HOUR));

        // Its next time is 09:00 tomorrow; the timer waking 13 hours after it records a skip.
        h.clock.store(nine + 24 * HOUR + 13 * HOUR, Ordering::SeqCst);
        let job = h.core.job(&task.id).unwrap();
        h.core.trigger(&job).await;
        let latest = h.store.runs(&task.id, 1).await.remove(0);
        assert_eq!(latest.result, ScheduledRunResult::Skipped);
        assert_eq!(latest.skip_reason.as_deref(), Some("too_late"));
        assert_eq!(h.exec.runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_kill_switch_stops_jobs_and_switching_back_on_moves_past_missed_fires() {
        let h = harness(ScheduledRunResult::Success);
        let task = h.store.save(&daily_nine()).await.unwrap();
        h.core.start().await.unwrap();
        h.core.set_global_enabled(false).await.unwrap();
        assert!(!h.core.is_armed(&task.id).await);
        let nine = T0 + 9 * HOUR;
        h.clock.store(nine + HOUR, Ordering::SeqCst);
        assert_eq!(h.core.fire_due_jobs(nine + HOUR), 0);
        assert_eq!(h.exec.runs.load(Ordering::SeqCst), 0);

        h.core.set_global_enabled(true).await.unwrap();
        assert!(h.core.is_armed(&task.id).await);
        assert_eq!(h.store.get(&task.id).await.unwrap().next_run_at, Some(nine + 24 * HOUR));
        assert_eq!(h.core.fire_due_jobs(nine + HOUR), 0);
    }
}
