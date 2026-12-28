//! Startup hydration and the launch + hourly pi.dev refresh loop
//! (`provider-registry.ts:500-516` wiring plus `renderer/lib/provider-catalog-revalidation.ts`).
//!
//! [`hydrate_pi_catalogs`] is the offline half of `ensureBuiltinCatalogs`: restore every
//! provider's durable catalog before any model snapshot is exposed. [`PiCatalogRefresher`] is the
//! one automatic network loop Aiden allows (AGENTS.md): at launch and every hour it asks which
//! pi.dev overlays are stale (>4 h, missing or unreadable) and refreshes only those, under the
//! 15 s abort `refreshBuiltinCatalogs` uses. Everything is injected (clock, interval, timeout,
//! credential store, provider stores), so tests never wait on real time.
//!
//! Wave 2 wiring: the desktop creates the registry with the pi.dev overlays, then calls
//! [`PiCatalogRefresher::start`] once at launch (after its window is up) and keeps the handle;
//! setup flows call [`PiCatalogRefresher::refresh_builtin_catalogs`] with the provider id.
//! Nothing here runs on construction or listing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::Clock;

use crate::pi_catalog_refresh::{
    CredentialStore, PiModelsRegistry, RefreshPiCatalogsOptions, RefreshPiCatalogsResult, hydrate_pi_catalogs,
    refresh_pi_catalogs, stale_catalog_provider_ids,
};
use crate::pi_models_store::ProviderStoreFactory;
use crate::pi_remote_catalog::{AuthContext, CancelToken, PiError};

/// The hourly tick (`renderer/lib/provider-catalog-revalidation.ts`: 1 h; the overlay's own cache
/// window is 4 h, so at most every fourth tick fetches).
pub const PI_CATALOG_REFRESH_TICK: Duration = Duration::from_secs(60 * 60);

/// The startup hydration result (`ensureBuiltinCatalogs`).
pub fn hydrate_at_startup(
    models: &PiModelsRegistry,
    credentials: Arc<dyn CredentialStore>,
    provider_models_store: ProviderStoreFactory,
    auth_context: Option<&AuthContext>,
) -> RefreshPiCatalogsResult {
    hydrate_pi_catalogs(models, credentials, provider_models_store, auth_context)
}

/// `refreshBuiltinCatalogs`' abort timeout.
pub const PI_CATALOG_REFRESH_TIMEOUT: Duration = Duration::from_secs(15);

/// The copy `refreshBuiltinCatalogs` reports when its timeout aborted the pass.
pub const PI_CATALOG_REFRESH_TIMED_OUT: &str = "Model refresh timed out.";

/// A listener for each finished pass (the renderer's `onProviders`).
pub type RefreshListener = Arc<dyn Fn(&RefreshPiCatalogsResult) + Send + Sync>;

/// Everything the refresher needs.
pub struct PiCatalogRefresherDeps {
    /// The provider collection (with the pi.dev overlays registered).
    pub models: PiModelsRegistry,
    /// Credential storage.
    pub credentials: Arc<dyn CredentialStore>,
    /// One store per provider.
    pub provider_models_store: ProviderStoreFactory,
    /// The auth context the collection was created with.
    pub auth_context: AuthContext,
    /// Wall clock for the recorded run time.
    pub clock: Arc<dyn Clock>,
    /// Tick length; defaults to [`PI_CATALOG_REFRESH_TICK`].
    pub interval: Option<Duration>,
    /// Per-pass abort timeout; defaults to [`PI_CATALOG_REFRESH_TIMEOUT`].
    pub timeout: Option<Duration>,
    /// Called after every pass (launch, tick or explicit) with its result.
    pub on_refreshed: Option<RefreshListener>,
}

struct RefresherState {
    deps: PiCatalogRefresherDeps,
    stopped: Mutex<bool>,
    wake: Condvar,
    last_run: Mutex<Option<i64>>,
    /// `catalogHydration`: hydration succeeded once (a failed attempt is forgotten and retried).
    hydrated: Mutex<bool>,
    /// The launch pass and hourly loop were spawned (one worker per refresher).
    started: AtomicBool,
}

/// The automatic pi.dev refresh (`refreshBuiltinCatalogs(undefined, false)` at launch and on the
/// hourly `startProviderCatalogRevalidation` tick): hydrate once, then refresh only the stale
/// pi.dev overlays. [`Self::refresh_builtin_catalogs`] is the same service for setup-scoped and
/// forced refreshes.
pub struct PiCatalogRefresher {
    state: Arc<RefresherState>,
}

impl std::fmt::Debug for PiCatalogRefresher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PiCatalogRefresher").field("last_run", &self.last_run_ms()).finish()
    }
}

impl PiCatalogRefresher {
    /// A refresher that does not run on its own (explicit [`Self::refresh_now`] calls only).
    pub fn new(deps: PiCatalogRefresherDeps) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(RefresherState {
                deps,
                stopped: Mutex::new(false),
                wake: Condvar::new(),
                last_run: Mutex::new(None),
                hydrated: Mutex::new(false),
                started: AtomicBool::new(false),
            }),
        })
    }

    /// Starts the launch pass and the hourly loop on a worker and returns at once. Each pass is
    /// stale-only (`force: false`), so a tick with every overlay fresh stays local.
    pub fn start(deps: PiCatalogRefresherDeps) -> Arc<Self> {
        let refresher = Self::new(deps);
        refresher.start_background();
        refresher
    }

    /// [`Self::start`]'s worker over an already-built refresher (the app wires its dependencies
    /// at construction and starts the loop from `App::start`). Idempotent.
    pub fn start_background(self: &Arc<Self>) -> Arc<Self> {
        if self.state.started.swap(true, Ordering::SeqCst) {
            return Arc::clone(self);
        }
        let worker = Arc::clone(self);
        std::thread::spawn(move || {
            worker.refresh_now(false);
            let interval = worker.state.deps.interval.unwrap_or(PI_CATALOG_REFRESH_TICK);
            loop {
                {
                    let stopped = worker.state.stopped.lock().unwrap_or_else(PoisonError::into_inner);
                    let (stopped, _) = worker
                        .state
                        .wake
                        .wait_timeout_while(stopped, interval, |stopped| !*stopped)
                        .unwrap_or_else(PoisonError::into_inner);
                    if *stopped {
                        return;
                    }
                }
                worker.refresh_now(false);
            }
        });
        Arc::clone(self)
    }

    /// `ensureBuiltinCatalogs`: restore durable catalogs offline before any pass. A result with
    /// errors or an abort is not remembered, so the next pass retries.
    pub fn ensure_builtin_catalogs(&self) -> RefreshPiCatalogsResult {
        let mut hydrated = self.state.hydrated.lock().unwrap_or_else(PoisonError::into_inner);
        if *hydrated {
            return RefreshPiCatalogsResult::default();
        }
        let deps = &self.state.deps;
        let result = hydrate_pi_catalogs(
            &deps.models,
            Arc::clone(&deps.credentials),
            Arc::clone(&deps.provider_models_store),
            Some(&deps.auth_context),
        );
        *hydrated = !result.aborted && result.errors.is_empty();
        result
    }

    /// `refreshBuiltinCatalogs(undefined, force)`: `force: false` refreshes only stale pi.dev
    /// overlays (the launch/hourly pass); `force: true` is Pi's full refresh of every provider.
    pub fn refresh_now(&self, force: bool) -> RefreshPiCatalogsResult {
        self.refresh_builtin_catalogs(None, force)
    }

    /// `refreshBuiltinCatalogs(providerIds, force)`: hydrate first, then refresh under the 15 s
    /// abort. A timed-out pass reports [`PI_CATALOG_REFRESH_TIMED_OUT`] for its first provider
    /// (or `provider catalogs`).
    pub fn refresh_builtin_catalogs(&self, provider_ids: Option<Vec<String>>, force: bool) -> RefreshPiCatalogsResult {
        self.refresh_builtin_catalogs_until(provider_ids, force, CancelToken::new())
    }

    /// [`Self::refresh_builtin_catalogs`], which also ends when `cancelled` aborts.
    pub fn refresh_builtin_catalogs_until(
        &self,
        provider_ids: Option<Vec<String>>,
        force: bool,
        cancelled: CancelToken,
    ) -> RefreshPiCatalogsResult {
        self.ensure_builtin_catalogs();
        let deps = &self.state.deps;
        let (controller, signal) = CancelToken::controller();
        let (cancel_timer, timer) = std::sync::mpsc::channel::<()>();
        let timeout = deps.timeout.unwrap_or(PI_CATALOG_REFRESH_TIMEOUT);
        std::thread::spawn(move || {
            if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = timer.recv_timeout(timeout) {
                controller.abort();
            }
        });
        let first = provider_ids.as_ref().and_then(|ids| ids.first().cloned());
        let provider_ids = match provider_ids {
            Some(ids) => Some(ids),
            None if force => None,
            None => Some(stale_catalog_provider_ids(&deps.models.providers(), &deps.provider_models_store)),
        };
        let mut options = RefreshPiCatalogsOptions::new(
            &deps.models,
            Arc::clone(&deps.credentials),
            Arc::clone(&deps.provider_models_store),
        );
        options.auth_context = Some(&deps.auth_context);
        options.provider_ids = provider_ids;
        options.force = force;
        options.signal = signal.with_link(cancelled);
        let mut result = refresh_pi_catalogs(options);
        drop(cancel_timer);
        if result.aborted {
            let key = first.unwrap_or_else(|| "provider catalogs".to_owned());
            result.errors.retain(|(id, _)| *id != key);
            result.errors.push((key, PiError::new(PI_CATALOG_REFRESH_TIMED_OUT)));
        }
        *self.state.last_run.lock().unwrap_or_else(PoisonError::into_inner) = Some(deps.clock.now_ms());
        if let Some(listener) = &deps.on_refreshed {
            listener(&result);
        }
        result
    }

    /// The last pass's wall time.
    pub fn last_run_ms(&self) -> Option<i64> {
        *self.state.last_run.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stops the loop after the pass in flight (the worker is detached).
    pub fn stop(&self) {
        *self.state.stopped.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.state.wake.notify_all();
    }
}
