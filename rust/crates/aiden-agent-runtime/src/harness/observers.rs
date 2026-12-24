//! What refers back to a harness without owning it: its agent's listeners, and the handle one of its
//! own tools may hold. A strong reference from either would keep the harness alive for good.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use aiden_agent_core::{AgentError, AgentEvent, AgentListener, CancelSignal};
use async_trait::async_trait;

use super::{FaultSource, HarnessFault, HostFaultKind, Inner, RuntimeHarness, lock};
use crate::ports::RuntimeExtension;

/// A [`RuntimeHarness`] that one of its own tools may hold: it does not keep the harness, and with
/// it the turn's tools, alive once the turn has let go of it.
#[derive(Clone)]
pub struct WeakRuntimeHarness(Weak<Inner>);

impl WeakRuntimeHarness {
    /// The harness, while its turn still holds it.
    pub fn upgrade(&self) -> Option<RuntimeHarness> {
        self.0.upgrade().map(RuntimeHarness)
    }
}

impl RuntimeHarness {
    /// This harness, without keeping it alive.
    pub fn downgrade(&self) -> WeakRuntimeHarness {
        WeakRuntimeHarness(Arc::downgrade(&self.0))
    }
}

/// Wrapper for `harness.subscribe(...)` that turns subscriber errors into critical lifecycle faults.
pub(super) struct SubscriberGuard {
    pub(super) harness: Weak<Inner>,
    pub(super) inner: Arc<dyn AgentListener>,
}

#[async_trait]
impl AgentListener for SubscriberGuard {
    async fn on_event(&self, event: &AgentEvent, signal: &CancelSignal) -> Result<(), AgentError> {
        if let Err(error) = self.inner.on_event(event, signal).await
            && let Some(inner) = self.harness.upgrade()
        {
            let h = RuntimeHarness(inner);
            let mut critical = lock(&h.0.critical_fault);
            if critical.is_none() {
                *critical = Some(error.0.clone());
            }
            drop(critical);
            if lock(&h.0.run_state).running {
                lock(&h.0.scratch).host_fault.get_or_insert(HostFaultKind::Lifecycle);
            }
            h.report_fault(HarnessFault {
                source: FaultSource::LifecycleSubscriber,
                extension_id: None,
                message: error.0,
            });
            h.0.agent.abort();
        }
        Ok(())
    }
}

/// At most this many passive observations run at once; later events are dropped for that
/// observer set (`passiveAgentObservers.size >= 128`).
const MAX_PASSIVE_OBSERVATIONS: usize = 128;

/// One extension's `onEvent`: never part of Pi's serial lifecycle. Each event is snapshotted
/// (the observer cannot reach the objects the next model turn is built from), the observation is
/// spawned so it cannot delay settlement, and a failure is an `extension_observer` fault.
pub(super) struct PassiveObserver {
    pub(super) harness: Weak<Inner>,
    pub(super) extension: Arc<dyn RuntimeExtension>,
    pub(super) in_flight: Arc<AtomicUsize>,
    pub(super) signal: CancelSignal,
}

#[async_trait]
impl AgentListener for PassiveObserver {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        if self.in_flight.load(Ordering::SeqCst) >= MAX_PASSIVE_OBSERVATIONS {
            return Ok(());
        }
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let snapshot = event.clone();
        let extension = self.extension.clone();
        let harness = self.harness.clone();
        let in_flight = self.in_flight.clone();
        let signal = self.signal.clone();
        let mut observation: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
            if let Err(error) = extension.on_event(snapshot, signal).await
                && let Some(inner) = harness.upgrade()
            {
                RuntimeHarness(inner).report_fault(HarnessFault {
                    source: FaultSource::ExtensionObserver,
                    extension_id: Some(extension.id().to_owned()),
                    message: error.0,
                });
            }
            in_flight.fetch_sub(1, Ordering::SeqCst);
        });
        // Like Pi's `Promise.resolve().then(observer)`: the observer's synchronous part runs now;
        // whatever is still pending continues on its own task and never holds up the run.
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        if observation.as_mut().poll(&mut context).is_pending() {
            tokio::spawn(observation);
        }
        Ok(())
    }
}
