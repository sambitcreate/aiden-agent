//! Port of `renderer/lib/provider-catalog-revalidation.ts`: while the main window is open, ask
//! main every hour to revalidate the built-in providers' model lists (main refreshes only lists
//! older than its 4-hour window, from pi.dev; never models.dev). A slow refresh is never stacked,
//! a failed one is quiet, and stopping drops a late answer.

/// `PROVIDER_CATALOG_REVALIDATE_MS`.
pub const PROVIDER_CATALOG_REVALIDATE_MS: u64 = 60 * 60 * 1000;

/// The timer seam (`setInterval`/`clearInterval`).
pub trait IntervalScheduler {
    /// A handle for [`Self::clear_interval`].
    type Handle;
    /// Arrange for the owner to call [`CatalogRevalidation::tick`] every `ms`.
    fn set_interval(&mut self, ms: u64) -> Self::Handle;
    /// Stop the ticks.
    fn clear_interval(&mut self, handle: Self::Handle);
}

/// The running revalidation. The first refresh waits a full interval (launch already ran one).
#[derive(Debug)]
pub struct CatalogRevalidation<H> {
    handle: Option<H>,
    running: bool,
    stopped: bool,
}

impl<H> CatalogRevalidation<H> {
    /// `startProviderCatalogRevalidation` with the default hourly interval.
    pub fn start<S: IntervalScheduler<Handle = H>>(scheduler: &mut S) -> Self {
        Self::start_with_interval(scheduler, PROVIDER_CATALOG_REVALIDATE_MS)
    }

    /// Start with `interval_ms`.
    pub fn start_with_interval<S: IntervalScheduler<Handle = H>>(scheduler: &mut S, interval_ms: u64) -> Self {
        Self { handle: Some(scheduler.set_interval(interval_ms)), running: false, stopped: false }
    }

    /// A tick: `true` when the caller should start `refresh()` now.
    pub fn tick(&mut self) -> bool {
        if self.running || self.stopped {
            return false;
        }
        self.running = true;
        true
    }

    /// The refresh settled: the providers to hand on (`onProviders`), if any.
    pub fn complete<P, E>(&mut self, result: Result<P, E>) -> Option<P> {
        self.running = false;
        match result {
            Ok(providers) if !self.stopped => Some(providers),
            _ => None,
        }
    }

    /// The stop function.
    pub fn stop<S: IntervalScheduler<Handle = H>>(&mut self, scheduler: &mut S) {
        self.stopped = true;
        if let Some(handle) = self.handle.take() {
            scheduler.clear_interval(handle);
        }
    }
}
