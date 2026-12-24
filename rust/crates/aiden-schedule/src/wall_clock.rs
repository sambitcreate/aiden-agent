//! Unified wall-clock scheduler (`main/services/schedule-service-core.ts`, PR #1154).
//!
//! Replaces per-task Cron timers with a single bounded wall-clock loop (`WALL_CLOCK_MAX_SLICE_MS = 60s`,
//! `WALL_CLOCK_MIN_REFIRE_MS = 100ms`, `WALL_CLOCK_ERROR_BACKOFF_MS = 5s`, `ON_TIME_TOLERANCE_MS = 30s`),
//! missed-run deduplication, per-task pre-claim backoff (`60s` -> `15m`), `expiresAt` expiry
//! disabling (`result: "skipped", reason: "expired"`), one-shot `runAt` completion, and
//! `suspend()` / `resume_scheduler()` across OS sleep.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::service::{
    DispatchError, DispatchKind, DispatchOptions, Dispatched, IsCurrent, MissedFire, ScheduleServiceCore,
};
use crate::store::RuntimePatch;
use crate::store_validation::compute_next_run;
use crate::types::{ScheduledRun, ScheduledRunResult, ScheduledTask};

/// Maximum delay between wall-clock timer wakeups (`WALL_CLOCK_MAX_SLICE_MS`).
pub const WALL_CLOCK_MAX_SLICE_MS: i64 = 60_000;
/// Minimum refire delay after a wall-clock scan (`WALL_CLOCK_MIN_REFIRE_MS`).
pub const WALL_CLOCK_MIN_REFIRE_MS: i64 = 100;
/// Initial exponential backoff when a wall-clock due scan fails (`WALL_CLOCK_ERROR_BACKOFF_MS`).
pub const WALL_CLOCK_ERROR_BACKOFF_MS: i64 = 5_000;
/// Fires arriving within this window while awake dispatch directly rather than via catch-up.
pub const ON_TIME_TOLERANCE_MS: i64 = 30_000;
/// Initial per-task backoff after a pre-claim failure (`PENDING_RETRY_INTERVAL_MS`).
pub const DUE_RETRY_INITIAL_MS: i64 = 60_000;
/// Maximum per-task backoff after repeated pre-claim failures (`PENDING_RETRY_MAX_MS`).
pub const DUE_RETRY_MAX_MS: i64 = 15 * 60_000;
/// Output recorded when a task reaches its `expiresAt` deadline (`EXPIRED_OUTPUT`).
pub const EXPIRED_OUTPUT: &str =
    "Skipped: this task passed its expiry deadline before running. It has been turned off.";
/// Timer-wakeup jitter grace when a scheduled fire lands exactly on `expiresAt` (`core.ts:743-749`).
pub const EXACT_EXPIRY_GRACE_MS: i64 = 5_000;

/// Pure wall-clock timer state (`createWallClockTimer`).
#[derive(Debug, Default, Clone)]
pub struct WallClockTimerState {
    target_at: Option<i64>,
    suspended: bool,
    consecutive_errors: u32,
}

impl WallClockTimerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_suspended(&self) -> bool {
        self.suspended
    }

    pub fn target_at(&self) -> Option<i64> {
        self.target_at
    }

    pub fn consecutive_errors(&self) -> u32 {
        self.consecutive_errors
    }

    /// Arm the single wall-clock timer for `target_at` (`None` disarms).
    pub fn arm(&mut self, target_at: Option<i64>) {
        self.target_at = target_at;
    }

    pub fn disarm(&mut self) {
        self.target_at = None;
    }

    /// TS `stop()`: nothing armed, and a suspension doesn't outlive the scheduler.
    pub fn stop(&mut self) {
        *self = Self::default();
    }

    /// Pause timer arming across OS sleep.
    pub fn suspend(&mut self) {
        self.suspended = true;
    }

    /// Resume after OS sleep; returns `true` when transitioning out of suspension.
    pub fn resume(&mut self) -> bool {
        let was_suspended = self.suspended;
        self.suspended = false;
        was_suspended
    }

    pub fn record_scan_ok(&mut self) {
        self.consecutive_errors = 0;
    }

    /// Record a failed due scan and arm exponential backoff (`5s` up to `60s`).
    pub fn record_scan_error(&mut self, now_ms: i64) -> i64 {
        self.consecutive_errors = self.consecutive_errors.saturating_add(1).min(8);
        let shift = self.consecutive_errors.saturating_sub(1).min(4);
        let backoff = WALL_CLOCK_ERROR_BACKOFF_MS.saturating_mul(1i64 << shift).min(WALL_CLOCK_MAX_SLICE_MS);
        let next = now_ms.saturating_add(backoff);
        self.target_at = Some(next);
        next
    }

    /// Bounded delay until the next wall-clock slice (`None` while suspended or disarmed).
    pub fn next_slice_delay_ms(&self, now_ms: i64) -> Option<u64> {
        if self.suspended {
            return None;
        }
        let target = self.target_at?;
        let raw = target.saturating_sub(now_ms);
        let bounded = raw.clamp(WALL_CLOCK_MIN_REFIRE_MS, WALL_CLOCK_MAX_SLICE_MS);
        u64::try_from(bounded).ok()
    }
}

/// Per-task exponential backoff for pre-claim failures (`dueRetryAt`).
#[derive(Debug, Default, Clone)]
pub struct DueRetryTracker {
    entries: HashMap<String, (i64, u32)>,
}

impl DueRetryTracker {
    pub fn record_failure(&mut self, task_id: &str, now_ms: i64) -> i64 {
        let failures = self.entries.get(task_id).map_or(0, |(_, f)| *f).saturating_add(1).min(5);
        let shift = failures.saturating_sub(1);
        let backoff = DUE_RETRY_INITIAL_MS.saturating_mul(1i64 << shift).min(DUE_RETRY_MAX_MS);
        let retry_at = now_ms.saturating_add(backoff);
        self.entries.insert(task_id.to_owned(), (retry_at, failures));
        retry_at
    }

    pub fn clear(&mut self, task_id: &str) {
        self.entries.remove(task_id);
    }

    pub fn clear_all(&mut self) {
        self.entries.clear();
    }

    pub fn retry_at(&self, task_id: &str) -> Option<i64> {
        self.entries.get(task_id).map(|(at, _)| *at)
    }

    pub fn is_cooling_down(&self, task_id: &str, now_ms: i64) -> bool {
        self.entries.get(task_id).is_some_and(|(at, _)| *at > now_ms)
    }

    pub fn next_retry_at(&self) -> Option<i64> {
        self.entries.values().map(|(at, _)| *at).min()
    }
}

/// Missed/due run deduplication keyed by task ID (`dueQueued`).
#[derive(Debug, Default, Clone)]
pub struct DueQueueTracker {
    queued: HashMap<String, u64>,
    next_token: u64,
}

impl DueQueueTracker {
    pub fn is_queued(&self, task_id: &str) -> bool {
        self.queued.contains_key(task_id)
    }

    /// Reserve a due-queue slot for `task_id`; returns `None` if already queued.
    pub fn try_enqueue(&mut self, task_id: &str) -> Option<u64> {
        if self.queued.contains_key(task_id) {
            return None;
        }
        self.next_token = self.next_token.saturating_add(1);
        let token = self.next_token;
        self.queued.insert(task_id.to_owned(), token);
        Some(token)
    }

    pub fn release(&mut self, task_id: &str, token: u64) {
        if self.queued.get(task_id).copied() == Some(token) {
            self.queued.remove(task_id);
        }
    }

    pub fn clear_task(&mut self, task_id: &str) {
        self.queued.remove(task_id);
    }

    pub fn clear_all(&mut self) {
        self.queued.clear();
    }
}

/// Internal wall-clock state owned by [`ScheduleServiceCore`].
#[derive(Default)]
pub(crate) struct WallClockState {
    pub timer: WallClockTimerState,
    pub retries: DueRetryTracker,
    pub due_queued: DueQueueTracker,
    pub scan_in_progress: bool,
    pub scan_pending: bool,
    pub scan_pending_catch_up: bool,
    pub wake_notifier: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for WallClockState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WallClockState")
            .field("timer", &self.timer)
            .field("retries", &self.retries)
            .field("due_queued", &self.due_queued)
            .field("scan_in_progress", &self.scan_in_progress)
            .field("scan_pending", &self.scan_pending)
            .field("has_wake_notifier", &self.wake_notifier.is_some())
            .finish()
    }
}

/// Summary returned by [`ScheduleServiceCore::process_due`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WallClockScanSummary {
    pub expired: usize,
    pub direct_dispatched: usize,
    pub catch_up_enqueued: usize,
    pub next_wake_at: Option<i64>,
}

/// Pure scan result computed from a task snapshot before dispatching side effects.
#[derive(Debug, Default)]
pub struct WallClockScanPlan {
    pub expired: Vec<ScheduledTask>,
    pub direct_due: Vec<(ScheduledTask, i64)>,
    pub catch_up_due: Vec<(ScheduledTask, i64)>,
    pub next_wake_at: Option<i64>,
}

/// Runtime filters passed to [`plan_due_scan`].
pub struct DueScanFilters<'a> {
    pub retries: &'a DueRetryTracker,
    pub due_queued: &'a DueQueueTracker,
    pub running_ids: &'a HashSet<String>,
    pub blocked_workspaces: &'a HashSet<String>,
    pub catch_up_next_start_at: Option<i64>,
}

/// Partition enabled tasks into expired, direct on-time fires, catch-up fires, and earliest next wake.
pub fn plan_due_scan(
    tasks: &[ScheduledTask],
    now_ms: i64,
    catch_up_mode: bool,
    filters: &DueScanFilters<'_>,
) -> WallClockScanPlan {
    let mut plan = WallClockScanPlan { next_wake_at: filters.catch_up_next_start_at, ..Default::default() };
    let mut consider_wake = |at: i64| {
        plan.next_wake_at = Some(match plan.next_wake_at {
            Some(prev) => prev.min(at),
            None => at,
        });
    };

    for task in tasks {
        if !task.enabled {
            continue;
        }
        if task.workspace_id.as_ref().is_some_and(|id| filters.blocked_workspaces.contains(id)) {
            continue;
        }
        if filters.running_ids.contains(&task.id) {
            continue;
        }
        // Trigger tasks have no cron schedule, but their `expiresAt` deadline is still enforced.
        if task.trigger.is_some() {
            if let Some(exp) = task.expires_at {
                if now_ms > exp {
                    plan.expired.push(task.clone());
                } else {
                    consider_wake(exp.saturating_add(1));
                }
            }
            continue;
        }
        let effective_expiry = match (task.expires_at, task.next_run_at) {
            (Some(exp), Some(due)) if due == exp => Some(exp.saturating_add(EXACT_EXPIRY_GRACE_MS)),
            (exp, _) => exp,
        };
        if let Some(exp) = effective_expiry
            && now_ms > exp
        {
            plan.expired.push(task.clone());
            continue;
        }
        if filters.retries.is_cooling_down(&task.id, now_ms) {
            if let Some(at) = filters.retries.retry_at(&task.id) {
                consider_wake(at);
            }
            continue;
        }
        if let Some(due) = task.next_run_at {
            if due <= now_ms {
                if filters.due_queued.is_queued(&task.id) {
                    continue;
                }
                let late_ms = now_ms.saturating_sub(due);
                if !catch_up_mode && late_ms <= ON_TIME_TOLERANCE_MS {
                    plan.direct_due.push((task.clone(), due));
                } else {
                    plan.catch_up_due.push((task.clone(), due));
                }
            } else {
                consider_wake(due);
            }
        } else if let Some(exp) = task.expires_at {
            // Task has no future occurrence before expiry: arm right after expiresAt so it auto-disables.
            consider_wake(exp.saturating_add(1));
        }
    }

    if let Some(retry_at) = filters.retries.next_retry_at() {
        consider_wake(retry_at);
    }

    plan
}

impl ScheduleServiceCore {
    /// Install a callback invoked whenever the wall-clock loop should wake immediately
    /// (after save, resume, or run completion).
    pub fn set_wake_notifier(&self, notifier: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.wall_clock_lock().wake_notifier = notifier;
    }

    /// Wake the wall-clock loop if a notifier is installed and the scheduler is not suspended.
    pub(crate) fn notify_wake(&self) {
        let cb = {
            let wc = self.wall_clock_lock();
            if wc.timer.is_suspended() { None } else { wc.wake_notifier.clone() }
        };
        if let Some(cb) = cb {
            cb();
        }
    }

    /// Pause wall-clock timer arming across OS sleep (`service.suspend()`).
    pub fn suspend(&self) {
        let mut wc = self.wall_clock_lock();
        wc.timer.suspend();
    }

    /// Whether the unified wall-clock scheduler is suspended across OS sleep.
    pub fn is_suspended(&self) -> bool {
        self.wall_clock_lock().timer.is_suspended()
    }

    /// Current wall-clock wake target (epoch ms), if armed and not suspended.
    pub fn next_wall_clock_wake_at(&self) -> Option<i64> {
        let wc = self.wall_clock_lock();
        if wc.timer.is_suspended() { None } else { wc.timer.target_at() }
    }

    /// Next bounded delay for the single wall-clock timer (`100ms..=60s`), or `None` when idle/suspended.
    pub fn next_wall_clock_delay_ms(&self, now_ms: i64) -> Option<u64> {
        self.wall_clock_lock().timer.next_slice_delay_ms(now_ms)
    }

    /// Clear suspension, reconcile due work (catching up fires missed during sleep), and
    /// re-evaluate deferred catch-up entries (`service.resume()` 0-arg form).
    pub async fn resume_scheduler(self: &Arc<Self>) -> Result<WallClockScanSummary, String> {
        if !self.try_is_active() {
            return Ok(WallClockScanSummary::default());
        }
        let was_suspended = self.wall_clock_lock().timer.resume();
        let summary = self.process_due(was_suspended).await?;
        let _ = self.reevaluate_catch_up();
        Ok(summary)
    }

    /// Unified coalesced wall-clock scan (`processDue`):
    /// expires tasks past `expiresAt`, dispatches on-time fires directly, enqueues overdue fires
    /// through bounded catch-up with dedupe, backs off on store errors (`5s`..`60s`), and arms
    /// the next unified wake target.
    pub async fn process_due(self: &Arc<Self>, catch_up_mode: bool) -> Result<WallClockScanSummary, String> {
        if !self.try_is_active() || self.is_suspended() {
            return Ok(WallClockScanSummary::default());
        }
        {
            let mut wc = self.wall_clock_lock();
            if wc.scan_in_progress {
                wc.scan_pending = true;
                wc.scan_pending_catch_up |= catch_up_mode;
                return Ok(WallClockScanSummary::default());
            }
            wc.scan_in_progress = true;
        }

        let mut total = WallClockScanSummary::default();
        let mut current_catch_up = catch_up_mode;
        loop {
            let outcome = self.run_single_due_scan(current_catch_up).await;
            let next_round = {
                let mut wc = self.wall_clock_lock();
                if wc.scan_pending && self.try_is_active() && !wc.timer.is_suspended() {
                    let next_cu = wc.scan_pending_catch_up;
                    wc.scan_pending = false;
                    wc.scan_pending_catch_up = false;
                    Some(next_cu)
                } else {
                    wc.scan_in_progress = false;
                    wc.scan_pending = false;
                    wc.scan_pending_catch_up = false;
                    None
                }
            };
            match outcome {
                Ok(summary) => {
                    total.expired += summary.expired;
                    total.direct_dispatched += summary.direct_dispatched;
                    total.catch_up_enqueued += summary.catch_up_enqueued;
                    total.next_wake_at = summary.next_wake_at;
                }
                Err(error) => {
                    let now = self.store_ref().now_ms();
                    let next = self.wall_clock_lock().timer.record_scan_error(now);
                    self.events_ref().error_with("Scheduled wall-clock due scan failed.", &error);
                    if next_round.is_none() {
                        return Err(format!("{error} (next retry at {next})"));
                    }
                }
            }
            match next_round {
                Some(next_cu) => current_catch_up = next_cu,
                None => return Ok(total),
            }
        }
    }

    async fn run_single_due_scan(self: &Arc<Self>, catch_up_mode: bool) -> Result<WallClockScanSummary, String> {
        let revision = self.current_startup_revision();
        let is_current = self.startup_owner_for(revision);
        if !is_current() || !self.try_is_active() || self.is_suspended() {
            return Ok(WallClockScanSummary::default());
        }
        let tasks = self.store_ref().list_checked().await?;
        if !is_current() || !self.try_is_active() || self.is_suspended() {
            return Ok(WallClockScanSummary::default());
        }
        let now = self.store_ref().now_ms();
        let running_ids = self.running_task_ids();
        let blocked_workspaces = self.blocked_workspace_ids();
        let catch_up_next = self.catch_up_next_start_at();
        let plan = {
            let wc = self.wall_clock_lock();
            let filters = DueScanFilters {
                retries: &wc.retries,
                due_queued: &wc.due_queued,
                running_ids: &running_ids,
                blocked_workspaces: &blocked_workspaces,
                catch_up_next_start_at: catch_up_next,
            };
            plan_due_scan(&tasks, now, catch_up_mode, &filters)
        };

        let mut expired_count = 0usize;
        for task in &plan.expired {
            if !is_current() {
                break;
            }
            if self.expire_task(task, now, &is_current).await {
                expired_count += 1;
            }
        }

        let mut direct_dispatched = 0usize;
        for (task, due) in plan.direct_due {
            if !is_current() {
                break;
            }
            if task.bot_id.is_some() && !self.execution_runs_bot_routines() {
                continue;
            }
            let Some(owner) = self.fire_owner(&task.id, &is_current) else { continue };
            let Some(token) = self.wall_clock_lock().due_queued.try_enqueue(&task.id) else {
                continue;
            };
            let options = DispatchOptions {
                run_id: None,
                expected_updated_at: None,
                kind: DispatchKind::Automatic { is_current: Arc::clone(&owner), missed_at: due },
            };
            match self.dispatch_wall_clock(&task.id, options) {
                Ok(Dispatched::Started(handle)) => {
                    direct_dispatched += 1;
                    let core = Arc::clone(self);
                    let task_clone = task.clone();
                    drop(tokio::spawn(async move {
                        let res = handle.await;
                        core.wall_clock_lock().due_queued.release(&task_clone.id, token);
                        match res {
                            Ok(Ok(_)) | Ok(Err(DispatchError::Unclaimable(_))) => {}
                            Ok(Err(error)) => {
                                core.record_unexpected_wall_clock_failure(&task_clone, error.message(), &owner).await;
                            }
                            Err(join_err) => {
                                core.record_unexpected_wall_clock_failure(
                                    &task_clone,
                                    &format!("Scheduled task run stopped: {join_err}"),
                                    &owner,
                                )
                                .await;
                            }
                        }
                    }));
                }
                Ok(Dispatched::Skipped) | Err(_) => {
                    self.wall_clock_lock().due_queued.release(&task.id, token);
                }
            }
        }

        let mut catch_up_enqueued = 0usize;
        for (task, due) in plan.catch_up_due {
            if !is_current() {
                break;
            }
            if task.bot_id.is_some() && !self.execution_runs_bot_routines() {
                continue;
            }
            let Some(owner) = self.fire_owner(&task.id, &is_current) else { continue };
            let Some(token) = self.wall_clock_lock().due_queued.try_enqueue(&task.id) else {
                continue;
            };
            let entry_current = Arc::clone(&owner);
            self.enqueue_missed_fire(
                MissedFire { task, missed_at: due, is_current: owner, due_token: token },
                move || entry_current(),
            );
            catch_up_enqueued += 1;
        }
        if catch_up_enqueued > 0 {
            self.pump_catch_up(self.store_ref().now_ms());
        }

        // Compute final next wake after mutations/enqueues.
        let final_wake = {
            let mut next = plan.next_wake_at;
            if let Some(cu_next) = self.catch_up_next_start_at() {
                next = Some(next.map_or(cu_next, |prev| prev.min(cu_next)));
            }
            let mut wc = self.wall_clock_lock();
            wc.timer.record_scan_ok();
            wc.timer.arm(next);
            next
        };

        Ok(WallClockScanSummary {
            expired: expired_count,
            direct_dispatched,
            catch_up_enqueued,
            next_wake_at: final_wake,
        })
    }

    /// TS `ownsFire`: the scan is current and the task keeps the job it was scheduled with. A task
    /// with no job (being edited, paused or blocked) is left for the scan its scheduling requests.
    fn fire_owner(&self, task_id: &str, is_current: &IsCurrent) -> Option<IsCurrent> {
        self.job(task_id).map(|job| self.catch_up_owner(Arc::clone(is_current), &job))
    }

    /// What turns a task off for good.
    pub(crate) fn finished_patch(at: i64) -> RuntimePatch {
        RuntimePatch {
            enabled: Some(false),
            completed_at: Some(Some(at)),
            next_run_at: Some(None),
            ..Default::default()
        }
    }

    /// TS `completeTask(taskId, reason, expectedUpdatedAt)`: a check that returned `done` (or
    /// reached its expiry) turns its own task off, unless the task was edited meanwhile. Answers
    /// whether the task is over.
    pub async fn complete_task(
        &self,
        task_id: &str,
        reason: Option<&str>,
        expected_updated_at: Option<i64>,
    ) -> Result<bool, String> {
        let lock = self.task_lock(task_id).await;
        let _guard = lock.lock().await;
        let Some(current) = self.store_ref().get_checked(task_id).await? else { return Ok(true) };
        if expected_updated_at.is_some_and(|expected| expected != current.updated_at) {
            return Ok(false);
        }
        self.stop_job_by_id(task_id);
        if !current.enabled && current.completed_at.is_some() {
            return Ok(true);
        }
        let now = self.store_ref().now_ms();
        self.store_ref().update_runtime_if(task_id, Self::finished_patch(now), &|| true).await?;
        let mut payload = serde_json::json!({ "taskId": task_id, "completed": true });
        if let Some(reason) = reason {
            payload["reason"] = reason.into();
        }
        self.events_ref().broadcast(payload);
        Ok(true)
    }

    /// Record a too-late skip after claiming the fire (logging and continuing on `record_run_if` error).
    pub(crate) async fn finish_late_chat_fire(
        &self,
        task: &ScheduledTask,
        claimed: &ScheduledTask,
        fire: i64,
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<ScheduledRun, String> {
        let at = self.store_ref().now_ms();
        let finished = task.run_at.is_some() || (task.expires_at.is_some() && claimed.next_run_at.is_none());
        if claimed.enabled && finished {
            self.store_ref().update_runtime_if(&task.id, Self::finished_patch(at), is_current).await?;
            if !is_current() {
                return Err("This scheduled task was cancelled.".to_owned());
            }
        }
        let skipped = ScheduledRun {
            id: format!("late:{}:{fire}", task.id),
            task_id: task.id.clone(),
            started_at: at,
            finished_at: at,
            result: ScheduledRunResult::Skipped,
            output: crate::service::TOO_LATE_OUTPUT.to_owned(),
            error: None,
            chat_id: claimed.chat_id.clone(),
            cancelled: None,
            skip_reason: Some("too_late".to_owned()),
            by_hand: None,
        };
        let recorded = match self.store_ref().record_run_if(skipped.clone(), is_current).await {
            Ok(run) => run,
            Err(err) => {
                self.events_ref()
                    .error_with(&format!("Could not record late skip for scheduled task {}.", task.id), &err);
                skipped
            }
        };
        if !claimed.enabled || finished {
            self.stop_job_by_id(&task.id);
        }
        self.events_ref().broadcast(serde_json::json!({ "taskId": task.id }));
        Ok(recorded)
    }

    /// Arm wall-clock wake for a trigger task's `expiresAt` (if any) and wake the timer loop.
    pub(crate) fn arm_trigger_expiry_wake(&self, task: &ScheduledTask) {
        if let Some(exp) = task.expires_at {
            let mut wc = self.wall_clock_lock();
            let wake = exp.saturating_add(1);
            if wc.timer.target_at().is_none_or(|t| wake < t) {
                wc.timer.arm(Some(wake));
            }
        }
        self.notify_wake();
    }

    /// Expire `task` during an automatic or trigger-event dispatch, recording a skipped run.
    pub(crate) async fn expire_during_dispatch(
        &self,
        task: &ScheduledTask,
        now_ms: i64,
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<ScheduledRun, String> {
        self.store_ref().update_runtime_if(&task.id, Self::finished_patch(now_ms), is_current).await?;
        if !is_current() {
            return Err("This scheduled task was cancelled.".to_owned());
        }
        let skipped = ScheduledRun {
            id: format!("expired:{}:{now_ms}", task.id),
            task_id: task.id.clone(),
            started_at: now_ms,
            finished_at: now_ms,
            result: ScheduledRunResult::Skipped,
            output: EXPIRED_OUTPUT.to_owned(),
            error: None,
            chat_id: task.chat_id.clone(),
            cancelled: None,
            skip_reason: Some("expired".to_owned()),
            by_hand: None,
        };
        let recorded = match self.store_ref().record_run_if(skipped.clone(), is_current).await {
            Ok(run) => run,
            Err(err) => {
                self.events_ref()
                    .error_with(&format!("Could not record expired skip for scheduled task {}.", task.id), &err);
                skipped
            }
        };
        self.wall_clock_lock().retries.clear(&task.id);
        self.stop_job_by_id(&task.id);
        self.events_ref().broadcast(serde_json::json!({ "taskId": task.id }));
        Ok(recorded)
    }

    async fn expire_task(&self, task: &ScheduledTask, now_ms: i64, is_current: &IsCurrent) -> bool {
        let owner = Arc::clone(is_current);
        match self.expire_during_dispatch(task, now_ms, &move || owner()).await {
            Ok(_) => true,
            Err(error) => {
                if is_current() {
                    self.events_ref().error_with(&format!("Could not turn off expired task {}.", task.id), &error);
                }
                false
            }
        }
    }

    /// Complete a one-shot `runAt` task or a cron task whose next occurrence exceeds `expiresAt`.
    pub(crate) async fn maybe_complete_after_run(
        &self,
        task: &ScheduledTask,
        claimed: &ScheduledTask,
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        if task.trigger.is_some() || !is_current() {
            return Ok(());
        }
        let now = self.store_ref().now_ms();
        let exhausted = task.run_at.is_some()
            || (task.expires_at.is_some() && compute_next_run(claimed, now).ok().flatten().is_none());
        if exhausted {
            self.store_ref().update_runtime_if(&task.id, Self::finished_patch(now), is_current).await?;
            self.stop_job_by_id(&task.id);
            self.events_ref().broadcast(serde_json::json!({ "taskId": task.id }));
        }
        Ok(())
    }

    /// Record a pre-claim failure backoff (`60s` -> `15m`) for `task_id`.
    pub(crate) fn record_due_retry(&self, task_id: &str) {
        let now = self.store_ref().now_ms();
        let retry_at = self.wall_clock_lock().retries.record_failure(task_id, now);
        let mut wc = self.wall_clock_lock();
        let current = wc.timer.target_at();
        if current.is_none_or(|t| retry_at < t) {
            wc.timer.arm(Some(retry_at));
        }
    }

    /// Clear any pending due-retry backoff or due-queue dedupe marker for `task_id`.
    pub(crate) fn clear_task_wall_clock_state(&self, task_id: &str) {
        let mut wc = self.wall_clock_lock();
        wc.retries.clear(task_id);
        wc.due_queued.clear_task(task_id);
    }

    /// Compute the next occurrence after `after_ms` honoring `runAt` and `expiresAt`.
    pub(crate) fn next_occurrence_for_advance(task: &ScheduledTask, after_ms: i64) -> Result<Option<i64>, String> {
        if task.run_at.is_some() || !task.enabled {
            return Ok(None);
        }
        compute_next_run(task, after_ms)
    }

    /// Sync the wall-clock target from currently armed jobs (used after save/resume/pause).
    pub(crate) fn sync_wall_clock_from_jobs(&self) {
        let next = self.next_job_fire_at();
        let mut wc = self.wall_clock_lock();
        let retry_next = wc.retries.next_retry_at();
        let target = match (next, retry_next) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        wc.timer.arm(target);
    }
}
