//! Post-sleep online-aware wake coordinator (`main/services/schedule-resume-wake.ts`, PR #1130).
//!
//! After OS sleep/resume, waits for `online_reads` (default 2) consecutive `is_online() == true`
//! checks spaced `poll_ms` (default 2 s) apart — up to `max_wait_ms` (default 120 s) — before
//! invoking `on_ready`. A second `suspend()`, a newer `resume()`, or `dispose()` cancels any
//! in-flight wait cleanly via a generation counter.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;

pub const DEFAULT_RESUME_WAKE_POLL_MS: u64 = 2_000;
pub const MIN_RESUME_WAKE_POLL_MS: u64 = 10;
pub const DEFAULT_RESUME_WAKE_ONLINE_READS: u32 = 2;
pub const DEFAULT_RESUME_WAKE_MAX_WAIT_MS: i64 = 120_000;

/// Configuration for [`ResumeWakeStateMachine`] and [`ScheduleResumeWake`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumeWakeConfig {
    pub poll_ms: u64,
    pub online_reads: u32,
    pub max_wait_ms: i64,
}

impl Default for ResumeWakeConfig {
    fn default() -> Self {
        Self {
            poll_ms: DEFAULT_RESUME_WAKE_POLL_MS,
            online_reads: DEFAULT_RESUME_WAKE_ONLINE_READS,
            max_wait_ms: DEFAULT_RESUME_WAKE_MAX_WAIT_MS,
        }
    }
}

impl ResumeWakeConfig {
    pub fn normalized(self) -> Self {
        Self {
            poll_ms: self.poll_ms.max(MIN_RESUME_WAKE_POLL_MS),
            online_reads: self.online_reads.max(1),
            max_wait_ms: self.max_wait_ms.max(0),
        }
    }
}

/// Outcome of one synchronous probe step in [`ResumeWakeStateMachine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeWakeStep {
    /// Wake coordinator is idle, suspended, or disposed.
    Inactive,
    /// Online threshold reached (or deadline hit); caller should run `on_ready`.
    Ready,
    /// Still waiting; schedule the next probe after `poll_ms` milliseconds.
    Wait { poll_ms: u64 },
}

/// Deterministic, fake-clock-testable state machine behind [`ScheduleResumeWake`].
#[derive(Debug)]
pub struct ResumeWakeStateMachine {
    config: ResumeWakeConfig,
    generation: u64,
    active_generation: Option<u64>,
    deadline_ms: i64,
    consecutive_online: u32,
    disposed: bool,
}

impl ResumeWakeStateMachine {
    pub fn new(config: ResumeWakeConfig) -> Self {
        Self {
            config: config.normalized(),
            generation: 0,
            active_generation: None,
            deadline_ms: 0,
            consecutive_online: 0,
            disposed: false,
        }
    }

    pub fn config(&self) -> ResumeWakeConfig {
        self.config
    }

    pub fn is_waiting(&self) -> bool {
        self.active_generation.is_some() && !self.disposed
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Begin a new resume wait at `now_ms`, superseding any previous wait, and immediately
    /// evaluate the first `is_online` read.
    pub fn resume(&mut self, now_ms: i64, is_online: bool) -> ResumeWakeStep {
        if self.disposed {
            return ResumeWakeStep::Inactive;
        }
        self.generation = self.generation.saturating_add(1);
        self.active_generation = Some(self.generation);
        self.deadline_ms = now_ms.saturating_add(self.config.max_wait_ms);
        self.consecutive_online = 0;
        self.probe(self.generation, now_ms, is_online)
    }

    /// Evaluate a scheduled poll tick for `generation` at `now_ms`.
    pub fn probe(&mut self, generation: u64, now_ms: i64, is_online: bool) -> ResumeWakeStep {
        if self.disposed || self.active_generation != Some(generation) {
            return ResumeWakeStep::Inactive;
        }
        if is_online {
            self.consecutive_online = self.consecutive_online.saturating_add(1);
        } else {
            self.consecutive_online = 0;
        }
        if self.consecutive_online >= self.config.online_reads || now_ms >= self.deadline_ms {
            self.active_generation = None;
            return ResumeWakeStep::Ready;
        }
        ResumeWakeStep::Wait { poll_ms: self.config.poll_ms }
    }

    /// Cancel any in-flight wait on OS sleep/suspend.
    pub fn suspend(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.active_generation = None;
        self.consecutive_online = 0;
    }

    /// Permanently dispose the coordinator; future `resume()` calls are no-ops.
    pub fn dispose(&mut self) {
        self.disposed = true;
        self.suspend();
    }
}

/// Async post-sleep wake coordinator backed by a Tokio runtime handle.
pub struct ScheduleResumeWake {
    config: ResumeWakeConfig,
    is_online: Arc<dyn Fn() -> bool + Send + Sync>,
    on_ready: Arc<dyn Fn() + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    generation: Arc<AtomicU64>,
    disposed: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    state: Arc<Mutex<ResumeWakeStateMachine>>,
}

impl ScheduleResumeWake {
    pub fn new(
        config: ResumeWakeConfig,
        is_online: Arc<dyn Fn() -> bool + Send + Sync>,
        on_ready: Arc<dyn Fn() + Send + Sync>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        let normalized = config.normalized();
        Self {
            config: normalized,
            is_online,
            on_ready,
            now,
            generation: Arc::new(AtomicU64::new(0)),
            disposed: Arc::new(AtomicBool::new(false)),
            cancel_notify: Arc::new(Notify::new()),
            state: Arc::new(Mutex::new(ResumeWakeStateMachine::new(normalized))),
        }
    }

    pub fn is_waiting(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).is_waiting()
    }

    /// Cancel any active wait (e.g. OS went back to sleep).
    pub fn suspend(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.state.lock().unwrap_or_else(PoisonError::into_inner).suspend();
        self.cancel_notify.notify_waiters();
    }

    /// Permanently dispose the coordinator on shutdown.
    pub fn dispose(&self) {
        self.disposed.store(true, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.state.lock().unwrap_or_else(PoisonError::into_inner).dispose();
        self.cancel_notify.notify_waiters();
    }

    /// Start (or restart) waiting for 2 consecutive online reads on `handle`, then invoke `on_ready`.
    pub fn resume(&self, handle: &tokio::runtime::Handle) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        let now_ms = (self.now)();
        let online = (self.is_online)();
        let (step, gen_id) = {
            let mut sm = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let step = sm.resume(now_ms, online);
            let gen_id = sm.generation();
            (step, gen_id)
        };
        self.generation.store(gen_id, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();

        match step {
            ResumeWakeStep::Inactive => {}
            ResumeWakeStep::Ready => (self.on_ready)(),
            ResumeWakeStep::Wait { poll_ms } => {
                let state = Arc::clone(&self.state);
                let is_online = Arc::clone(&self.is_online);
                let on_ready = Arc::clone(&self.on_ready);
                let now = Arc::clone(&self.now);
                let generation = Arc::clone(&self.generation);
                let disposed = Arc::clone(&self.disposed);
                let cancel_notify = Arc::clone(&self.cancel_notify);
                let mut next_wait = poll_ms.max(self.config.poll_ms);
                drop(handle.spawn(async move {
                    loop {
                        tokio::select! {
                            () = tokio::time::sleep(Duration::from_millis(next_wait)) => {}
                            () = cancel_notify.notified() => {
                                if disposed.load(Ordering::SeqCst) || generation.load(Ordering::SeqCst) != gen_id {
                                    return;
                                }
                            }
                        }
                        if disposed.load(Ordering::SeqCst) || generation.load(Ordering::SeqCst) != gen_id {
                            return;
                        }
                        let online = (is_online)();
                        let now_ms = (now)();
                        let step = state.lock().unwrap_or_else(PoisonError::into_inner).probe(gen_id, now_ms, online);
                        match step {
                            ResumeWakeStep::Inactive => return,
                            ResumeWakeStep::Ready => {
                                (on_ready)();
                                return;
                            }
                            ResumeWakeStep::Wait { poll_ms } => {
                                next_wait = poll_ms;
                            }
                        }
                    }
                }));
            }
        }
    }
}
