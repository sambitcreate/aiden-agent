//! Inventory-facing incarnation port: `main/services/bot-capability-incarnation-store.ts`.

use std::sync::Arc;

use crate::capability::shared::CapResult;
use crate::capability::store::BotCapabilityStore;
use crate::capability::store_core::{
    BotCapabilityIncarnation, BotCapabilityIncarnationInput, BotCapabilityIncarnationNamespace,
};

/// `BotCapabilityIncarnationStore`.
pub trait BotCapabilityIncarnationStore: Send + Sync {
    /// Reconcile one namespace's resources and return their incarnations.
    fn reconcile_namespace(
        &self,
        namespace: BotCapabilityIncarnationNamespace,
        resources: &[BotCapabilityIncarnationInput],
        partition: Option<&str>,
    ) -> CapResult<Vec<BotCapabilityIncarnation>>;

    /// Let a provider that was signed `other` keep its credential incarnation as `signature`.
    fn adopt_provider_signature(&self, provider_id: &str, other: &str, signature: &str) -> CapResult<()> {
        let _ = (provider_id, other, signature);
        Ok(())
    }
}

/// The production implementation over the protected Bot capability store.
pub struct StoreIncarnationAdapter(pub Arc<BotCapabilityStore>);

impl BotCapabilityIncarnationStore for StoreIncarnationAdapter {
    fn reconcile_namespace(
        &self,
        namespace: BotCapabilityIncarnationNamespace,
        resources: &[BotCapabilityIncarnationInput],
        partition: Option<&str>,
    ) -> CapResult<Vec<BotCapabilityIncarnation>> {
        self.0.reconcile_namespace(namespace, resources, partition)
    }

    fn adopt_provider_signature(&self, provider_id: &str, other: &str, signature: &str) -> CapResult<()> {
        self.0.adopt_provider_signature(provider_id, other, signature)
    }
}

/// `createBotCapabilityIncarnationStore`: the small structural adapter.
pub struct ForwardingIncarnationStore {
    backend: Arc<dyn BotCapabilityIncarnationStore>,
}

impl ForwardingIncarnationStore {
    /// Wrap a backend store.
    pub fn new(backend: Arc<dyn BotCapabilityIncarnationStore>) -> Self {
        Self { backend }
    }
}

impl BotCapabilityIncarnationStore for ForwardingIncarnationStore {
    fn reconcile_namespace(
        &self,
        namespace: BotCapabilityIncarnationNamespace,
        resources: &[BotCapabilityIncarnationInput],
        partition: Option<&str>,
    ) -> CapResult<Vec<BotCapabilityIncarnation>> {
        self.backend.reconcile_namespace(namespace, resources, partition)
    }

    fn adopt_provider_signature(&self, provider_id: &str, other: &str, signature: &str) -> CapResult<()> {
        self.backend.adopt_provider_signature(provider_id, other, signature)
    }
}

/// `createBotCapabilityIncarnationStore`.
pub fn create_bot_capability_incarnation_store(backend: ArrowIncidences) -> ForwardingIncarnationStore {
    ForwardingIncarnationStore::new(backend)
}

/// Alias accepted by `create_bot_capability_incarnation_store`.
pub type ArrowIncidences = Arc<dyn BotCapabilityIncarnationStore>;
