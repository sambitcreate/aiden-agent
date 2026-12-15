//! Synchronous task seam for the Bot plans service.
//!
//! `plans.ts` is asynchronous: one keyed serial per Bot, promises that settle later, and
//! awaited authority fences. This crate has no async runtime, so the same behaviour is modelled
//! with one worker thread per Bot (the serial), blocking port closures, and [`Task`] handles that
//! join the work. A task handle must never be waited on from inside a port callback that the same
//! Bot worker is running: that would deadlock exactly as awaiting the same Bot's serial would.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// A Bot plans failure with the user-facing TS message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct PlanError {
    /// The message.
    pub message: String,
}

impl From<std::io::Error> for PlanError {
    fn from(error: std::io::Error) -> Self {
        Self::new(error.to_string())
    }
}

impl From<aiden_fs::StoreError> for PlanError {
    fn from(error: aiden_fs::StoreError) -> Self {
        Self::new(error.to_string())
    }
}

impl PlanError {
    /// A plain failure.
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }

    /// `BotAccessRequestStaleError`.
    pub fn stale() -> Self {
        Self::new("This Bot's plan authorization changed. Propose a new plan.")
    }
}

/// Lock a mutex, recovering from a poisoned guard (a panicking job must not wedge the service).
pub(crate) fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Wait on a condition variable, recovering from a poisoned guard.
pub(crate) fn wait_condvar<'a, T>(condvar: &Condvar, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    condvar.wait(guard).unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A cloneable abort signal with synchronous listeners (`AbortSignal`).
#[derive(Clone, Default)]
pub struct PlanSignal {
    inner: Arc<PlanSignalInner>,
}

#[derive(Default)]
struct PlanSignalInner {
    aborted: AtomicBool,
    listeners: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

impl std::fmt::Debug for PlanSignal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("PlanSignal").field("aborted", &self.aborted()).finish_non_exhaustive()
    }
}

impl PlanSignal {
    /// A live signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the signal is aborted.
    pub fn aborted(&self) -> bool {
        self.inner.aborted.load(Ordering::SeqCst)
    }

    /// Abort the signal. Listeners run synchronously; later registrations never run.
    pub fn abort(&self) {
        if self.inner.aborted.swap(true, Ordering::SeqCst) {
            return;
        }
        let listeners: Vec<Box<dyn FnOnce() + Send>> = {
            let mut guard = lock_or_recover(&self.inner.listeners);
            std::mem::take(&mut *guard)
        };
        for listener in listeners {
            listener();
        }
    }

    /// Run `listener` on abort, unless the signal is already aborted.
    pub fn add_abort_listener(&self, listener: impl FnOnce() + Send + 'static) {
        if self.aborted() {
            return;
        }
        let mut listeners = lock_or_recover(&self.inner.listeners);
        if self.aborted() {
            return;
        }
        listeners.push(Box::new(listener));
    }
}

/// The handle for one queued operation; `wait` blocks until the Bot worker answers.
pub struct Task<T> {
    receiver: Receiver<Result<T, PlanError>>,
}

impl<T> Task<T> {
    /// Build a task from its result channel.
    pub(crate) fn from_receiver(receiver: Receiver<Result<T, PlanError>>) -> Self {
        Self { receiver }
    }

    /// Wait for the result.
    pub fn wait(self) -> Result<T, PlanError> {
        match self.receiver.recv() {
            Ok(result) => result,
            Err(RecvError) => Err(PlanError::new("The Bot plan operation did not finish.")),
        }
    }
}

type Job = Box<dyn FnOnce() + Send + 'static>;

struct JobQueue {
    jobs: VecDeque<Job>,
    stopping: bool,
}

/// One Bot's serial: jobs run one at a time, in enqueue order, on its own thread.
pub(crate) struct BotWorker {
    queue: Mutex<JobQueue>,
    ready: Condvar,
}

impl BotWorker {
    /// Start an idle worker thread.
    pub(crate) fn spawn(name: String) -> Arc<Self> {
        let worker = Arc::new(Self {
            queue: Mutex::new(JobQueue { jobs: VecDeque::new(), stopping: false }),
            ready: Condvar::new(),
        });
        let thread_worker = Arc::clone(&worker);
        std::thread::Builder::new().name(name).spawn(move || thread_worker.run()).ok();
        worker
    }

    fn run(&self) {
        loop {
            let job = {
                let mut queue = lock_or_recover(&self.queue);
                loop {
                    if let Some(job) = queue.jobs.pop_front() {
                        break Some(job);
                    }
                    if queue.stopping {
                        break None;
                    }
                    queue = wait_condvar(&self.ready, queue);
                }
            };
            match job {
                Some(job) => job(),
                None => return,
            }
        }
    }

    /// Append a job and wake the worker.
    pub(crate) fn push(&self, job: Job) {
        {
            let mut queue = lock_or_recover(&self.queue);
            queue.jobs.push_back(job);
        }
        self.ready.notify_one();
    }

    /// Ask the worker to exit after its current job.
    pub(crate) fn stop(&self) {
        {
            let mut queue = lock_or_recover(&self.queue);
            queue.stopping = true;
        }
        self.ready.notify_all();
    }
}

/// A task's result.
pub(crate) type TaskResult<T> = Result<T, PlanError>;

/// Build a channel for a task result.
pub(crate) fn result_channel<T>() -> (Sender<TaskResult<T>>, Receiver<TaskResult<T>>) {
    channel()
}
