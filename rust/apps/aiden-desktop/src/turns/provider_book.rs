//! The configured providers, as the window last read them, for every service thread.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_acp::provider::AcpHarnessProvider;
use aiden_pi_ai::Model;
use aiden_provider_prefs::types::Provider;
use aiden_providers::pi_catalog_refresh::PiModelsRegistry;

use crate::providers::codex::DesktopCodex;

/// The configured providers, shared with the service threads.
#[derive(Clone, Default)]
pub struct ProviderBook(
    Arc<Mutex<Option<Vec<Provider>>>>,
    pub(super) Arc<OnceLock<Arc<AcpHarnessProvider>>>,
    Arc<OnceLock<PiModelsRegistry>>,
    pub(super) Arc<OnceLock<Arc<DesktopCodex>>>,
);

impl ProviderBook {
    /// Registers Google Antigravity's harness provider, whose live catalog (restored or
    /// discovered, with each model's `thinkingLevelMap`) the registry resolves models from.
    pub fn attach_antigravity(&self, provider: Arc<AcpHarnessProvider>) {
        drop(self.1.set(provider));
    }

    /// Registers Pi's model registry: the pinned catalogs under their pi.dev overlay, and the
    /// providers whose catalog is only known after a refresh.
    pub fn attach_registry(&self, registry: PiModelsRegistry) {
        drop(self.2.set(registry));
    }

    /// Registers the ChatGPT / Codex service, which signs each Codex request itself.
    pub fn attach_codex(&self, codex: Arc<DesktopCodex>) {
        drop(self.3.set(codex));
    }

    /// The ChatGPT / Codex service, when attached.
    pub fn codex(&self) -> Option<Arc<DesktopCodex>> {
        self.3.get().cloned()
    }

    /// `models.getModel(providerId, modelId)`: a built-in's current model record.
    pub fn native_model(&self, provider_id: &str, model_id: &str) -> Option<Model> {
        self.2
            .get()
            .and_then(|registry| registry.get_model(provider_id, model_id))
            .or_else(|| aiden_pi_ai::catalog::pinned_model(provider_id, model_id))
    }

    /// Replaces the list.
    pub fn set(&self, providers: Vec<Provider>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(providers);
    }

    /// The configured providers, or `None` while they were never read.
    pub fn loaded(&self) -> Option<Vec<Provider>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Every configured provider (`GET /models` on a paired phone).
    pub fn all(&self) -> Vec<Provider> {
        self.loaded().unwrap_or_default()
    }

    /// The provider `id`.
    pub fn get(&self, id: &str) -> Option<Provider> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).iter().flatten().find(|p| p.id == id).cloned()
    }
}
