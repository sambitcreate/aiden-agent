//! Lazy loader and shutdown-drain tracker for the Design Canvas subsystem
//! (`main/services/design-canvas/lazy-main.ts`).

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

use tokio::sync::{Notify, OnceCell};

use crate::canvas_store::store::BoxFuture;

/// Portion of `SHUTDOWN_BUDGET_MS.designViews` (1 000 ms) spent waiting on in-flight loads and
/// operations before forcing the final flush.
pub const DESIGN_VIEWS_SHUTDOWN_DRAIN_BUDGET_MS: u64 = 600;

/// IPC channels whose handlers mutate `DesignCanvasViews` or adopt-ledger/canvas state and must be
/// tracked across shutdown.
pub const DESIGN_CANVAS_VIEW_MUTATING_CHANNELS: &[&str] = &[
    "designCanvas:view",
    "designCanvas:save",
    "designCanvas:placeArtifact",
    "designCanvas:placeAppRoute",
    "designCanvas:placeComponents",
    "designCanvas:placeStyles",
    "designCanvas:addAppView",
    "designCanvas:appPageVariant",
    "designCanvas:appPageTrash",
    "designCanvas:appAdopt",
    "designApp:scaffold",
];

/// Returns true if `channel` is a design-canvas view/canvas-mutating IPC channel.
pub fn is_design_canvas_view_mutating_channel(channel: &str) -> bool {
    DESIGN_CANVAS_VIEW_MUTATING_CHANNELS.contains(&channel)
}

/// Options for flushing design canvas views.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FlushViewsOptions {
    /// Optional deadline budget in milliseconds for draining in-flight mutations.
    pub drain_budget_ms: Option<u64>,
}

/// Trait implemented by any flushable design-canvas views target (`DesignCanvasViews` or spies).
pub trait DesignCanvasFlushableViews: Send + Sync {
    /// Flushes pending view writes to disk.
    fn flush(&self, options: FlushViewsOptions) -> BoxFuture<'_, Result<(), String>>;
}

/// Minimal loaded module surface needed by [`DesignCanvasLoader`].
pub trait DesignCanvasFlushableModule: Send + Sync {
    /// Returns the views service to flush during shutdown.
    fn design_canvas_views(&self) -> &dyn DesignCanvasFlushableViews;
}

/// Resolves `true` if `fut` completes within `ms`, or `false` once `ms` elapses.
pub async fn wait_within_ms<F, T>(fut: F, ms: u64) -> bool
where
    F: Future<Output = T>,
{
    if ms == 0 {
        return false;
    }
    tokio::time::timeout(Duration::from_millis(ms), fut).await.is_ok()
}

/// Optional peek into an external subsystem registry for flushable views.
pub type PeekRegisteredViewsFn = Arc<dyn Fn() -> Option<Arc<dyn DesignCanvasFlushableViews>> + Send + Sync>;

/// Dependencies for [`DesignCanvasLoader::new`].
pub struct DesignCanvasLoaderDeps<TModule: DesignCanvasFlushableModule + 'static> {
    /// Async loader invoked lazily on the first [`DesignCanvasLoader::run`].
    pub load_module: Arc<dyn Fn() -> BoxFuture<'static, Result<Arc<TModule>, String>> + Send + Sync>,
    /// Optional peek into an external subsystem registry (e.g., if loaded via lazy IPC).
    pub peek_registered: Option<PeekRegisteredViewsFn>,
    /// Error callback invoked when a post-shutdown self-flush fails.
    pub on_flush_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

/// An operation [`DesignCanvasLoader::flush_for_shutdown`] waits for; it ends when this is dropped.
pub struct ActiveOpGuard {
    active_ops: Arc<AtomicUsize>,
    done_notify: Arc<Notify>,
}

impl Drop for ActiveOpGuard {
    fn drop(&mut self) {
        self.active_ops.fetch_sub(1, Ordering::AcqRel);
        self.done_notify.notify_waiters();
    }
}

/// Shared lazy loader and shutdown-drain tracker for `design-canvas/main.js`.
pub struct DesignCanvasLoader<TModule: DesignCanvasFlushableModule + 'static> {
    load_module: Arc<dyn Fn() -> BoxFuture<'static, Result<Arc<TModule>, String>> + Send + Sync>,
    loaded: OnceCell<Arc<TModule>>,
    load_in_flight: AtomicBool,
    load_done: Arc<Notify>,
    peek_registered: Option<PeekRegisteredViewsFn>,
    on_flush_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
    active_ops: Arc<AtomicUsize>,
    ops_done: Arc<Notify>,
    shutting_down: AtomicBool,
}

impl<TModule: DesignCanvasFlushableModule + 'static> DesignCanvasLoader<TModule> {
    /// Creates a new lazy loader with shutdown-drain tracking.
    pub fn new(deps: DesignCanvasLoaderDeps<TModule>) -> Self {
        Self {
            load_module: deps.load_module,
            loaded: OnceCell::new(),
            load_in_flight: AtomicBool::new(false),
            load_done: Arc::new(Notify::new()),
            peek_registered: deps.peek_registered,
            on_flush_error: deps.on_flush_error,
            active_ops: Arc::new(AtomicUsize::new(0)),
            ops_done: Arc::new(Notify::new()),
            shutting_down: AtomicBool::new(false),
        }
    }

    /// True when the subsystem is loaded or has a tracked operation in flight.
    pub fn has_pending_or_loaded(&self) -> bool {
        self.active_ops.load(Ordering::Acquire) > 0
            || self.loaded.initialized()
            || self.peek_registered.as_ref().and_then(|f| f()).is_some()
    }

    /// Marks shutdown as begun and reports whether [`Self::flush_for_shutdown`] has work to settle.
    pub fn begin_shutdown(&self) -> bool {
        self.shutting_down.store(true, Ordering::Release);
        self.has_pending_or_loaded()
    }

    /// Loads the module lazily and tracks both load and `work` until settlement.
    pub async fn run<F, Fut, TResult>(&self, work: F) -> Result<TResult, String>
    where
        F: FnOnce(Arc<TModule>) -> Fut,
        Fut: Future<Output = Result<TResult, String>>,
    {
        let _guard = self.enter_op();
        let module = self.load().await?;
        let result = work(Arc::clone(&module)).await;
        self.self_flush_module(&*module).await;
        result
    }

    /// Tracks an already-loaded operation that may mutate design views.
    pub async fn track<F, Fut, TResult>(&self, work: F) -> Result<TResult, String>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<TResult, String>>,
    {
        let _guard = self.enter_op();
        let result = work().await;
        self.self_flush_peeked().await;
        result
    }

    /// Flushes already-pending views immediately, drains tracked operations within `drain_budget_ms`,
    /// then performs a final flush. Never triggers a module load if nothing ever touched the subsystem.
    pub async fn flush_for_shutdown(&self, options: FlushViewsOptions) -> Result<bool, String> {
        self.shutting_down.store(true, Ordering::Release);
        let budget_ms = options.drain_budget_ms.unwrap_or(DESIGN_VIEWS_SHUTDOWN_DRAIN_BUDGET_MS);
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + Duration::from_millis(budget_ms);
        let mut flushed = false;

        // Phase 1: flush already-loaded dirty views immediately so a hung op never holds them back.
        if self.flush_peeked(FlushViewsOptions { drain_budget_ms: Some(0) }).await? {
            flushed = true;
        }

        // Phase 2: drain active operations and any in-flight load within the budget.
        loop {
            if self.active_ops.load(Ordering::Acquire) > 0 {
                let remaining = remaining_ms(&clock, deadline);
                if remaining == 0 {
                    break;
                }
                let notified = self.ops_done.notified();
                if self.active_ops.load(Ordering::Acquire) == 0 {
                    continue;
                }
                if !wait_within_ms(notified, remaining).await {
                    break;
                }
                continue;
            }
            if self.load_in_flight.load(Ordering::Acquire) {
                let remaining = remaining_ms(&clock, deadline);
                if remaining == 0 {
                    break;
                }
                let notified = self.load_done.notified();
                if !self.load_in_flight.load(Ordering::Acquire) {
                    continue;
                }
                if !wait_within_ms(notified, remaining).await {
                    break;
                }
                if self.active_ops.load(Ordering::Acquire) == 0 {
                    break;
                }
                continue;
            }
            break;
        }

        // Phase 3: final flush with remaining budget.
        let final_budget = remaining_ms(&clock, deadline);
        if self.flush_peeked(FlushViewsOptions { drain_budget_ms: Some(final_budget) }).await? {
            return Ok(true);
        }
        Ok(flushed)
    }

    /// Tracks work that blocks its caller (`track(work)`): registered before this returns, so a quit
    /// that begins meanwhile waits for it. Dropping the guard ends it.
    pub fn track_blocking(&self) -> ActiveOpGuard {
        self.enter_op()
    }

    fn enter_op(&self) -> ActiveOpGuard {
        self.active_ops.fetch_add(1, Ordering::AcqRel);
        ActiveOpGuard { active_ops: Arc::clone(&self.active_ops), done_notify: Arc::clone(&self.ops_done) }
    }

    async fn load(&self) -> Result<Arc<TModule>, String> {
        self.loaded
            .get_or_try_init(|| async {
                self.load_in_flight.store(true, Ordering::Release);
                let result = (self.load_module)().await;
                self.load_in_flight.store(false, Ordering::Release);
                self.load_done.notify_waiters();
                result
            })
            .await
            .map(Arc::clone)
    }

    async fn flush_peeked(&self, options: FlushViewsOptions) -> Result<bool, String> {
        if let Some(ref peek) = self.peek_registered
            && let Some(views) = peek()
        {
            views.flush(options).await?;
            return Ok(true);
        }
        if let Some(module) = self.loaded.get() {
            module.design_canvas_views().flush(options).await?;
            return Ok(true);
        }
        Ok(false)
    }

    async fn self_flush_module(&self, module: &TModule) {
        if !self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        if let Err(err) = module.design_canvas_views().flush(FlushViewsOptions { drain_budget_ms: Some(0) }).await
            && let Some(ref on_err) = self.on_flush_error
        {
            on_err(err);
        }
    }

    async fn self_flush_peeked(&self) {
        if !self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        if let Err(err) = self.flush_peeked(FlushViewsOptions { drain_budget_ms: Some(0) }).await
            && let Some(ref on_err) = self.on_flush_error
        {
            on_err(err);
        }
    }
}

fn remaining_ms(clock: &SystemClock, deadline: Duration) -> u64 {
    let dur = deadline.saturating_sub(clock.monotonic());
    u64::try_from(dur.as_millis()).unwrap_or(u64::MAX)
}

/// Async IPC invoke handler signature wrapped by [`track_design_canvas_view_handlers`].
pub type TrackedIpcHandler =
    Arc<dyn Fn(Vec<aiden_json::Value>) -> BoxFuture<'static, Result<aiden_json::Value, String>> + Send + Sync>;

/// Wraps an IPC handler registrar so every channel in [`DESIGN_CANVAS_VIEW_MUTATING_CHANNELS`]
/// executes inside `loader.track(...)`, ensuring shutdown drains active view handlers before flushing.
pub fn track_design_canvas_view_handlers<TModule, F>(
    register: F,
    loader: Arc<DesignCanvasLoader<TModule>>,
) -> impl Fn(String, TrackedIpcHandler) + Send + Sync
where
    TModule: DesignCanvasFlushableModule + 'static,
    F: Fn(String, TrackedIpcHandler) + Send + Sync,
{
    let mutating: HashSet<&'static str> = DESIGN_CANVAS_VIEW_MUTATING_CHANNELS.iter().copied().collect();
    move |channel: String, handler: TrackedIpcHandler| {
        if mutating.contains(channel.as_str()) {
            let loader_clone = Arc::clone(&loader);
            let wrapped: TrackedIpcHandler = Arc::new(move |args| {
                let loader = Arc::clone(&loader_clone);
                let handler = Arc::clone(&handler);
                Box::pin(async move { loader.track(move || handler(args)).await })
            });
            register(channel, wrapped);
        } else {
            register(channel, handler);
        }
    }
}
