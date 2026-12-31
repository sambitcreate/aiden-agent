//! The configured providers, as every service thread resolves models and sign-ins through them.

use std::sync::Arc;
use std::time::Duration;

use aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID;
use aiden_chat_orchestration::ModelCatalog;
use aiden_chat_orchestration::projection::Deployment;
use aiden_pi_ai::{AbortHandle, Model};
use aiden_provider_prefs::custom_model_options::{stored_max_images, stored_tool_calling_off};
use aiden_provider_prefs::helpers::is_local_provider_deployment;
use aiden_provider_prefs::types::Provider;
use aiden_providers::bundled_catalog::{shipped_catalog, shipped_catalog_if_ready};
use aiden_providers::catalog::{CatalogProvider, ModelCatalog as ShippedModels, with_working_limits};
use aiden_providers::provider_list::OPENAI_CODEX_PROVIDER_ID;
use aiden_providers::runtime::AuthResult;
use tokio::sync::watch;

use crate::turns::generation::build_model;

/// The configured providers, shared with the service threads.
#[derive(Clone, Default)]
pub struct ProviderBook(
    /// `None` until the saved providers are read, just after the app starts.
    Arc<watch::Sender<Option<Vec<Provider>>>>,
    Arc<std::sync::OnceLock<Arc<aiden_acp::provider::AcpHarnessProvider>>>,
    Arc<std::sync::OnceLock<aiden_providers::pi_catalog_refresh::PiModelsRegistry>>,
    Arc<std::sync::OnceLock<Arc<crate::providers::codex::DesktopCodex>>>,
    Arc<std::sync::OnceLock<crate::providers::account_auth::AccountAuth>>,
);

impl ProviderBook {
    /// Registers Google Antigravity's harness provider, whose live catalog (restored or
    /// discovered, with each model's `thinkingLevelMap`) the registry resolves models from.
    pub fn attach_antigravity(&self, provider: Arc<aiden_acp::provider::AcpHarnessProvider>) {
        drop(self.1.set(provider));
    }

    /// Registers Pi's model registry: the pinned catalogs under their pi.dev overlay, and the
    /// providers whose catalog is only known after a refresh.
    pub fn attach_registry(&self, registry: aiden_providers::pi_catalog_refresh::PiModelsRegistry) {
        drop(self.2.set(registry));
    }

    /// Registers the ChatGPT / Codex service, which signs each Codex request itself.
    pub fn attach_codex(&self, codex: Arc<crate::providers::codex::DesktopCodex>) {
        drop(self.3.set(codex));
    }

    /// Registers the built-in providers' stored account sign-ins.
    pub fn attach_account_auth(&self, accounts: crate::providers::account_auth::AccountAuth) {
        drop(self.4.set(accounts));
    }

    /// Whether the provider is used through an account sign-in, not an API key.
    pub(crate) fn signed_in(&self, provider_id: &str) -> Result<bool, String> {
        self.4.get().map_or(Ok(false), |accounts| accounts.signed_in(provider_id))
    }

    /// `spendCounts(runtime)`: whether this provider's answers cost money. A model on this computer and
    /// an account sign-in don't. What can't be read counts, so no error gets around a limit.
    pub(crate) fn spend_counts(&self, provider_id: &str) -> bool {
        let local = self
            .get(provider_id)
            .is_some_and(|p| is_local_provider_deployment(p.deployment.as_deref(), Some(p.base_url.as_str())));
        aiden_limits::spending_service::spend_counts(local, || {
            // Google Antigravity keeps its sign-in itself and has no other way in (`acp/provider.ts`).
            let account = provider_id == ANTIGRAVITY_PROVIDER_ID || self.signed_in(provider_id)?;
            Ok(account.then(|| "oauth".to_owned()))
        })
    }

    /// `models.getAuth(providerId)` for a provider used through an account sign-in.
    pub(crate) fn account_auth(&self, provider_id: &str, abort: &AbortHandle) -> Result<AuthResult, String> {
        let auth = self.4.get().map_or(Ok(None), |accounts| accounts.resolve(provider_id, &|| abort.is_aborted()))?;
        auth.ok_or_else(|| format!("Provider is not configured: {provider_id}"))
    }

    /// What a request to a built-in reads beside its key ([`AccountAuth::request_env`]).
    ///
    /// [`AccountAuth::request_env`]: crate::providers::account_auth::AccountAuth::request_env
    pub(crate) fn request_env(&self, provider_id: &str) -> Result<aiden_pi_ai::provider_env::ProviderEnv, String> {
        self.4.get().map_or_else(|| Ok(Default::default()), |accounts| accounts.request_env(provider_id))
    }

    /// `assertBuiltinModelAvailable`, and Codex's own check (`model-runtime.ts:61-72`).
    pub(crate) fn assert_model_available(&self, provider_id: &str, model_id: &str) -> Result<(), String> {
        if provider_id == OPENAI_CODEX_PROVIDER_ID
            && let Some(codex) = self.3.get()
        {
            return codex.service.runtime_model(model_id).map(drop).map_err(|error| error.message.to_owned());
        }
        self.4.get().map_or(Ok(()), |accounts| accounts.assert_model_available(provider_id, model_id))
    }

    /// The ChatGPT / Codex service, when attached.
    pub fn codex(&self) -> Option<Arc<crate::providers::codex::DesktopCodex>> {
        self.3.get().cloned()
    }

    /// `models.getModel(providerId, modelId)`: a built-in's current model record, with the context a
    /// chat uses of it ([`Self::with_working_limits`]).
    pub fn native_model(&self, provider_id: &str, model_id: &str) -> Option<Model> {
        self.registered_model(provider_id, model_id).map(|model| self.with_working_limits(model))
    }

    /// The record as the provider gives it. Never waits for the shipped model list.
    pub(crate) fn registered_model(&self, provider_id: &str, model_id: &str) -> Option<Model> {
        match self.2.get() {
            Some(registry) => registry.get_model(provider_id, model_id),
            None => aiden_pi_ai::catalog::pinned_model(provider_id, model_id),
        }
    }

    /// `withResolvedWorkingLimits`: a built-in's model with the context a chat should use of it, or
    /// what the person set. Waits for the shipped model list when it is still being read.
    pub(crate) fn with_working_limits(&self, model: Model) -> Model {
        self.with_limits_of(&shipped_catalog(), model)
    }

    fn with_limits_of(&self, list: &ShippedModels, model: Model) -> Model {
        let mut source = CatalogProvider::new(&model.provider, &model.base_url);
        if let Some(provider) = self.0.borrow().iter().flatten().find(|p| p.id == model.provider) {
            source.base_url.clone_from(&provider.base_url);
            source.deployment.clone_from(&provider.deployment);
            let metadata = provider.model_metadata.as_ref().and_then(|all| all.get(&model.id));
            source.model_metadata = metadata.map(|own| [(model.id.clone(), own.clone())].into());
        }
        with_working_limits(list, &source, model)
    }

    /// [`ModelCatalog::resolve`] for the window, which never waits: while the shipped model list is
    /// still being read, a price step or PDF files may be missing from the answer.
    pub(crate) fn resolve_now(&self, provider_id: &str, model: &str) -> Option<(Model, Deployment)> {
        self.resolve_with(&shipped_catalog_if_ready().unwrap_or_default(), provider_id, model)
    }

    fn resolve_with(&self, list: &ShippedModels, provider_id: &str, model: &str) -> Option<(Model, Deployment)> {
        let provider = self.get(provider_id)?;
        let deployment =
            if provider.deployment.as_deref() == Some("local") { Deployment::Local } else { Deployment::Hosted };
        // `models.find(provider, id)`: a harness model comes from `provider.getModels()`, so the
        // agent's native id per reasoning level (`thinkingLevelMap`) survives into the turn.
        if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID
            && let Some(live) = self.1.get().and_then(|p| p.get_models().into_iter().find(|m| m.id == model))
        {
            return Some((live, deployment));
        }
        if provider.is_builtin == Some(true)
            && let Some(native) = self.registered_model(provider_id, model)
        {
            return Some((self.with_limits_of(list, native), deployment));
        }
        Some((build_model(list, &provider, model), deployment))
    }

    /// Replaces the list.
    pub fn set(&self, providers: Vec<Provider>) {
        self.0.send_replace(Some(providers));
    }

    /// As before the providers were read.
    #[cfg(test)]
    pub(crate) fn forget(&self) {
        self.0.send_replace(None);
    }

    /// Every configured provider, once they are read. "Not read yet" is not "there are none": a Bot
    /// whose provider is gone needs its model chosen again.
    pub fn listed(&self) -> Option<Vec<Provider>> {
        self.0.borrow().clone()
    }

    /// Whether the providers are read.
    pub(crate) fn is_listed(&self) -> bool {
        self.0.borrow().is_some()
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

impl ModelCatalog for ProviderBook {
    fn resolve(&self, provider_id: &str, model: &str) -> Option<(Model, Deployment)> {
        self.resolve_with(&shipped_catalog(), provider_id, model)
    }

    fn assert_available(&self, provider_id: &str, model: &str) -> Result<(), String> {
        self.assert_model_available(provider_id, model)
    }

    fn max_images_override(&self, provider_id: &str, model: &str) -> Option<f64> {
        stored_max_images(&self.get(provider_id)?, model)
    }

    fn tool_calling_off(&self, provider_id: &str, model: &str) -> bool {
        self.get(provider_id).is_some_and(|provider| stored_tool_calling_off(&provider, model))
    }
}
