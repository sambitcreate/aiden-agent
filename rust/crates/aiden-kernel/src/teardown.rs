//! Ordered teardown (`main/teardown-registry.ts`): features register [`TeardownStep`]s, and
//! [`crate::KernelHost::run_teardown`] runs them once, in order, when the app quits.
//!
//! A step either runs on the host's own thread and bounds itself, or prepares work for a thread
//! of its own that is waited for at most its budget, so one hung service never holds up the rest.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

use crate::{KernelError, KernelHost};

/// How long a step that asked for it waits for the steps that ran out of time before it
/// (`SHUTDOWN_ABANDONED_STEP_WAIT_MS`).
pub const ABANDONED_STEP_WAIT: Duration = Duration::from_millis(500);

/// Work a step hands to its own thread.
pub type TeardownWork = Box<dyn FnOnce() + Send>;

enum Run<S> {
    Host(fn(&mut S)),
    Worker(fn(&mut S) -> Option<TeardownWork>),
}

/// One named step of the teardown.
pub struct TeardownStep<S> {
    label: &'static str,
    order: u32,
    budget: Duration,
    group: Option<&'static str>,
    after_abandoned: bool,
    run: Run<S>,
}

impl<S> fmt::Debug for TeardownStep<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeardownStep")
            .field("label", &self.label)
            .field("order", &self.order)
            .field("budget", &self.budget)
            .field("group", &self.group)
            .finish_non_exhaustive()
    }
}

impl<S> TeardownStep<S> {
    /// A step that needs the host itself. It runs on the host's thread, so it must bound its own
    /// waits; `budget` says to how much.
    #[must_use]
    pub const fn on_host(label: &'static str, order: u32, budget: Duration, run: fn(&mut S)) -> Self {
        Self { label, order, budget, group: None, after_abandoned: false, run: Run::Host(run) }
    }

    /// A step that waits on a service. `prepare` takes what it needs from the host and returns
    /// the work, which gets its own thread and is left behind after `budget`. `None` means there
    /// is nothing to end, such as a service that never started.
    #[must_use]
    pub const fn on_worker(
        label: &'static str,
        order: u32,
        budget: Duration,
        prepare: fn(&mut S) -> Option<TeardownWork>,
    ) -> Self {
        Self { label, order, budget, group: None, after_abandoned: false, run: Run::Worker(prepare) }
    }

    /// Run alongside the other steps of the same order and `group`.
    #[must_use]
    pub const fn in_group(mut self, group: &'static str) -> Self {
        self.group = Some(group);
        self
    }

    /// First give the steps that ran out of time [`ABANDONED_STEP_WAIT`] to finish after all.
    #[must_use]
    pub const fn after_abandoned(mut self) -> Self {
        self.after_abandoned = true;
        self
    }
}

/// How a step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeardownOutcome {
    /// It finished.
    Done,
    /// There was nothing to end.
    Skipped,
    /// It panicked, or its thread could not start.
    Failed,
    /// Its budget ran out; the work was left behind.
    TimedOut,
}

/// What the teardown reports as it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeardownEvent {
    /// A step starts.
    Started(&'static str),
    /// A step ended.
    Finished(&'static str, TeardownOutcome),
}

/// The step table.
pub struct TeardownRegistry<S> {
    /// Ascending by order, first registered first within one.
    pending: Vec<TeardownStep<S>>,
    labels: Vec<&'static str>,
    begun: bool,
}

impl<S> fmt::Debug for TeardownRegistry<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeardownRegistry").field("pending", &self.pending).field("begun", &self.begun).finish()
    }
}

impl<S> Default for TeardownRegistry<S> {
    fn default() -> Self {
        Self { pending: Vec::new(), labels: Vec::new(), begun: false }
    }
}

impl<S> TeardownRegistry<S> {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a step. One registered by a running step still runs, in its order's place among
    /// the steps that are left.
    ///
    /// # Errors
    /// [`KernelError::DuplicateTeardownStep`].
    pub fn register(&mut self, step: TeardownStep<S>) -> Result<(), KernelError> {
        if self.labels.contains(&step.label) {
            return Err(KernelError::DuplicateTeardownStep(step.label));
        }
        self.labels.push(step.label);
        let at = self.pending.partition_point(|other| other.order <= step.order);
        self.pending.insert(at, step);
        Ok(())
    }

    /// Labels of the steps still to run, in order.
    #[must_use]
    pub fn pending(&self) -> Vec<&'static str> {
        self.pending.iter().map(|step| step.label).collect()
    }

    /// Whether the teardown has started.
    #[must_use]
    pub fn has_begun(&self) -> bool {
        self.begun
    }

    /// The longest the registered steps can take when every one uses its whole budget
    /// (`SHUTDOWN_HARD_CEILING_MS` without its slack): serial steps add up, and of a group only
    /// the slowest counts.
    #[must_use]
    pub fn worst_case(&self) -> Duration {
        let mut total = Duration::ZERO;
        let mut groups: Vec<(u32, &'static str, Duration)> = Vec::new();
        for step in &self.pending {
            let budget = step.budget + if step.after_abandoned { ABANDONED_STEP_WAIT } else { Duration::ZERO };
            let Some(group) = step.group else {
                total += budget;
                continue;
            };
            match groups.iter_mut().find(|(order, name, _)| (*order, *name) == (step.order, group)) {
                Some((_, _, slowest)) => *slowest = (*slowest).max(budget),
                None => groups.push((step.order, group, budget)),
            }
        }
        total + groups.into_iter().map(|(_, _, slowest)| slowest).sum::<Duration>()
    }

    /// The next step, with the rest of its group.
    fn next_batch(&mut self) -> Vec<TeardownStep<S>> {
        let Some(first) = self.pending.first() else { return Vec::new() };
        let (order, group) = (first.order, first.group);
        if group.is_none() {
            return vec![self.pending.remove(0)];
        }
        self.pending.extract_if(.., |step| step.order == order && step.group == group).collect()
    }
}

/// A worker step in progress.
struct Working {
    label: &'static str,
    /// Hears whether the work finished without panicking; closed when its thread never started.
    ended: Receiver<bool>,
    deadline: Duration,
}

pub(crate) fn run<S: KernelHost>(host: &mut S, report: &mut dyn FnMut(TeardownEvent)) -> bool {
    if std::mem::replace(&mut host.kernel_mut().teardown.begun, true) {
        return false;
    }
    let clock = SystemClock::new();
    let mut abandoned: Vec<Receiver<bool>> = Vec::new();
    loop {
        let batch = host.kernel_mut().teardown.next_batch();
        if batch.is_empty() {
            return true;
        }
        if batch.iter().any(|step| step.after_abandoned) {
            let deadline = clock.monotonic() + ABANDONED_STEP_WAIT;
            for ended in abandoned.drain(..) {
                // Finished or not, the steps below go ahead.
                ended.recv_timeout(deadline.saturating_sub(clock.monotonic())).ok();
            }
        }
        let mut working = Vec::new();
        for step in batch {
            report(TeardownEvent::Started(step.label));
            match step.run {
                Run::Host(run) => {
                    let outcome = match catch_unwind(AssertUnwindSafe(|| run(host))) {
                        Ok(()) => TeardownOutcome::Done,
                        Err(_) => TeardownOutcome::Failed,
                    };
                    report(TeardownEvent::Finished(step.label, outcome));
                }
                Run::Worker(prepare) => match catch_unwind(AssertUnwindSafe(|| prepare(host))) {
                    Ok(Some(work)) => working.push(Working {
                        label: step.label,
                        ended: start(step.label, work),
                        deadline: clock.monotonic() + step.budget,
                    }),
                    Ok(None) => report(TeardownEvent::Finished(step.label, TeardownOutcome::Skipped)),
                    Err(_) => report(TeardownEvent::Finished(step.label, TeardownOutcome::Failed)),
                },
            }
        }
        for Working { label, ended, deadline } in working {
            let outcome = match ended.recv_timeout(deadline.saturating_sub(clock.monotonic())) {
                Ok(true) => TeardownOutcome::Done,
                Ok(false) | Err(RecvTimeoutError::Disconnected) => TeardownOutcome::Failed,
                Err(RecvTimeoutError::Timeout) => {
                    abandoned.push(ended);
                    TeardownOutcome::TimedOut
                }
            };
            report(TeardownEvent::Finished(label, outcome));
        }
    }
}

fn start(label: &'static str, work: TeardownWork) -> Receiver<bool> {
    let (tx, ended) = sync_channel(1);
    // When the thread cannot start, `tx` goes with its closure and the step counts as failed.
    drop(std::thread::Builder::new().name(format!("aiden-quit-{label}")).spawn(move || {
        let finished = catch_unwind(AssertUnwindSafe(work)).is_ok();
        // Nobody listens any more once the step ran out of time and nothing waits for it.
        tx.send(finished).ok();
    }));
    ended
}
