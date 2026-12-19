//! Off-main-thread `DESIGN.md` linter runner with bounded concurrency, load timeout,
//! lint deadline, environment scrubbing, and cancellation (`lint-client.ts`).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::design_md::linter::{
    DesignMdExportFormat, DesignMdExportResult, DesignMdLintResult, try_export_design_md, try_lint_design_md,
};
use crate::design_md::support::{AbortError, CancellationToken};

/// Per-lint execution deadline (2 seconds, counted after worker ready).
pub const DESIGN_MD_LINT_DEADLINE_MS: u64 = 2_000;
/// Worker startup/load timeout (10 seconds).
pub const DESIGN_MD_WORKER_LOAD_TIMEOUT_MS: u64 = 10_000;
/// Maximum workers running concurrently.
pub const DESIGN_MD_MAX_RUNNING: usize = 2;
/// Maximum requests waiting for a worker slot.
pub const DESIGN_MD_MAX_WAITING: usize = 16;

/// Environment variables scrubbed from worker environments so bundled debuggers never print file content.
pub const SCRUBBED_ENV: [&str; 3] = ["DEBUG", "LOG_STREAM", "LOG_TOKENS"];

/// Request sent to the `DESIGN.md` lint/export worker (`DesignMdWorkerRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignMdWorkerRequest {
    /// Lint `DESIGN.md` content.
    Lint {
        /// Raw document content.
        content: String,
    },
    /// Export `DESIGN.md` content in `format`.
    Export {
        /// Raw document content.
        content: String,
        /// Target export format.
        format: DesignMdExportFormat,
    },
}

/// Worker answer payload (`DesignMdLintResult | DesignMdExportResult`).
#[derive(Debug, Clone, PartialEq)]
pub enum DesignMdWorkerResponse {
    /// Lint result.
    Lint(DesignMdLintResult),
    /// Export result.
    Export(DesignMdExportResult),
}

/// Non-ok worker failure status (`LintFailureStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LintFailureStatus {
    /// Worker exceeded its execution deadline.
    #[serde(rename = "timed-out")]
    TimedOut,
    /// Worker threw/failed while linting or exporting.
    #[serde(rename = "lint-failed")]
    LintFailed,
    /// Worker failed to load or timed out loading.
    #[serde(rename = "linter-unavailable")]
    LinterUnavailable,
    /// Pool is saturated (2 running + 16 waiting).
    #[serde(rename = "busy")]
    Busy,
}

impl LintFailureStatus {
    /// Wire status string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TimedOut => "timed-out",
            Self::LintFailed => "lint-failed",
            Self::LinterUnavailable => "linter-unavailable",
            Self::Busy => "busy",
        }
    }
}

/// Optional failure cause (`cause?: "load-timeout"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LintFailureCause {
    /// Worker never became ready within `load_timeout_ms`.
    LoadTimeout,
}

/// Outcome returned by [`run_design_md_worker`] (`LintOutcome<T>`).
#[derive(Debug, Clone, PartialEq)]
pub enum LintOutcome<T> {
    /// Request succeeded.
    Ok(T),
    /// Request failed with a bounded status.
    Err {
        /// Failure status.
        status: LintFailureStatus,
        /// Optional cause (`LoadTimeout`).
        cause: Option<LintFailureCause>,
    },
}

/// Events a custom test/pluggable worker emits.
pub enum WorkerEvent {
    /// Worker finished loading and is ready to execute.
    Ready,
    /// Worker emitted stdout/stderr output.
    Output(String),
    /// Worker completed with a response or failure.
    Finished(Result<DesignMdWorkerResponse, LintFailureStatus>),
}

/// Pluggable worker backend (defaults to the pure-Rust off-thread linter in [`lint_design_md`]).
pub type WorkerBackend = Arc<
    dyn Fn(
            DesignMdWorkerRequest,
            HashMap<String, String>,
            tokio::sync::mpsc::UnboundedSender<WorkerEvent>,
            CancellationToken,
        ) -> Pin<Box<dyn Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

/// String callback used for worker output and logging hooks.
pub type WorkerStrCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Options for [`run_design_md_worker`].
#[derive(Clone, Default)]
pub struct RunDesignMdWorkerOptions {
    /// Execution deadline in milliseconds (defaults to [`DESIGN_MD_LINT_DEADLINE_MS`]).
    pub deadline_ms: Option<u64>,
    /// Worker load timeout in milliseconds (defaults to [`DESIGN_MD_WORKER_LOAD_TIMEOUT_MS`]).
    pub load_timeout_ms: Option<u64>,
    /// Optional cooperative cancellation signal.
    pub signal: Option<CancellationToken>,
    /// Optional environment snapshot passed to the worker (scrubbed of [`SCRUBBED_ENV`]).
    pub env: Option<HashMap<String, String>>,
    /// Optional `execArgv` override (for `with_tsx` parity).
    pub exec_argv: Option<Vec<String>>,
    /// Optional callback invoked when the worker reports ready.
    pub on_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Optional callback invoked on worker stdout/stderr output.
    pub on_output: Option<WorkerStrCallback>,
    /// Optional logger invoked at most once per run when the linter is unavailable.
    pub log: Option<WorkerStrCallback>,
    /// Optional custom worker backend (used by tests to simulate slow/failing workers).
    pub backend: Option<WorkerBackend>,
}

/// Scrub debug environment variables (`DEBUG`, `LOG_STREAM`, `LOG_TOKENS`).
pub fn scrubbed_env(source: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env = source.clone();
    for name in SCRUBBED_ENV {
        env.remove(name);
    }
    env
}

fn is_tsx_import(value: Option<&str>) -> bool {
    let Some(v) = value else { return false };
    if v == "tsx" {
        return true;
    }
    let normalized = v.replace('\\', "/");
    normalized.ends_with("/tsx/dist/loader.js")
        || normalized.ends_with("/tsx/dist/loader.mjs")
        || normalized.ends_with("/tsx/dist/esm/index.js")
        || normalized.ends_with("/tsx/dist/esm/index.mjs")
}

/// Append `--import tsx` only when no tsx preload is already present (`withTsx`).
pub fn with_tsx(exec_argv: &[String]) -> Vec<String> {
    let present = exec_argv.iter().enumerate().any(|(idx, arg)| {
        (arg == "--import" && is_tsx_import(exec_argv.get(idx + 1).map(String::as_str)))
            || arg.strip_prefix("--import=").is_some_and(|rest| is_tsx_import(Some(rest)))
    });
    let mut out = exec_argv.to_vec();
    if !present {
        out.push("--import".to_owned());
        out.push("tsx".to_owned());
    }
    out
}

struct PoolState {
    running: usize,
    next_waiter_id: u64,
    waiting: VecDeque<(u64, oneshot::Sender<PoolGuard>)>,
}

/// Bounded worker pool (2 running, 16 waiting; 19th request returns `busy`).
pub struct DesignMdWorkerPool {
    state: Arc<Mutex<PoolState>>,
    unavailable_logged: AtomicBool,
}

impl Default for DesignMdWorkerPool {
    fn default() -> Self {
        Self::new()
    }
}

struct WaiterCleanupGuard {
    state: Arc<Mutex<PoolState>>,
    waiter_id: u64,
    active: bool,
}

impl Drop for WaiterCleanupGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.waiting.retain(|(id, tx)| *id != self.waiter_id && !tx.is_closed());
        }
    }
}

impl DesignMdWorkerPool {
    /// Create a fresh worker pool.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(PoolState { running: 0, next_waiter_id: 1, waiting: VecDeque::new() })),
            unavailable_logged: AtomicBool::new(false),
        }
    }

    fn log_unavailable_once(&self, log: Option<&WorkerStrCallback>) {
        let Some(cb) = log else { return };
        if !self.unavailable_logged.swap(true, Ordering::SeqCst) {
            cb("The DESIGN.md linter couldn't load; DESIGN.md checks are unavailable this run.");
        }
    }

    async fn acquire(&self, signal: Option<&CancellationToken>) -> Result<Option<PoolGuard>, AbortError> {
        if signal.is_some_and(CancellationToken::is_aborted) {
            return Err(AbortError::new("The DESIGN.md check was cancelled."));
        }
        let (waiter_id, mut maybe_rx) = {
            let Ok(mut guard) = self.state.lock() else {
                return Ok(None);
            };
            guard.waiting.retain(|(_, tx)| !tx.is_closed());
            if guard.running < DESIGN_MD_MAX_RUNNING {
                guard.running += 1;
                return Ok(Some(PoolGuard { state: Arc::clone(&self.state), released: false }));
            }
            if guard.waiting.len() >= DESIGN_MD_MAX_WAITING {
                return Ok(None);
            }
            let id = guard.next_waiter_id;
            guard.next_waiter_id = guard.next_waiter_id.wrapping_add(1);
            let (tx, rx) = oneshot::channel();
            guard.waiting.push_back((id, tx));
            (id, rx)
        };

        let mut cleanup = WaiterCleanupGuard { state: Arc::clone(&self.state), waiter_id, active: true };

        let acquired = if let Some(sig) = signal {
            tokio::select! {
                biased;
                () = sig.cancelled() => {
                    // Close receiver and drop any PoolGuard already handed over so the slot is never leaked.
                    maybe_rx.close();
                    drop(maybe_rx.try_recv());
                    return Err(AbortError::new("The DESIGN.md check was cancelled."));
                }
                res = &mut maybe_rx => {
                    match res {
                        Ok(slot) => {
                            cleanup.active = false;
                            if sig.is_aborted() {
                                drop(slot);
                                return Err(AbortError::new("The DESIGN.md check was cancelled."));
                            }
                            Some(slot)
                        }
                        Err(_) => None,
                    }
                }
            }
        } else {
            match maybe_rx.await {
                Ok(slot) => {
                    cleanup.active = false;
                    Some(slot)
                }
                Err(_) => None,
            }
        };
        cleanup.active = false;
        Ok(acquired)
    }

    /// Execute one lint or export request on this pool.
    pub async fn run(
        &self,
        request: DesignMdWorkerRequest,
        options: RunDesignMdWorkerOptions,
    ) -> Result<LintOutcome<DesignMdWorkerResponse>, AbortError> {
        let Some(slot) = self.acquire(options.signal.as_ref()).await? else {
            return Ok(LintOutcome::Err { status: LintFailureStatus::Busy, cause: None });
        };
        if options.signal.as_ref().is_some_and(CancellationToken::is_aborted) {
            drop(slot);
            return Err(AbortError::new("The DESIGN.md check was cancelled."));
        }
        let outcome = execute_worker(request, &options, slot).await?;
        if let LintOutcome::Err { status: LintFailureStatus::LinterUnavailable, .. } = outcome {
            self.log_unavailable_once(options.log.as_ref());
        }
        Ok(outcome)
    }
}

struct PoolGuard {
    state: Arc<Mutex<PoolState>>,
    released: bool,
}

impl Drop for PoolGuard {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if let Ok(mut guard) = self.state.lock() {
            while let Some((_id, next)) = guard.waiting.pop_front() {
                let handoff = PoolGuard { state: Arc::clone(&self.state), released: false };
                match next.send(handoff) {
                    Ok(()) => {
                        // Transferred PoolGuard ownership into the waiter's channel; running stays unchanged.
                        return;
                    }
                    Err(mut returned) => {
                        // Avoid re-entering Drop while holding self.state lock.
                        returned.released = true;
                    }
                }
            }
            guard.running = guard.running.saturating_sub(1);
        }
    }
}

fn spawn_default_backend(
    request: DesignMdWorkerRequest,
    tx: tokio::sync::mpsc::UnboundedSender<WorkerEvent>,
    cancel: CancellationToken,
    slot: PoolGuard,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        drop(tx.send(WorkerEvent::Ready));
        let cancel_flag = Arc::new(AtomicBool::new(cancel.is_aborted()));
        let flag_for_bridge = Arc::clone(&cancel_flag);
        let cancel_for_bridge = cancel.clone();
        let bridge = tokio::spawn(async move {
            cancel_for_bridge.cancelled().await;
            flag_for_bridge.store(true, Ordering::SeqCst);
        });
        // Hold `slot` inside the blocking task so the 2-worker limit holds until blocking work actually finishes.
        let flag_for_work = Arc::clone(&cancel_flag);
        let handle = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            match request {
                DesignMdWorkerRequest::Lint { content } => {
                    try_lint_design_md(&content, Some(&flag_for_work)).map(DesignMdWorkerResponse::Lint)
                }
                DesignMdWorkerRequest::Export { content, format } => {
                    try_export_design_md(&content, format, Some(&flag_for_work)).map(DesignMdWorkerResponse::Export)
                }
            }
        });
        let result = handle.await;
        bridge.abort();
        match result {
            Ok(Ok(resp)) => {
                drop(tx.send(WorkerEvent::Finished(Ok(resp))));
            }
            Ok(Err(status)) => {
                drop(tx.send(WorkerEvent::Finished(Err(status))));
            }
            Err(_) => {
                drop(tx.send(WorkerEvent::Finished(Err(LintFailureStatus::LintFailed))));
            }
        }
    })
}

async fn execute_worker(
    request: DesignMdWorkerRequest,
    options: &RunDesignMdWorkerOptions,
    slot: PoolGuard,
) -> Result<LintOutcome<DesignMdWorkerResponse>, AbortError> {
    let env = scrubbed_env(&options.env.clone().unwrap_or_default());
    let load_timeout = Duration::from_millis(options.load_timeout_ms.unwrap_or(DESIGN_MD_WORKER_LOAD_TIMEOUT_MS));
    let deadline = Duration::from_millis(options.deadline_ms.unwrap_or(DESIGN_MD_LINT_DEADLINE_MS));

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let worker_cancel = CancellationToken::new();
    let is_custom_backend = options.backend.is_some();
    let worker_handle = match options.backend.clone() {
        Some(backend) => {
            let cancel_clone = worker_cancel.clone();
            tokio::spawn(async move {
                let _slot = slot;
                backend(request, env, tx, cancel_clone).await;
            })
        }
        None => spawn_default_backend(request, tx, worker_cancel.clone(), slot),
    };

    let cancel_and_stop = |cancel: &CancellationToken, handle: &tokio::task::JoinHandle<()>| {
        cancel.abort();
        if is_custom_backend {
            handle.abort();
        }
    };

    // Phase 1: wait for Ready within `load_timeout`.
    let load_sleep = tokio::time::sleep(load_timeout);
    tokio::pin!(load_sleep);
    loop {
        if options.signal.as_ref().is_some_and(CancellationToken::is_aborted) {
            cancel_and_stop(&worker_cancel, &worker_handle);
            return Err(AbortError::new("The DESIGN.md check was cancelled."));
        }
        tokio::select! {
            biased;
            () = async {
                match options.signal.as_ref() {
                    Some(sig) => sig.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                cancel_and_stop(&worker_cancel, &worker_handle);
                return Err(AbortError::new("The DESIGN.md check was cancelled."));
            }
            () = &mut load_sleep => {
                cancel_and_stop(&worker_cancel, &worker_handle);
                return Ok(LintOutcome::Err {
                    status: LintFailureStatus::LinterUnavailable,
                    cause: Some(LintFailureCause::LoadTimeout),
                });
            }
            event = rx.recv() => {
                match event {
                    Some(WorkerEvent::Ready) => {
                        if let Some(ref on_ready) = options.on_ready {
                            on_ready();
                        }
                        break;
                    }
                    Some(WorkerEvent::Output(text)) => {
                        if let Some(ref on_output) = options.on_output {
                            on_output(&text);
                        }
                    }
                    Some(WorkerEvent::Finished(Err(status))) => {
                        cancel_and_stop(&worker_cancel, &worker_handle);
                        return Ok(LintOutcome::Err { status, cause: None });
                    }
                    Some(WorkerEvent::Finished(Ok(_))) | None => {
                        cancel_and_stop(&worker_cancel, &worker_handle);
                        return Ok(LintOutcome::Err {
                            status: LintFailureStatus::LinterUnavailable,
                            cause: None,
                        });
                    }
                }
            }
        }
    }

    // Phase 2: wait for Finished within `deadline` (counted from Ready).
    let exec_sleep = tokio::time::sleep(deadline);
    tokio::pin!(exec_sleep);
    loop {
        if options.signal.as_ref().is_some_and(CancellationToken::is_aborted) {
            cancel_and_stop(&worker_cancel, &worker_handle);
            return Err(AbortError::new("The DESIGN.md check was cancelled."));
        }
        tokio::select! {
            biased;
            () = async {
                match options.signal.as_ref() {
                    Some(sig) => sig.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                cancel_and_stop(&worker_cancel, &worker_handle);
                return Err(AbortError::new("The DESIGN.md check was cancelled."));
            }
            () = &mut exec_sleep => {
                cancel_and_stop(&worker_cancel, &worker_handle);
                return Ok(LintOutcome::Err {
                    status: LintFailureStatus::TimedOut,
                    cause: None,
                });
            }
            event = rx.recv() => {
                match event {
                    Some(WorkerEvent::Output(text)) => {
                        if let Some(ref on_output) = options.on_output {
                            on_output(&text);
                        }
                    }
                    Some(WorkerEvent::Finished(Ok(resp))) => {
                        return Ok(LintOutcome::Ok(resp));
                    }
                    Some(WorkerEvent::Finished(Err(status))) => {
                        return Ok(LintOutcome::Err { status, cause: None });
                    }
                    Some(WorkerEvent::Ready) => {}
                    None => {
                        return Ok(LintOutcome::Err {
                            status: LintFailureStatus::LinterUnavailable,
                            cause: None,
                        });
                    }
                }
            }
        }
    }
}

static DEFAULT_POOL: LazyLock<DesignMdWorkerPool> = LazyLock::new(DesignMdWorkerPool::new);

/// Run a `DESIGN.md` lint or export request on the shared process-wide worker pool.
pub async fn run_design_md_worker(
    request: DesignMdWorkerRequest,
    options: RunDesignMdWorkerOptions,
) -> Result<LintOutcome<DesignMdWorkerResponse>, AbortError> {
    DEFAULT_POOL.run(request, options).await
}
