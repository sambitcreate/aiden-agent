//! Ports renderer/lib/appearance-runtime.ts (`beginAppearanceIntent`, `runAppearanceIntent`,
//! `createNativeAppearanceRevisionTracker`, `reconcileRuntimeAppearanceEvent`,
//! `rebaseAppearanceIntentAfterFailure`, `reconcileNativeThemeChange`) and the 220 ms save
//! debounce of `appearance-settings.tsx` (`scheduleSave`).
//!
//! Command-K, full Settings and hydration share one revision counter. A newer intent
//! invalidates queued older work, and work already running sees its guard turn stale, so it
//! cannot roll back over its successor. The TS promise chain becomes an explicit queue: callers
//! `submit` work, `start_next` hands out the next job (skipping stale ones) and `finish` ends it.

use std::collections::VecDeque;

use crate::config::{AppearanceConfig, AppearanceMode};
use crate::normalize::normalize_config;

/// One queued or running unit of appearance work (`runAppearanceIntent`'s operation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(u64);

/// Where a job is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    /// Waiting behind the running job.
    Queued,
    /// Handed out by [`AppearanceIntents::start_next`]; not finished.
    Running,
    /// Its revision was stale when its turn came: it never ran (`undefined`).
    Skipped,
    /// Finished.
    Done,
}

/// A started job: what `operation(isCurrent)` receives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartedJob {
    pub id: JobId,
    pub revision: u64,
}

/// The shared intent counter and the serialized work queue.
#[derive(Debug, Default)]
pub struct AppearanceIntents {
    revision: u64,
    next_job: u64,
    queue: VecDeque<(JobId, u64)>,
    running: Option<JobId>,
    states: Vec<(JobId, JobState)>,
}

impl AppearanceIntents {
    /// A fresh counter at revision 0.
    pub fn new() -> Self {
        Self::default()
    }

    /// `beginAppearanceIntent()`: claim ownership for a user-authored change.
    pub fn begin(&mut self) -> u64 {
        self.revision += 1;
        self.revision
    }

    /// `readAppearanceIntentRevision()`.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// `isAppearanceIntentCurrent(revision)`.
    pub fn is_current(&self, revision: u64) -> bool {
        revision == self.revision
    }

    fn set_state(&mut self, id: JobId, state: JobState) {
        if let Some(entry) = self.states.iter_mut().find(|(j, _)| *j == id) {
            entry.1 = state;
        } else {
            self.states.push((id, state));
        }
    }

    /// `runAppearanceIntent(revision, operation)`: queue work behind whatever runs now.
    pub fn submit(&mut self, revision: u64) -> JobId {
        self.next_job += 1;
        let id = JobId(self.next_job);
        self.queue.push_back((id, revision));
        self.set_state(id, JobState::Queued);
        id
    }

    /// The next job to run, once nothing is running. Jobs whose revision went stale while queued
    /// are skipped (they resolve to `undefined` in TS) and never handed out.
    pub fn start_next(&mut self) -> Option<StartedJob> {
        if self.running.is_some() {
            return None;
        }
        while let Some((id, revision)) = self.queue.pop_front() {
            if !self.is_current(revision) {
                self.set_state(id, JobState::Skipped);
                continue;
            }
            self.running = Some(id);
            self.set_state(id, JobState::Running);
            return Some(StartedJob { id, revision });
        }
        None
    }

    /// The running job finished (resolved or rejected); the next may start.
    pub fn finish(&mut self, id: JobId) {
        if self.running == Some(id) {
            self.running = None;
        }
        self.set_state(id, JobState::Done);
    }

    /// Where `id` is.
    pub fn state(&self, id: JobId) -> Option<JobState> {
        self.states.iter().find(|(j, _)| *j == id).map(|(_, s)| *s)
    }

    /// `rebaseAppearanceIntentAfterFailure(pending, failed, current)`: a failed newer intent hands
    /// ownership back to an older pending save under a fresh revision.
    pub fn rebase_after_failure(&mut self, pending: Option<u64>, failed: u64, current: u64) -> Option<u64> {
        match pending {
            Some(p) if p != failed && failed == current => Some(self.begin()),
            _ => None,
        }
    }
}

/// `createNativeAppearanceRevisionTracker()`: re-read native state that changed during a read.
#[derive(Debug, Default)]
pub struct NativeRevisionTracker {
    revision: u64,
}

/// A read in flight: the revision it started at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeRead(u64);

impl NativeRevisionTracker {
    /// A tracker at revision 0.
    pub fn new() -> Self {
        Self::default()
    }

    /// `markChanged()`.
    pub fn mark_changed(&mut self) {
        self.revision += 1;
    }

    /// Starts one attempt of `readStable`.
    pub fn begin_read(&self) -> NativeRead {
        NativeRead(self.revision)
    }

    /// Whether the attempt's result is stable; `false` means read again.
    pub fn is_stable(&self, read: NativeRead) -> bool {
        read.0 == self.revision
    }

    /// `readStable(read)` for a synchronous reader: reads until no change landed during a read.
    pub fn read_stable<T>(&mut self, mut read: impl FnMut(&mut Self) -> T) -> T {
        loop {
            let started = self.begin_read();
            let info = read(self);
            if self.is_stable(started) {
                return info;
            }
        }
    }
}

/// `ReconciledRuntimeAppearance`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReconciledRuntime {
    pub config: AppearanceConfig,
    pub supersedes_pending: bool,
}

/// `reconcileRuntimeAppearanceEvent(config, pendingRevision, currentRevision)`.
pub fn reconcile_runtime_event(config: &AppearanceConfig, pending: Option<u64>, current: u64) -> ReconciledRuntime {
    ReconciledRuntime { config: normalize_config(config), supersedes_pending: pending.is_some_and(|p| p != current) }
}

/// `NativeAppearanceSignal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeSignal {
    pub should_use_dark_colors: bool,
    pub should_use_high_contrast_colors: Option<bool>,
    pub theme_source: Option<AppearanceMode>,
}

/// `ReconciledNativeAppearance`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReconciledNative {
    pub config: AppearanceConfig,
    pub native_uses_dark_colors: bool,
    pub system_high_contrast: bool,
}

/// `reconcileNativeThemeChange(config, signal)`: a notification describing an older source is
/// dropped; the intent-owned config stays authoritative.
pub fn reconcile_native_theme_change(config: &AppearanceConfig, signal: NativeSignal) -> Option<ReconciledNative> {
    let normalized = normalize_config(config);
    if signal.theme_source.is_some_and(|source| source != normalized.mode) {
        return None;
    }
    Some(ReconciledNative {
        config: normalized,
        native_uses_dark_colors: signal.should_use_dark_colors,
        system_high_contrast: signal.should_use_high_contrast_colors == Some(true),
    })
}

/// The debounce before an appearance change is written to settings (`scheduleSave`).
pub const SAVE_DEBOUNCE_MS: u64 = 220;

/// `scheduleSave`'s timer: the newest change wins and is written 220 ms after the last edit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SaveDebounce {
    pending: Option<(AppearanceConfig, u64, u64)>,
}

impl SaveDebounce {
    /// No save pending.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace any pending save with `config` under `revision`, due 220 ms after `now_ms`.
    pub fn schedule(&mut self, config: AppearanceConfig, revision: u64, now_ms: u64) {
        self.pending = Some((config, revision, now_ms + SAVE_DEBOUNCE_MS));
    }

    /// Clear the timer (an unsafe draft is never saved).
    pub fn cancel(&mut self) {
        self.pending = None;
    }

    /// When the pending save is due.
    pub fn due_at(&self) -> Option<u64> {
        self.pending.as_ref().map(|(_, _, due)| *due)
    }

    /// The pending config and revision, if any (`pendingSaveRef`).
    pub fn pending(&self) -> Option<(&AppearanceConfig, u64)> {
        self.pending.as_ref().map(|(c, r, _)| (c, *r))
    }

    /// The save to queue once its timer fired at `now_ms`.
    pub fn take_due(&mut self, now_ms: u64) -> Option<(AppearanceConfig, u64)> {
        if self.due_at().is_some_and(|due| now_ms >= due) { self.pending.take().map(|(c, r, _)| (c, r)) } else { None }
    }
}
