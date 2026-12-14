//! Serialized Computer Use beta-gate settings coordinator
//! (`main/services/computer-use/settings-core.ts`).

use std::sync::{Arc, Mutex};

use aiden_analytics::report::report_analytics_event;
use aiden_json::Object;
use async_trait::async_trait;
use tokio::sync::Notify;

/// Current-document predicate (`isCurrent: () => boolean`).
pub type IsCurrent = Arc<dyn Fn() -> bool + Send + Sync>;

/// Dependencies for [`ComputerUseSettingsCoordinator`].
#[async_trait]
pub trait ComputerUseSettingsDependencies: Send + Sync {
    /// Reads the currently persisted enabled boolean.
    async fn read_persisted(&self) -> Result<bool, String>;
    /// Persists the enabled boolean.
    async fn persist(&self, enabled: bool, is_current: IsCurrent) -> Result<(), String>;
    /// Synchronously updates the in-memory runtime enabled gate.
    fn set_runtime_enabled(&self, enabled: bool);
    /// Synchronously cancels active Computer Use generations.
    fn cancel_computer_use_generations(&self);
}

/// One admitted transaction's completion. Any number of later transactions can wait on it, the
/// way every `.then` on the TS `tail` promise does.
#[derive(Default)]
struct Completion {
    done: Mutex<bool>,
    notify: Notify,
}

impl Completion {
    fn finished() -> Arc<Self> {
        Arc::new(Self { done: Mutex::new(true), notify: Notify::new() })
    }

    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            if *self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                return;
            }
            notified.await;
        }
    }

    fn complete(&self) {
        *self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.notify.notify_waiters();
    }
}

/// Settles a transaction's [`Completion`] when its future finishes or is dropped, so a cancelled
/// caller cannot stall the queue behind it.
struct Settle(Arc<Completion>);

impl Drop for Settle {
    fn drop(&mut self) {
        self.0.complete();
    }
}

/// The single drain started by the first `shutdown()` (the TS `shutdownPromise`).
#[derive(Default)]
struct ShutdownSlot {
    completion: Arc<Completion>,
    result: Mutex<Option<Result<(), String>>>,
}

impl ShutdownSlot {
    async fn result(&self) -> Result<(), String> {
        self.completion.wait().await;
        self.result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| Err("Computer Use settings shutdown stopped before its persistence drained.".to_owned()))
    }
}

struct CoordinatorState {
    latest_request: u64,
    desired_enabled: Option<bool>,
    disable_required: bool,
    closed: bool,
    /// The last admitted transaction (the TS `tail`): each new one runs after it settles.
    tail: Arc<Completion>,
    /// The in-flight or settled shutdown drain, until a cancelled quit reopens the coordinator.
    shutdown: Option<Arc<ShutdownSlot>>,
}

impl Default for CoordinatorState {
    fn default() -> Self {
        Self {
            latest_request: 0,
            desired_enabled: None,
            disable_required: false,
            closed: false,
            tail: Completion::finished(),
            shutdown: None,
        }
    }
}

/// Serializes persisted beta-gate changes while closing the live gate eagerly.
pub struct ComputerUseSettingsCoordinator {
    deps: Arc<dyn ComputerUseSettingsDependencies>,
    state: Arc<Mutex<CoordinatorState>>,
}

fn stale_document_error() -> String {
    "The renderer document is no longer active.".to_owned()
}

fn always_current() -> IsCurrent {
    Arc::new(|| true)
}

impl ComputerUseSettingsCoordinator {
    /// Creates a new coordinator over `deps`.
    #[must_use]
    pub fn new(deps: Arc<dyn ComputerUseSettingsDependencies>) -> Self {
        Self { deps, state: Arc::new(Mutex::new(CoordinatorState::default())) }
    }

    /// Seals new mutations and drains every admitted persistence transaction before quit.
    ///
    /// The coordinator is sealed when this is called, before the returned future is polled.
    /// Every call until a cancelled quit reopens the coordinator shares one drain and its result.
    pub fn shutdown(&self) -> impl std::future::Future<Output = Result<(), String>> + Send + 'static {
        let (slot, drain) = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(slot) = &s.shutdown {
                (Arc::clone(slot), None)
            } else {
                s.closed = true;
                let slot = Arc::new(ShutdownSlot::default());
                s.shutdown = Some(Arc::clone(&slot));
                // Like `this.tail.then(...)` without reassigning `tail`.
                (slot, Some(Arc::clone(&s.tail)))
            }
        };
        let deps = Arc::clone(&self.deps);
        let state = Arc::clone(&self.state);
        async move {
            let Some(previous) = drain else {
                return slot.result().await;
            };
            let settle = Settle(Arc::clone(&slot.completion));
            previous.wait().await;
            let disable_required = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).disable_required;
            let result = if disable_required { drain_disable(deps.as_ref()).await } else { Ok(()) };
            *slot.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result.clone());
            drop(settle);
            result
        }
    }

    /// Reopens the coordinator only when quit was cancelled before irreversible service shutdown.
    pub fn resume_after_cancelled_shutdown(&self) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.closed = false;
        s.shutdown = None;
    }

    /// Begins a settings change. Admission, the queue position, and the synchronous side effects
    /// for disabling (`set_runtime_enabled(false)` and `cancel_computer_use_generations()`) all
    /// happen before this returns; the returned future runs the persistence transaction.
    pub fn set_enabled(
        &self,
        enabled: bool,
        is_current: IsCurrent,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send + 'static {
        let admission: Result<(u64, Arc<Completion>, Settle), String> = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.closed {
                Err("Computer Use settings are shutting down.".to_owned())
            } else if !is_current() {
                Err(stale_document_error())
            } else {
                s.latest_request += 1;
                s.desired_enabled = Some(enabled);
                if !enabled {
                    s.disable_required = true;
                }
                let own = Arc::new(Completion::default());
                let previous = std::mem::replace(&mut s.tail, Arc::clone(&own));
                Ok((s.latest_request, previous, Settle(own)))
            }
        };

        if admission.is_ok() && !enabled {
            // Closing is a kill switch: it must not wait for the filesystem or an older
            // queued transition. Persistence failure never reopens this process.
            self.deps.set_runtime_enabled(false);
            self.deps.cancel_computer_use_generations();
        }

        let deps = Arc::clone(&self.deps);
        let state = Arc::clone(&self.state);
        async move {
            let (request, previous, _settle) = admission?;
            previous.wait().await;
            apply(deps.as_ref(), &state, request, enabled, &is_current).await
        }
    }
}

async fn drain_disable(deps: &dyn ComputerUseSettingsDependencies) -> Result<(), String> {
    if deps.read_persisted().await? {
        deps.persist(false, always_current()).await?;
    }
    if deps.read_persisted().await? {
        return Err("Computer Use could not persist its disabled state before quit.".to_owned());
    }
    Ok(())
}

async fn apply(
    deps: &dyn ComputerUseSettingsDependencies,
    state: &Mutex<CoordinatorState>,
    request: u64,
    enabled: bool,
    is_current: &IsCurrent,
) -> Result<(), String> {
    if !enabled {
        // Disabling is a kill switch admitted while the owner was current. It remains safe and
        // must become durable even if that document then exits.
        return deps.persist(false, always_current()).await;
    }
    if !is_current() {
        return Err(stale_document_error());
    }
    let previous = deps.read_persisted().await?;
    {
        let s = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !is_current() || request != s.latest_request || s.desired_enabled != Some(true) {
            return Err(stale_document_error());
        }
    }
    if let Err(err) = deps.persist(true, Arc::clone(is_current)).await {
        let fallback = {
            let s = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.disable_required || s.desired_enabled == Some(false) { false } else { previous }
        };
        deps.set_runtime_enabled(fallback);
        return Err(err);
    }
    let rollback_needed = {
        let s = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !is_current() || request != s.latest_request || s.desired_enabled != Some(true) {
            Some(if s.disable_required || s.desired_enabled == Some(false) { false } else { previous })
        } else {
            None
        }
    };
    if let Some(rollback) = rollback_needed {
        // `try { persist } finally { setRuntimeEnabled }`: a failed rollback write surfaces its
        // own error, and the runtime gate follows the rollback either way.
        let written = deps.persist(rollback, always_current()).await;
        deps.set_runtime_enabled(rollback);
        written?;
        return Err(stale_document_error());
    }
    state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).disable_required = false;
    deps.set_runtime_enabled(true);
    // Only the switch going from off to on counts, not saving it on again.
    if !previous {
        let props = Object::new();
        report_analytics_event("computer_use_enabled", Some(&props));
    }
    Ok(())
}
