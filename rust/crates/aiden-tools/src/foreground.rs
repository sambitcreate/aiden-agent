//! Ports `main/services/foreground-read-scope.ts` and `main/services/coding-tool-matcher.ts`.
//!
//! The TS foreground tools run every filesystem read through a bounded pool (four at a time) so a
//! cancelled call settles at once without releasing the slot its issued syscall still owns, and
//! each search runs its matcher in a worker that can be abandoned when the caller cancels or the
//! five-second deadline arrives. Rust has no worker threads for regex work, so the same contract
//! is kept with one ordinary thread per operation:
//!
//! - the caller (the tool) settles as soon as it is cancelled or its deadline passes,
//! - the operation keeps its admission slot, and every handle it opened, until it really ends,
//! - a failed cleanup cannot establish that a descriptor was released, so the slot stays reserved
//!   (quarantined) for the rest of the process,
//! - the search matcher has its own capacity of four and the same settle-early rule.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::Clock;

use crate::seam::ToolError;

/// `ForegroundReadOperations` default limit.
pub const FOREGROUND_LIMIT: usize = 4;
/// The refusal when the pool is full.
pub const FOREGROUND_BUSY: &str = "Filesystem operations are busy; try again shortly.";
/// `activeMatchers` limit in `coding-tool-matcher.ts`.
pub const SEARCH_LIMIT: usize = 4;
/// The refusal when four searches already run.
pub const SEARCH_BUSY: &str = "File searches are busy; try again shortly.";
/// `SEARCH_BUDGET_MS`: a search stops itself here and keeps what it found.
pub const SEARCH_BUDGET_MS: u64 = 4_500;
/// The warning a search that stopped itself carries.
pub const SEARCH_STOPPED: &str = "… [search stopped after 4500 ms]";
/// `SEARCH_DEADLINE_MS`: the backstop for a stalled filesystem call.
pub const SEARCH_DEADLINE_MS: u64 = 5_000;
/// The whole tool result when the backstop ends a call.
pub const SEARCH_ABANDONED: &str = "… [search stopped after 5000 ms]";
/// The message the pool aborts an operation with when its caller cancels it.
pub const FOREGROUND_CANCELLED: &str = "Filesystem operation cancelled.";

/// `ForegroundReadCleanupError`: a failed close cannot establish that the descriptor was released.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Filesystem cleanup failed; capacity remains reserved.")]
pub struct ForegroundReadCleanupError {
    /// What the close reported.
    pub cause: String,
}

impl ForegroundReadCleanupError {
    /// A close that failed with `cause`.
    pub fn new(cause: impl Into<String>) -> Self {
        Self { cause: cause.into() }
    }
}

/// `closeForegroundResource`: runs one resource's close, raising [`ForegroundReadCleanupError`].
pub fn close_foreground_resource(
    close: impl FnOnce() -> std::io::Result<()>,
) -> Result<(), ForegroundReadCleanupError> {
    close().map_err(|error| ForegroundReadCleanupError::new(error.to_string()))
}

/// Why one pool operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForegroundOperationError {
    /// Cleanup failed: the slot stays reserved.
    Cleanup(ForegroundReadCleanupError),
    /// An ordinary tool failure (the slot is released).
    Tool(ToolError),
}

impl From<ToolError> for ForegroundOperationError {
    fn from(error: ToolError) -> Self {
        Self::Tool(error)
    }
}

impl From<ForegroundReadCleanupError> for ForegroundOperationError {
    fn from(error: ForegroundReadCleanupError) -> Self {
        Self::Cleanup(error)
    }
}

impl ForegroundOperationError {
    /// The error the model sees.
    pub fn into_tool_error(self) -> ToolError {
        match self {
            Self::Cleanup(error) => ToolError::new(error.to_string()),
            Self::Tool(error) => error,
        }
    }
}

/// The handle an operation runs with: the child signal (`operationSignal`) and its deadline.
#[derive(Clone)]
pub struct ForegroundRun {
    signal: AbortSignal,
    clock: Arc<dyn Clock>,
    /// Absolute monotonic instant (`Clock::monotonic`).
    deadline: Option<Duration>,
}

impl ForegroundRun {
    /// `operationSignal`: aborted when the caller cancels or the deadline passes.
    pub fn signal(&self) -> &AbortSignal {
        &self.signal
    }

    /// Whether this operation was cancelled or ran out of time.
    pub fn aborted(&self) -> bool {
        self.signal.aborted() || self.deadline_reached()
    }

    /// The injected monotonic clock.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// `Date.now() >= deadline` on the injected monotonic clock.
    pub fn deadline_reached(&self) -> bool {
        self.deadline.is_some_and(|deadline| self.clock.monotonic() >= deadline)
    }

    /// `throwIfAborted(signal, message)`.
    pub fn check(&self, message: &str) -> Result<(), ToolError> {
        if self.aborted() { Err(ToolError { message: message.to_owned(), aborted: true }) } else { Ok(()) }
    }

    /// The operation's own deadline (a search budget shares it).
    pub fn deadline(&self) -> Option<Duration> {
        self.deadline
    }
}

/// How a detached operation settled for its caller.
enum Settled<T> {
    /// The operation finished.
    Done(Result<T, ForegroundOperationError>),
    /// The caller cancelled first.
    Cancelled,
    /// The deadline passed first.
    Deadline,
}

/// `ForegroundReadOperations`: bounded admission for foreground filesystem work.
#[derive(Clone)]
pub struct ForegroundReadOperations {
    limit: usize,
    active: Arc<AtomicUsize>,
    clock: Arc<dyn Clock>,
}

impl Default for ForegroundReadOperations {
    fn default() -> Self {
        Self::new(FOREGROUND_LIMIT)
    }
}

/// The process-wide pool the built-in tools use (`const foregroundReads = new ForegroundReadOperations()`).
pub fn foreground_reads() -> &'static ForegroundReadOperations {
    static POOL: OnceLock<ForegroundReadOperations> = OnceLock::new();
    POOL.get_or_init(ForegroundReadOperations::default)
}

impl ForegroundReadOperations {
    /// A pool of `limit` concurrent operations.
    pub fn new(limit: usize) -> Self {
        Self { limit, active: Arc::new(AtomicUsize::new(0)), clock: Arc::new(aiden_core::SystemClock::new()) }
    }

    /// A pool whose deadlines use `clock` (the tools pass the host clock).
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// `clock.monotonic() + after`.
    pub fn deadline_in(&self, after: Duration) -> Duration {
        self.clock.monotonic() + after
    }

    /// The limit.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Operations still holding a slot (a cancelled one keeps it until it settles).
    pub fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    /// `scope.run`: settle the caller on cancellation or the deadline, but keep the slot until the
    /// operation (and its open handles) really end. A cleanup failure keeps it forever.
    pub fn run<T, F, D>(
        &self,
        signal: Option<&AbortSignal>,
        deadline: Option<Duration>,
        operation: F,
        timeout_result: D,
    ) -> Result<T, ToolError>
    where
        T: Send + 'static,
        F: FnOnce(&ForegroundRun) -> Result<T, ForegroundOperationError> + Send + 'static,
        D: FnOnce() -> T + Send + 'static,
    {
        if signal.is_some_and(AbortSignal::aborted) {
            return Err(ToolError { message: FOREGROUND_CANCELLED.to_owned(), aborted: true });
        }
        // Check and take the slot in one step, so two callers racing for the last slot cannot
        // both be admitted.
        let limit = self.limit;
        if self.active.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n < limit).then_some(n + 1)).is_err() {
            return Err(ToolError::new(FOREGROUND_BUSY));
        }
        let slot = Slot { active: Arc::clone(&self.active), retained: false };
        match detach(
            signal,
            deadline.map(|after| self.clock.monotonic() + after),
            Arc::clone(&self.clock),
            operation,
            Some(slot),
        ) {
            Settled::Done(Ok(value)) => Ok(value),
            Settled::Done(Err(error)) => Err(error.into_tool_error()),
            Settled::Cancelled => Err(ToolError { message: FOREGROUND_CANCELLED.to_owned(), aborted: true }),
            Settled::Deadline => Ok(timeout_result()),
        }
    }
}

/// A slot-release guard: a cleanup failure leaves the count raised (quarantine).
struct Slot {
    active: Arc<AtomicUsize>,
    retained: bool,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if !self.retained {
            self.active.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Where a waiting caller is woken: a condvar the abort listener sets.
#[derive(Default)]
struct Gate {
    signalled: Mutex<bool>,
    condvar: Condvar,
}

/// Runs `operation` on its own thread and settles the caller early on cancellation or deadline.
fn detach<T, F>(
    signal: Option<&AbortSignal>,
    deadline: Option<Duration>,
    clock: Arc<dyn Clock>,
    operation: F,
    slot: Option<Slot>,
) -> Settled<T>
where
    T: Send + 'static,
    F: FnOnce(&ForegroundRun) -> Result<T, ForegroundOperationError> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let child = AbortSignal::new();
    let run = ForegroundRun { signal: child.clone(), clock: Arc::clone(&clock), deadline };
    let thread_run = run.clone();
    // Attached before the operation starts, so no cancellation falls between the two. The
    // operation's own signal is aborted from the listener itself, so a hook that cancels the
    // caller cannot leave the operation running past its next checkpoint.
    let gate = Arc::new(Gate::default());
    let wake = Arc::clone(&gate);
    let listener_signal = child.clone();
    let listener = signal.map(move |signal| {
        signal.add_listener(move || {
            listener_signal.abort();
            *wake.signalled.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            wake.condvar.notify_all();
        })
    });
    if signal.is_some_and(AbortSignal::aborted) {
        child.abort();
    }
    let detached = child.clone();
    let spawned = std::thread::Builder::new().name("aiden-foreground-read".to_owned()).spawn(move || {
        let mut slot = slot;
        let outcome = catch_unwind(AssertUnwindSafe(|| operation(&thread_run)));
        let result = match outcome {
            Ok(result) => result,
            Err(_) => Err(ForegroundOperationError::Tool(ToolError::new("The filesystem operation failed."))),
        };
        // A failed cleanup cannot establish that the descriptor was released: keep the slot.
        if let Some(slot) = slot.as_mut()
            && matches!(result, Err(ForegroundOperationError::Cleanup(_)))
        {
            slot.retained = true;
        }
        drop(slot);
        // The caller had already cancelled, so whatever the operation came to is not its result.
        tx.send((result, detached.aborted())).ok();
    });
    let forget_listener = || {
        if let (Some(signal), Some(listener)) = (signal, listener) {
            signal.remove_listener(listener);
        }
    };
    if spawned.is_err() {
        forget_listener();
        return Settled::Done(Err(ForegroundOperationError::Tool(ToolError::new(FOREGROUND_BUSY))));
    }

    if signal.is_none() && deadline.is_none() {
        return match rx.recv() {
            Ok((done, _)) => Settled::Done(done),
            Err(_) => Settled::Cancelled,
        };
    }
    let settled = loop {
        match rx.try_recv() {
            // The operation saw the deadline first and gave up: still a deadline, not a cancellation.
            Ok((Err(ForegroundOperationError::Tool(error)), _))
                if error.aborted && run.deadline_reached() && !signal.is_some_and(AbortSignal::aborted) =>
            {
                break Settled::Deadline;
            }
            Ok((_, true)) => break Settled::Cancelled,
            Ok((done, false)) => break Settled::Done(done),
            Err(TryRecvError::Disconnected) => break Settled::Cancelled,
            Err(TryRecvError::Empty) => {}
        }
        if signal.is_some_and(AbortSignal::aborted) {
            child.abort();
            break Settled::Cancelled;
        }
        let now = clock.monotonic();
        if deadline.is_some_and(|deadline| now >= deadline) {
            child.abort();
            break Settled::Deadline;
        }
        let wait = deadline
            .map(|deadline| deadline.saturating_sub(now))
            .map_or(Duration::from_millis(20), |left| left.min(Duration::from_millis(20)));
        let guard = gate.signalled.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _unused = gate.condvar.wait_timeout(guard, wait);
    };
    forget_listener();
    settled
}

/// Why one search did not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchFailure {
    /// Four searches already run.
    Busy,
    /// The deadline passed.
    Timeout,
    /// The search failed or was cancelled.
    Tool(ToolError),
}

/// `withCodingToolMatcher`: capacity and the deadline around one search's matcher worker.
#[derive(Clone)]
pub struct SearchSlots {
    capacity: usize,
    active: Arc<AtomicUsize>,
    clock: Arc<dyn Clock>,
}

impl Default for SearchSlots {
    fn default() -> Self {
        Self::new(SEARCH_LIMIT)
    }
}

/// The process-wide matcher capacity the built-in searches use (`activeMatchers`).
pub fn search_slots() -> &'static SearchSlots {
    static SLOTS: OnceLock<SearchSlots> = OnceLock::new();
    SLOTS.get_or_init(SearchSlots::default)
}

impl SearchSlots {
    /// A matcher capacity of `limit` (the process-wide one uses [`SEARCH_LIMIT`]; a host or a test
    /// may give its tools their own).
    pub fn new(limit: usize) -> Self {
        Self {
            capacity: limit,
            active: Arc::new(AtomicUsize::new(limit)),
            clock: Arc::new(aiden_core::SystemClock::new()),
        }
    }

    /// Matcher slots whose deadlines use `clock`.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// `clock.monotonic() + after`.
    pub fn deadline_in(&self, after: Duration) -> Duration {
        self.clock.monotonic() + after
    }

    /// The capacity.
    pub fn limit(&self) -> usize {
        self.capacity
    }

    /// Matchers still running (a cancelled one keeps its slot until its callback ends).
    pub fn active(&self) -> usize {
        self.capacity - self.in_use()
    }

    fn in_use(&self) -> usize {
        // Stored as `capacity - in use` so the release decrements back toward the capacity and a
        // fresh slot can never be taken past four running matchers.
        self.active.load(Ordering::SeqCst)
    }

    fn take(&self) -> bool {
        let mut current = self.in_use();
        loop {
            if current == 0 {
                return false;
            }
            match self.active.compare_exchange(current, current - 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return true,
                Err(observed) => current = observed,
            }
        }
    }

    fn give_back(&self) {
        self.active.fetch_add(1, Ordering::SeqCst);
    }

    /// Runs one search on its own matcher thread. On cancellation the caller settles at once; on
    /// the deadline it reports [`SearchFailure::Timeout`]; the slot is released when the search
    /// callback really ends.
    pub fn run<T, F>(
        &self,
        signal: Option<&AbortSignal>,
        deadline: Option<Duration>,
        run: F,
    ) -> Result<T, SearchFailure>
    where
        T: Send + 'static,
        F: FnOnce(&ForegroundRun) -> Result<T, ToolError> + Send + 'static,
    {
        if signal.is_some_and(AbortSignal::aborted) {
            return Err(SearchFailure::Tool(ToolError { message: "File search cancelled.".to_owned(), aborted: true }));
        }
        if !self.take() {
            return Err(SearchFailure::Busy);
        }
        let guard = SearchGuard { slots: self.clone() };
        let operation = move |foreground: &ForegroundRun| {
            let _guard = &guard;
            run(foreground).map_err(ForegroundOperationError::Tool)
        };
        match detach(signal, deadline, Arc::clone(&self.clock), operation, None) {
            Settled::Done(Ok(value)) => Ok(value),
            Settled::Done(Err(error)) => Err(SearchFailure::Tool(error.into_tool_error())),
            Settled::Cancelled => {
                Err(SearchFailure::Tool(ToolError { message: "File search cancelled.".to_owned(), aborted: true }))
            }
            Settled::Deadline => Err(SearchFailure::Timeout),
        }
    }
}

/// Releases one matcher slot when the search callback ends (even if it unwinds).
struct SearchGuard {
    slots: SearchSlots,
}

impl Drop for SearchGuard {
    fn drop(&mut self) {
        self.slots.give_back();
    }
}

/// `CodingToolMatchTimeout`: the matcher outlived its deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("File search matcher timed out.")]
pub struct CodingToolMatchTimeout;
