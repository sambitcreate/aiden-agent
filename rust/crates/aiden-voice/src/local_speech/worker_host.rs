//! Local speech worker process supervisor: single-worker lifecycle,
//! SenseVoice language-change replacement, stubborn-worker SIGKILL escalation,
//! and race-safe shutdown (`main/services/local-speech-worker-host.ts`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::local_speech::catalog::SpeechModelFamily;

/// Target model + language requested from the worker host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeechWorkerTarget {
    /// Model id.
    pub model_id: String,
    /// Model family.
    pub family: SpeechModelFamily,
    /// Optional language hint.
    pub language: Option<String>,
}

/// Currently held model + language key in a live worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedWorkerModel {
    /// Model id.
    pub model_id: String,
    /// Language key (non-`None` only for SenseVoice).
    pub language_key: Option<String>,
}

/// Language key tracked per worker. Only SenseVoice requires a fresh worker
/// when the language changes (its `setConfig` is a no-op).
#[must_use]
pub fn speech_language_key(family: SpeechModelFamily, language: Option<&str>) -> Option<String> {
    if family == SpeechModelFamily::SenseVoice { Some(language.unwrap_or("auto").to_string()) } else { None }
}

/// Whether preparing `request` requires killing the current worker and starting
/// a fresh one.
#[must_use]
pub fn needs_fresh_worker(loaded: Option<&LoadedWorkerModel>, request: &SpeechWorkerTarget) -> bool {
    let Some(held) = loaded else {
        return false;
    };
    if held.model_id != request.model_id {
        return true;
    }
    let next_key = speech_language_key(request.family, request.language.as_deref());
    held.language_key != next_key
}

/// Abstract worker handle supervised by [`LocalSpeechWorkerHost`].
pub trait SupervisedWorker: Send + Sync {
    /// Unique worker identifier (e.g. `"w1"`).
    fn id(&self) -> &str;
    /// OS process id, if available.
    fn pid(&self) -> Option<u32>;
    /// Send ordinary termination signal (`SIGTERM` / handle kill).
    fn kill(&self);
    /// Whether this worker has already exited.
    fn has_exited(&self) -> bool;
    /// Wait up to `timeout` for the worker to exit; returns `true` if exited.
    fn wait_exit(&self, timeout: Duration) -> bool;
}

/// Signal delivery callback (`(pid, signal_name)`).
pub type SignalPidFn = Arc<dyn Fn(u32, &str) -> Result<(), String> + Send + Sync>;

/// Factory spawning a new supervised worker.
pub type ForkWorkerFn = Arc<dyn Fn() -> Result<Arc<dyn SupervisedWorker>, String> + Send + Sync>;

/// Options for [`LocalSpeechWorkerHost::new`].
pub struct WorkerHostOptions {
    /// Spawns a new worker process.
    pub fork: ForkWorkerFn,
    /// Called whenever a worker holding a model is unloaded or dies.
    pub on_unloaded: Arc<dyn Fn() + Send + Sync>,
    /// Maximum time to wait for ordinary kill before escalating to `SIGKILL`.
    pub exit_wait: Duration,
    /// Sends a signal (`"SIGKILL"`) by pid.
    pub signal_pid: SignalPidFn,
}

struct ActiveWorker {
    worker: Arc<dyn SupervisedWorker>,
    held: Option<LoadedWorkerModel>,
}

struct HostInner {
    generation: u64,
    active: Option<ActiveWorker>,
    exiting: Option<Arc<dyn SupervisedWorker>>,
}

/// Supervises at most one local speech worker process at a time, guaranteeing
/// that an old worker has fully exited (escalating to `SIGKILL` if stubborn)
/// before any replacement forks.
pub struct LocalSpeechWorkerHost {
    fork: ForkWorkerFn,
    on_unloaded: Arc<dyn Fn() + Send + Sync>,
    exit_wait: Duration,
    signal_pid: SignalPidFn,
    inner: Mutex<HostInner>,
}

impl LocalSpeechWorkerHost {
    /// Create a new worker host.
    #[must_use]
    pub fn new(options: WorkerHostOptions) -> Self {
        Self {
            fork: options.fork,
            on_unloaded: options.on_unloaded,
            exit_wait: options.exit_wait,
            signal_pid: options.signal_pid,
            inner: Mutex::new(HostInner { generation: 0, active: None, exiting: None }),
        }
    }

    /// Current live worker, if any and not yet exited.
    #[must_use]
    pub fn current(&self) -> Option<Arc<dyn SupervisedWorker>> {
        let mut inner = self.inner.lock().ok()?;
        if let Some(active) = &inner.active
            && active.worker.has_exited()
        {
            inner.active = None;
            drop(inner);
            (self.on_unloaded)();
            return None;
        }
        inner.active.as_ref().map(|a| Arc::clone(&a.worker))
    }

    /// Model id currently held by the live worker, if any.
    #[must_use]
    pub fn held_model_id(&self) -> Option<String> {
        let inner = self.inner.lock().ok()?;
        inner.active.as_ref().and_then(|a| a.held.as_ref().map(|h| h.model_id.clone()))
    }

    /// Notify the host that the current worker crashed/exited on its own.
    pub fn notify_worker_exited(&self, worker_id: &str) {
        let unloaded = if let Ok(mut inner) = self.inner.lock() {
            if inner.active.as_ref().is_some_and(|a| a.worker.id() == worker_id) {
                inner.active = None;
                true
            } else {
                false
            }
        } else {
            false
        };
        if unloaded {
            (self.on_unloaded)();
        }
    }

    /// Wait for `worker` to exit after ordinary kill; escalate to `SIGKILL` (or a
    /// second handle `kill()` if no pid) if it does not exit within `exit_wait`.
    fn wait_and_escalate(&self, worker: &dyn SupervisedWorker) {
        if worker.has_exited() {
            return;
        }
        if worker.wait_exit(self.exit_wait) {
            return;
        }
        if let Some(pid) = worker.pid() {
            drop((self.signal_pid)(pid, "SIGKILL"));
        } else {
            worker.kill();
        }
        let _exited = worker.wait_exit(self.exit_wait.max(Duration::from_millis(200)));
    }

    fn drain_exiting(&self) {
        let exiting = self.inner.lock().ok().and_then(|mut inner| inner.exiting.take());
        if let Some(worker) = exiting {
            self.wait_and_escalate(worker.as_ref());
        }
    }

    /// Retire the current worker (if any) and wait until it has exited.
    pub fn retire(&self) {
        let taken = self.inner.lock().ok().and_then(|mut inner| {
            inner.generation += 1;
            inner.active.take()
        });
        if let Some(active) = taken {
            active.worker.kill();
            (self.on_unloaded)();
            self.wait_and_escalate(active.worker.as_ref());
        }
        self.drain_exiting();
    }

    /// Dispose the current worker without blocking; subsequent `acquire` /
    /// `prepare` calls will wait for its exit (or `SIGKILL` it) before forking.
    pub fn dispose_if_current(&self, worker: &Arc<dyn SupervisedWorker>) {
        let taken = self.inner.lock().ok().and_then(|mut inner| {
            if inner.active.as_ref().is_some_and(|a| a.worker.id() == worker.id()) {
                inner.generation += 1;
                let active = inner.active.take()?;
                inner.exiting = Some(Arc::clone(&active.worker));
                Some(active)
            } else {
                None
            }
        });
        if let Some(active) = taken {
            active.worker.kill();
            (self.on_unloaded)();
        }
    }

    /// Shut down the host immediately, invalidating any in-flight `acquire()`.
    pub fn shut_down(&self) {
        let taken = self.inner.lock().ok().and_then(|mut inner| {
            inner.generation += 1;
            let active = inner.active.take();
            if let Some(ref a) = active {
                inner.exiting = Some(Arc::clone(&a.worker));
            }
            active
        });
        if let Some(active) = taken {
            active.worker.kill();
            (self.on_unloaded)();
        }
    }

    /// Acquire a live worker (reusing the current one if alive, otherwise waiting
    /// for any exiting worker to finish and forking a new one).
    ///
    /// Fails with `"Worker launch replaced"` if `shut_down()` / `retire()` ran
    /// while waiting or forking; any orphaned worker is killed and tracked for exit.
    pub fn acquire(&self) -> Result<Arc<dyn SupervisedWorker>, String> {
        let start_gen = {
            let mut inner = self.inner.lock().map_err(|_| "worker host lock poisoned".to_string())?;
            if let Some(active) = &inner.active {
                if !active.worker.has_exited() {
                    return Ok(Arc::clone(&active.worker));
                }
                inner.active = None;
                drop(inner);
                (self.on_unloaded)();
                self.inner.lock().map_err(|_| "worker host lock poisoned".to_string())?.generation
            } else {
                inner.generation
            }
        };

        // Drain any exiting worker before checking generation and forking.
        self.drain_exiting();

        {
            let inner = self.inner.lock().map_err(|_| "worker host lock poisoned".to_string())?;
            if inner.generation != start_gen {
                return Err("Worker launch was replaced before fork.".to_string());
            }
        }

        let worker = (self.fork)()?;

        let mut inner = self.inner.lock().map_err(|_| "worker host lock poisoned".to_string())?;
        if inner.generation != start_gen {
            worker.kill();
            inner.exiting = Some(worker);
            return Err("Worker launch was replaced during fork.".to_string());
        }
        inner.active = Some(ActiveWorker { worker: Arc::clone(&worker), held: None });
        Ok(worker)
    }

    /// Prepare a worker for `target`. If the current worker holds a different
    /// model (or a different SenseVoice language), kills it and waits for its exit
    /// before forking a replacement. Marks `target` as held immediately so even a
    /// failed load will still retire the worker on the next model switch.
    pub fn prepare(&self, target: &SpeechWorkerTarget) -> Result<Arc<dyn SupervisedWorker>, String> {
        let should_retire = {
            let mut inner = self.inner.lock().map_err(|_| "worker host lock poisoned".to_string())?;
            if let Some(active) = &inner.active
                && active.worker.has_exited()
            {
                inner.active = None;
                drop(inner);
                (self.on_unloaded)();
                false
            } else {
                inner.active.as_ref().is_some_and(|a| needs_fresh_worker(a.held.as_ref(), target))
            }
        };
        if should_retire {
            self.retire();
        }
        let worker = self.acquire()?;
        if let Ok(mut inner) = self.inner.lock()
            && let Some(active) = &mut inner.active
            && active.worker.id() == worker.id()
        {
            active.held = Some(LoadedWorkerModel {
                model_id: target.model_id.clone(),
                language_key: speech_language_key(target.family, target.language.as_deref()),
            });
        }
        Ok(worker)
    }
}

/// Reusable condvar-backed exit latch for test fakes and real subprocess wrappers.
pub struct ExitLatch {
    exited: AtomicBool,
    lock: Mutex<()>,
    cv: Condvar,
    kill_count: AtomicU64,
}

impl ExitLatch {
    /// Create a new latch in the running state.
    #[must_use]
    pub fn new() -> Self {
        Self { exited: AtomicBool::new(false), lock: Mutex::new(()), cv: Condvar::new(), kill_count: AtomicU64::new(0) }
    }

    /// Record a kill invocation and return the new count.
    pub fn record_kill(&self) -> u64 {
        self.kill_count.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Total kill calls recorded.
    #[must_use]
    pub fn kills(&self) -> u64 {
        self.kill_count.load(Ordering::SeqCst)
    }

    /// Mark exited and wake all waiters. Returns `true` if this call transitioned
    /// from running to exited.
    pub fn mark_exited(&self) -> bool {
        if self.exited.swap(true, Ordering::SeqCst) {
            return false;
        }
        if let Ok(_g) = self.lock.lock() {
            self.cv.notify_all();
        }
        true
    }

    /// Whether already exited.
    #[must_use]
    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    /// Wait up to `timeout` for exit.
    #[must_use]
    pub fn wait_exit(&self, timeout: Duration) -> bool {
        if self.has_exited() {
            return true;
        }
        let Ok(guard) = self.lock.lock() else {
            return self.has_exited();
        };
        let _res = self.cv.wait_timeout_while(guard, timeout, |_| !self.has_exited());
        self.has_exited()
    }
}

impl Default for ExitLatch {
    fn default() -> Self {
        Self::new()
    }
}
