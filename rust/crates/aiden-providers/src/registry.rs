//! Provider registry pieces that do not need the Pi runtime bridge yet.
//!
//! [`CatalogHydration`] is `ProviderRegistry.ensureBuiltinCatalogs` (`provider-registry.ts`):
//! restore the durable dynamic catalogs (offline: `allowNetwork: false`) before any Pi snapshot
//! is exposed. Concurrent callers share one attempt; a failure still returns (the bundled
//! catalogs stay usable) but is not remembered, so the next caller retries.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// What one offline hydration reported (`refreshPiCatalogs` with `allowNetwork: false`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HydrationOutcome {
    /// The run was cancelled.
    pub aborted: bool,
    /// Per-provider failures, `(provider id, message)`.
    pub errors: Vec<(String, String)>,
}

impl HydrationOutcome {
    fn complete(&self) -> bool {
        !self.aborted && self.errors.is_empty()
    }
}

/// The hydration step. `Err` is an unexpected fault (a rejected promise in TS).
pub type Hydrate = Box<dyn Fn() -> Result<HydrationOutcome, String> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Running(u64),
    Done,
}

#[derive(Debug)]
struct State {
    phase: Phase,
    generation: u64,
    waiting: usize,
}

/// Single-flight, retry-on-failure catalog hydration.
pub struct CatalogHydration {
    hydrate: Hydrate,
    state: Mutex<State>,
    settled: Condvar,
}

impl std::fmt::Debug for CatalogHydration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CatalogHydration").finish_non_exhaustive()
    }
}

impl CatalogHydration {
    /// Hydrates with `hydrate`. Runs nothing until [`Self::ensure`].
    pub fn new(hydrate: Hydrate) -> Self {
        Self {
            hydrate,
            state: Mutex::new(State { phase: Phase::Idle, generation: 0, waiting: 0 }),
            settled: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `ensureBuiltinCatalogs`: join the attempt in flight, start one, or return at once after
    /// a completed one.
    pub fn ensure(&self) {
        let mut state = self.lock();
        match state.phase {
            Phase::Done => return,
            Phase::Running(generation) => {
                state.waiting += 1;
                while state.phase == Phase::Running(generation) {
                    state = self.settled.wait(state).unwrap_or_else(PoisonError::into_inner);
                }
                state.waiting -= 1;
                return;
            }
            Phase::Idle => {}
        }
        state.generation += 1;
        let generation = state.generation;
        state.phase = Phase::Running(generation);
        drop(state);
        let complete = matches!((self.hydrate)(), Ok(outcome) if outcome.complete());
        let mut state = self.lock();
        if state.phase == Phase::Running(generation) {
            state.phase = if complete { Phase::Done } else { Phase::Idle };
        }
        drop(state);
        self.settled.notify_all();
    }

    /// Callers currently waiting on the attempt in flight.
    pub fn waiting(&self) -> usize {
        self.lock().waiting
    }

    /// A completed hydration is remembered.
    pub fn is_hydrated(&self) -> bool {
        self.lock().phase == Phase::Done
    }
}
