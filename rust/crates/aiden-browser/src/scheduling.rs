//! The engine side of a tab's scheduling and of private browsing (`service.ts`):
//! `tab.backgroundThrottling = new BrowserBackgroundThrottling(view.webContents)` and
//! `privateSession = new BrowserPrivateSession(() => this.browserSession("incognito"))`.
//!
//! A tab the panel does not show is hidden from Chromium, as Electron hides a detached
//! `WebContentsView`; capture, automation and recording take leases that lift its throttling
//! while they run. Private tabs share one in-memory session that the last private close wipes.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

use crate::background_throttling::{BackgroundThrottlingTarget, BrowserBackgroundThrottling, ThrottlingAbortSignal};
use crate::engine::{BrowserEngine, PrivateSessionPart};
use crate::private_session::PrivateSessionHandle;
use crate::tools::{BrowserAbortRegistration, BrowserAbortSignal};

/// `view.webContents` as `BrowserBackgroundThrottling` sees it: the engine tab.
pub struct EngineThrottlingTarget {
    engine: Arc<dyn BrowserEngine>,
    tab_id: String,
    destroyed: Arc<AtomicBool>,
    /// The setting last written (`webContents.getBackgroundThrottling()`; tabs start throttled).
    enabled: AtomicBool,
}

impl EngineThrottlingTarget {
    pub(crate) fn new(engine: Arc<dyn BrowserEngine>, tab_id: &str) -> Self {
        Self { engine, tab_id: tab_id.to_owned(), destroyed: Arc::default(), enabled: AtomicBool::new(true) }
    }

    /// `webContents.getBackgroundThrottling()`.
    pub fn background_throttling(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    /// `webContents.close()`: later releases never reach the engine.
    pub(crate) fn destroy(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
    }
}

impl BackgroundThrottlingTarget for EngineThrottlingTarget {
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn set_background_throttling(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
        // A stopped or crashed engine has nothing left to throttle.
        drop(self.engine.set_tab_scheduling(&self.tab_id, None, Some(enabled)));
    }
}

/// One tab's lease manager.
pub type TabBackgroundThrottling = BrowserBackgroundThrottling<EngineThrottlingTarget>;

/// A held `tab.backgroundThrottling.acquire(signal)`: released by [`Self::release`], on drop, or
/// synchronously when the signal aborts.
#[must_use = "dropping the lease releases it"]
pub struct BrowserBackgroundLease {
    release: Option<Arc<dyn Fn() + Send + Sync>>,
    abort: Option<BrowserAbortRegistration>,
}

impl std::fmt::Debug for BrowserBackgroundLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserBackgroundLease").finish_non_exhaustive()
    }
}

impl BrowserBackgroundLease {
    pub(crate) fn acquire(throttling: &TabBackgroundThrottling, signal: Option<&BrowserAbortSignal>) -> Self {
        let Some(signal) = signal else {
            return Self { release: Some(throttling.acquire(None)), abort: None };
        };
        let abort = ThrottlingAbortSignal::new();
        if signal.is_aborted() {
            abort.abort();
        }
        let release = throttling.acquire(Some(&abort));
        let registration = signal.on_abort(move || abort.abort());
        // An abort before the registration told nobody.
        if signal.is_aborted() {
            release();
        }
        Self { release: Some(release), abort: Some(registration) }
    }

    /// The release callback (idempotent).
    pub fn release(&self) {
        if let Some(release) = &self.release {
            release();
        }
    }

    /// The release callback, to keep beyond this guard (a recording's owner). An abort of the
    /// signal still releases it.
    pub fn into_release(mut self) -> Arc<dyn Fn() + Send + Sync> {
        let release = self.release.take().unwrap_or_else(|| Arc::new(|| {}));
        let abort = std::sync::Mutex::new(self.abort.take());
        Arc::new(move || {
            drop(lock(&abort).take());
            release();
        })
    }
}

impl Drop for BrowserBackgroundLease {
    fn drop(&mut self) {
        self.release();
    }
}

/// `this.browserSession("incognito")`: the engine's in-memory private request context.
pub struct EnginePrivateSession {
    engine: Arc<dyn BrowserEngine>,
    profile_id: String,
}

impl EnginePrivateSession {
    pub(crate) fn new(engine: Arc<dyn BrowserEngine>, profile_id: &str) -> Self {
        Self { engine, profile_id: profile_id.to_owned() }
    }
}

#[async_trait::async_trait]
impl PrivateSessionHandle for EnginePrivateSession {
    async fn clear_storage_data(&self) -> Result<(), String> {
        self.engine.clear_private_session(&self.profile_id, PrivateSessionPart::Storage).map_err(|e| e.to_string())
    }

    async fn clear_cache(&self) -> Result<(), String> {
        self.engine.clear_private_session(&self.profile_id, PrivateSessionPart::Cache).map_err(|e| e.to_string())
    }

    async fn clear_auth_cache(&self) -> Result<(), String> {
        self.engine.clear_private_session(&self.profile_id, PrivateSessionPart::Auth).map_err(|e| e.to_string())
    }
}

/// The runtime private-session cleanups run on (`clear()` spawns; closing a tab is synchronous
/// and may run on a thread with no runtime). Built on the first private tab only.
pub(crate) struct PrivateRuntime(Option<tokio::runtime::Runtime>);

impl PrivateRuntime {
    pub(crate) fn new() -> Result<Self, String> {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("aiden-browser-private")
            .enable_all()
            .build()
            .map(|runtime| Self(Some(runtime)))
            .map_err(|e| format!("Private browsing could not start: {e}"))
    }

    pub(crate) fn enter(&self) -> Option<tokio::runtime::EnterGuard<'_>> {
        self.0.as_ref().map(tokio::runtime::Runtime::enter)
    }
}

impl Drop for PrivateRuntime {
    fn drop(&mut self) {
        // Dropping a runtime inside another runtime's task would panic; this never blocks.
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

struct ThreadWaker(std::thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Waits for `future` on this thread. The browser service is synchronous; the private session's
/// `open` only waits for a cleanup another runtime drives.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        std::thread::park();
    }
}

/// Poison-tolerant lock helper.
pub(crate) fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
