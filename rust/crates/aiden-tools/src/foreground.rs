//! Ports `main/services/foreground-read-scope.ts` and `main/services/coding-tool-matcher.ts`.
//!
//! The TS foreground tools run every filesystem read through a bounded pool (sixteen at a time, more
//! wait their turn) so a cancelled call settles at once without releasing the slot its issued
//! syscall still owns, and each search runs its matcher in a worker that can be abandoned when the
//! caller cancels or the five-second deadline arrives. Rust has no worker threads for regex work, so the same contract
//! is kept with one ordinary thread per operation:
//!
//! - the caller (the tool) settles as soon as it is cancelled or its deadline passes,
//! - the operation keeps its admission slot, and every handle it opened, until it really ends,
//! - an owner (a chat, a Bot, a helper) whose read is stuck gets no second one until it ends,
//! - a failed cleanup cannot establish that a descriptor was released, so the slot stays reserved
//!   (quarantined) for the rest of the process,
//! - the search matcher has its own capacity of four and the same settle-early rule.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::Clock;

use crate::seam::ToolError;

/// `DEFAULT_FOREGROUND_READ_LIMIT`.
pub const FOREGROUND_LIMIT: usize = 16;
/// `READ_FILE_TIMEOUT_MS`: how long one file or image read may take, waiting for a place included.
pub const READ_FILE_TIMEOUT: Duration = Duration::from_secs(60);
/// The refusal while an earlier read of the same owner is still stuck.
pub const FOREGROUND_STALLED: &str =
    "A previous file read for this owner is still stalled; wait for it to finish before retrying.";
/// The refusal when failed closes hold every place.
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

/// `ForegroundReadScopeOptions`: whose reads a tool set runs, and the seams a test sets.
#[derive(Clone, Default)]
pub struct ReadScope {
    /// `ownerKey`: `chat:<id>`, `bot:<id>`, `workspace:<id>`, `workspace-root:<path>` or `subagent:<run>`.
    pub owner: Option<String>,
    /// Test seam: the admission pool (defaults to the process-wide one).
    pub pool: Option<ForegroundReadOperations>,
    /// Test seam: a shorter limit than [`READ_FILE_TIMEOUT`].
    pub timeout: Option<Duration>,
    /// Test seam: runs where the read would open its file, so a test can hold it there.
    pub before_read: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ReadScope {
    /// The shared pool and the production limit for `owner`.
    pub fn owned_by(owner: impl Into<String>) -> Self {
        Self { owner: Some(owner.into()), ..Self::default() }
    }

    /// The pool these reads go through, under their owner.
    pub fn reads(&self) -> ForegroundReadOperations {
        self.pool.clone().unwrap_or_else(|| foreground_reads().clone()).for_owner(self.owner.as_deref())
    }

    /// Runs one file or image read (`what`), which ends with an error once its time is up.
    pub fn read<T, F>(&self, what: &str, signal: Option<&AbortSignal>, operation: F) -> Result<T, ToolError>
    where
        T: Send + 'static,
        F: FnOnce(&ForegroundRun) -> Result<T, ToolError> + Send + 'static,
    {
        let limit = self.timeout.unwrap_or(READ_FILE_TIMEOUT);
        let before_read = self.before_read.clone();
        self.reads().run(
            signal,
            Some(limit),
            move |run| {
                if let Some(hook) = before_read {
                    hook();
                }
                operation(run).map_err(Into::into)
            },
            || Err(read_timed_out(what, limit)),
        )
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

/// The error a `what` ("file", "image") read ends with when `limit` passes.
fn read_timed_out(what: &str, limit: Duration) -> ToolError {
    let seconds = (limit.as_millis() + 500) / 1_000;
    ToolError::new(format!("Timed out reading {what} after {seconds} seconds; the file did not open in time."))
}

/// `ForegroundReadOperations`: bounded admission for foreground filesystem work. Clones share the
/// pool.
#[derive(Clone)]
pub struct ForegroundReadOperations {
    limit: usize,
    state: Arc<Mutex<PoolState>>,
    /// `ownerKey`: whose reads this handle runs. An owner with a stuck read gets no further one.
    owner: Option<Arc<str>>,
    clock: Arc<dyn Clock>,
}

/// The pool's books, changed only under its lock.
#[derive(Default)]
struct PoolState {
    /// Places taken: running operations and the failed closes.
    active: usize,
    /// Places held for good by a failed close.
    quarantined: usize,
    /// Calls waiting for a place, first in, first out.
    waiters: VecDeque<Arc<Waiter>>,
    /// Stuck operations per owner.
    stalled: HashMap<Arc<str>, usize>,
}

/// What a waiting call was told.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Admission {
    /// A place was taken for it.
    Admitted,
    /// Its owner has a stuck read by now.
    Stalled,
    /// Failed closes hold every place.
    Busy,
}

/// One call waiting for a place.
struct Waiter {
    owner: Option<Arc<str>>,
    /// Set once, under the pool's lock.
    answer: Mutex<Option<Admission>>,
    gate: Arc<Gate>,
}

impl Waiter {
    fn settle(&self, answer: Admission) {
        *lock(&self.answer) = Some(answer);
        self.gate.open();
    }
}

impl PoolState {
    fn is_stalled(&self, owner: Option<&Arc<str>>) -> bool {
        owner.is_some_and(|owner| self.stalled.contains_key(owner))
    }

    /// `drain`: hands free places to the calls that waited longest.
    fn drain(&mut self, limit: usize) {
        while self.active < limit
            && let Some(next) = self.waiters.pop_front()
        {
            if self.is_stalled(next.owner.as_ref()) {
                next.settle(Admission::Stalled);
            } else {
                self.active += 1;
                next.settle(Admission::Admitted);
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Default for ForegroundReadOperations {
    fn default() -> Self {
        Self::new(FOREGROUND_LIMIT)
    }
}

/// The process-wide pool the built-in tools use (`sharedForegroundReads`).
pub fn foreground_reads() -> &'static ForegroundReadOperations {
    static POOL: OnceLock<ForegroundReadOperations> = OnceLock::new();
    POOL.get_or_init(ForegroundReadOperations::default)
}

impl ForegroundReadOperations {
    /// A pool of `limit` concurrent operations.
    pub fn new(limit: usize) -> Self {
        Self { limit, state: Arc::default(), owner: None, clock: Arc::new(aiden_core::SystemClock::new()) }
    }

    /// The same pool for one owner (`chat:<id>`, `bot:<id>`, `workspace:<id>`, `subagent:<run>`).
    /// Blank keys name no owner.
    pub fn for_owner(mut self, owner: Option<&str>) -> Self {
        self.owner = owner.map(str::trim).filter(|owner| !owner.is_empty()).map(Arc::from);
        self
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
        lock(&self.state).active
    }

    /// Calls waiting for a place.
    pub fn waiting(&self) -> usize {
        lock(&self.state).waiters.len()
    }

    /// `scope.run`: settle the caller on cancellation or the deadline, but keep the slot until the
    /// operation (and its open handles) really end. A cleanup failure keeps it forever. When every
    /// place is taken the call waits its turn; the deadline and the cancellation run meanwhile.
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
        D: FnOnce() -> Result<T, ToolError>,
    {
        let cancelled = || ToolError { message: FOREGROUND_CANCELLED.to_owned(), aborted: true };
        if signal.is_some_and(AbortSignal::aborted) {
            return Err(cancelled());
        }
        let deadline = deadline.map(|after| self.clock.monotonic() + after);
        let slot = match self.admit(signal, deadline) {
            Admitted::Place(slot) => slot,
            Admitted::Refused(message) => return Err(ToolError::new(message)),
            Admitted::Cancelled => return Err(cancelled()),
            Admitted::Deadline => return timeout_result(),
        };
        let running = Arc::clone(&slot.0);
        let settled = detach(signal, deadline, Arc::clone(&self.clock), operation, Some(slot));
        match settled {
            Settled::Done(Ok(value)) => Ok(value),
            Settled::Done(Err(error)) => Err(error.into_tool_error()),
            Settled::Cancelled => {
                running.fence();
                Err(cancelled())
            }
            Settled::Deadline => {
                running.fence();
                timeout_result()
            }
        }
    }

    /// Takes a place, waiting for one when the pool is full.
    fn admit(&self, signal: Option<&AbortSignal>, deadline: Option<Duration>) -> Admitted {
        let gate = Arc::new(Gate::default());
        let waiter = {
            let mut state = lock(&self.state);
            if state.is_stalled(self.owner.as_ref()) {
                return Admitted::Refused(FOREGROUND_STALLED);
            }
            if state.quarantined >= self.limit {
                return Admitted::Refused(FOREGROUND_BUSY);
            }
            if state.active < self.limit {
                state.active += 1;
                return Admitted::Place(self.slot());
            }
            let waiter =
                Arc::new(Waiter { owner: self.owner.clone(), answer: Mutex::new(None), gate: Arc::clone(&gate) });
            state.waiters.push_back(Arc::clone(&waiter));
            waiter
        };
        let wake = Arc::clone(&gate);
        let listener = signal.map(move |signal| signal.add_listener(move || wake.open()));
        let answer = loop {
            if let Some(answer) = *lock(&waiter.answer) {
                break Some(answer);
            }
            if signal.is_some_and(AbortSignal::aborted)
                || deadline.is_some_and(|deadline| self.clock.monotonic() >= deadline)
            {
                break None;
            }
            gate.wait(Duration::from_millis(20));
        };
        if let (Some(signal), Some(listener)) = (signal, listener) {
            signal.remove_listener(listener);
        }
        let answer = answer.or_else(|| {
            // Leaves the queue, unless a place was handed over in the meantime.
            let mut state = lock(&self.state);
            state.waiters.retain(|other| !Arc::ptr_eq(other, &waiter));
            *lock(&waiter.answer)
        });
        match answer {
            Some(Admission::Admitted) => {
                let slot = self.slot();
                // Handed over just as the person pressed Stop: nothing starts, the next one goes.
                if signal.is_some_and(AbortSignal::aborted) { Admitted::Cancelled } else { Admitted::Place(slot) }
            }
            Some(Admission::Stalled) => Admitted::Refused(FOREGROUND_STALLED),
            Some(Admission::Busy) => Admitted::Refused(FOREGROUND_BUSY),
            None if signal.is_some_and(AbortSignal::aborted) => Admitted::Cancelled,
            None => Admitted::Deadline,
        }
    }

    /// The guard of a place that was just taken.
    fn slot(&self) -> Slot {
        Slot(Arc::new(Running {
            state: Arc::clone(&self.state),
            limit: self.limit,
            owner: self.owner.clone(),
            progress: Mutex::new(Progress::default()),
        }))
    }
}

/// How [`ForegroundReadOperations::admit`] ended.
enum Admitted {
    Place(Slot),
    Refused(&'static str),
    Cancelled,
    Deadline,
}

/// One admitted operation. `progress` is only touched while the pool's lock is held.
struct Running {
    state: Arc<Mutex<PoolState>>,
    limit: usize,
    owner: Option<Arc<str>>,
    progress: Mutex<Progress>,
}

#[derive(Default)]
struct Progress {
    done: bool,
    fenced: bool,
}

impl Running {
    /// `markStalled`: the caller left while the operation still runs, so its owner waits for it.
    fn fence(&self) {
        let mut state = lock(&self.state);
        self.fence_in(&mut state, &mut lock(&self.progress));
    }

    fn fence_in(&self, state: &mut PoolState, progress: &mut Progress) {
        if let Some(owner) = &self.owner
            && !progress.done
            && !progress.fenced
        {
            progress.fenced = true;
            *state.stalled.entry(Arc::clone(owner)).or_default() += 1;
        }
    }

    /// The operation ended. A failed cleanup keeps the place and the owner's fence.
    fn finish(&self, cleanup_failed: bool) {
        let mut state = lock(&self.state);
        let mut progress = lock(&self.progress);
        if progress.done {
            return;
        }
        if cleanup_failed {
            self.fence_in(&mut state, &mut progress);
            progress.done = true;
            state.quarantined += 1;
            if state.quarantined >= self.limit {
                for waiter in state.waiters.drain(..) {
                    waiter.settle(Admission::Busy);
                }
            }
            return;
        }
        progress.done = true;
        state.active -= 1;
        if progress.fenced
            && let Some(owner) = &self.owner
            && let Some(count) = state.stalled.get_mut(owner)
        {
            *count -= 1;
            if *count == 0 {
                state.stalled.remove(owner);
            }
        }
        state.drain(self.limit);
    }
}

/// Gives the place back when the operation's thread is through with it, even if it never started.
struct Slot(Arc<Running>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.finish(false);
    }
}

/// Where a waiting caller is woken: a condvar the abort listener sets.
#[derive(Default)]
pub(crate) struct Gate {
    signalled: Mutex<bool>,
    condvar: Condvar,
}

impl Gate {
    pub(crate) fn open(&self) {
        *lock(&self.signalled) = true;
        self.condvar.notify_all();
    }

    pub(crate) fn is_open(&self) -> bool {
        *lock(&self.signalled)
    }

    /// Wakes whoever waits without opening the gate.
    pub(crate) fn notify(&self) {
        self.condvar.notify_all();
    }

    /// Sleeps until the gate was opened, at most `limit`.
    pub(crate) fn wait(&self, limit: Duration) {
        let guard = lock(&self.signalled);
        if !*guard {
            let _unused = self.condvar.wait_timeout(guard, limit);
        }
    }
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
            wake.open();
        })
    });
    if signal.is_some_and(AbortSignal::aborted) {
        child.abort();
    }
    let detached = child.clone();
    let ended = Arc::clone(&gate);
    let spawned = std::thread::Builder::new().name("aiden-foreground-read".to_owned()).spawn(move || {
        let outcome = catch_unwind(AssertUnwindSafe(|| operation(&thread_run)));
        let result = match outcome {
            Ok(result) => result,
            Err(_) => Err(ForegroundOperationError::Tool(ToolError::new("The filesystem operation failed."))),
        };
        // A failed cleanup cannot establish that the descriptor was released: keep the slot.
        if let Some(slot) = &slot
            && matches!(result, Err(ForegroundOperationError::Cleanup(_)))
        {
            slot.0.finish(true);
        }
        drop(slot);
        // The caller had already cancelled, so whatever the operation came to is not its result.
        tx.send((result, detached.aborted())).ok();
        ended.open();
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
        gate.wait(wait);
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
