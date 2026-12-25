//! The configured providers, as every turn, Bot and paired phone reads them.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aiden_acp::provider::AcpHarnessProvider;
use aiden_pi_ai::Model;
use aiden_provider_prefs::types::Provider;
use aiden_providers::pi_catalog_refresh::PiModelsRegistry;
use tokio::sync::watch;

use crate::providers::codex::DesktopCodex;

/// The configured providers, shared with the service threads.
#[derive(Clone, Default)]
pub struct ProviderBook(
    /// `None` until the saved providers are read, just after the app starts.
    Arc<watch::Sender<Option<Vec<Provider>>>>,
    Arc<OnceLock<Arc<AcpHarnessProvider>>>,
    Arc<OnceLock<PiModelsRegistry>>,
    Arc<OnceLock<Arc<DesktopCodex>>>,
);

impl ProviderBook {
    /// Registers Google Antigravity's harness provider, whose live catalog (restored or
    /// discovered, with each model's `thinkingLevelMap`) the registry resolves models from.
    pub fn attach_antigravity(&self, provider: Arc<AcpHarnessProvider>) {
        drop(self.1.set(provider));
    }

    /// Google Antigravity's own record of `model`, once its catalog is there.
    pub(super) fn antigravity_model(&self, model: &str) -> Option<Model> {
        self.1.get()?.get_models().into_iter().find(|live| live.id == model)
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
        self.0.send_replace(Some(providers));
    }

    /// Every configured provider, once they are read. "Not read yet" is not "there are none": a Bot
    /// whose provider is gone needs its model chosen again.
    pub fn listed(&self) -> Option<Vec<Provider>> {
        self.0.borrow().clone()
    }

    /// Waits until the providers are read, for at most `limit`.
    pub async fn wait_until_listed(&self, limit: Duration) {
        let mut listed = self.0.subscribe();
        drop(tokio::time::timeout(limit, listed.wait_for(Option::is_some)).await);
    }

    /// Every configured provider (`GET /models` on a paired phone).
    pub fn all(&self) -> Vec<Provider> {
        self.listed().unwrap_or_default()
    }

    /// The provider `id`.
    pub fn get(&self, id: &str) -> Option<Provider> {
        self.0.borrow().iter().flatten().find(|p| p.id == id).cloned()
    }
}
