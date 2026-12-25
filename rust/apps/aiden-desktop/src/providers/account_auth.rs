//! Using a stored account sign-in for a built-in provider's requests (`models.getAuth`): Pi's
//! refresh of a token that is about to expire, then the key, headers and address the provider
//! derives from it. Credentials Electron stored are read the same way.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_json::Value;
use aiden_pi_ai::Model;
use aiden_providers::pi_auth::EncryptedPiCredentials;
use aiden_providers::pi_catalog_refresh::{CredentialStore as _, PiModelsRegistry};
use aiden_providers::pi_remote_catalog::{AuthContext, CancelToken};
use aiden_providers::runtime::AuthResult;

/// Resolves the stored account sign-ins of the built-in providers.
#[derive(Clone)]
pub struct AccountAuth {
    models: PiModelsRegistry,
    credentials: EncryptedPiCredentials,
    context: AuthContext,
}

impl std::fmt::Debug for AccountAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountAuth").finish_non_exhaustive()
    }
}

impl AccountAuth {
    pub(super) fn new(models: PiModelsRegistry, credentials: EncryptedPiCredentials, context: AuthContext) -> Self {
        Self { models, credentials, context }
    }

    /// Whether `provider_id` is used through an account sign-in, not an API key. Decrypts nothing.
    pub fn signed_in(&self, provider_id: &str) -> bool {
        self.credentials.0.list(None).is_ok_and(|stored| {
            stored.iter().any(|entry| entry.provider_id == provider_id && entry.credential_type == "oauth")
        })
    }

    /// `models.getAuth(providerId, { signal })` for an account sign-in. `Ok(None)` when the provider
    /// has none. A token that is about to expire is refreshed first, so this may take a request.
    ///
    /// # Errors
    /// The sign-in could not be read or refreshed, or was removed meanwhile.
    pub fn resolve(
        &self,
        provider_id: &str,
        aborted: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<AuthResult>, String> {
        if !self.signed_in(provider_id) {
            return Ok(None);
        }
        let resolved = while_watching(aborted, |signal| {
            self.models.get_auth(provider_id, &self.context, Arc::new(self.credentials.clone()), signal)
        })
        .map_err(|error| error.message)?
        .ok_or_else(|| format!("Provider is not configured: {provider_id}"))?;
        let text = |name: &str| resolved.auth.get(name).and_then(Value::as_str).map(str::to_owned);
        Ok(Some(AuthResult {
            api_key: text("apiKey"),
            base_url: text("baseUrl"),
            headers: resolved.auth.get("headers").and_then(Value::as_object).cloned(),
            env: None,
        }))
    }

    /// `provider.getModels()`, the pi.dev overlay or the provider's own catalog, after
    /// `provider.filterModels(models, credential)`: GitHub lists what an account may use with its
    /// sign-in.
    pub fn models(&self, provider_id: &str) -> Vec<Model> {
        let mut models = self.models.get_models(provider_id);
        if provider_id == "github-copilot"
            && self.signed_in(provider_id)
            && let Some(credential) = self.credentials.read(provider_id).ok().flatten()
            && let Some(usable) = credential.get("availableModelIds").and_then(Value::as_array)
        {
            models.retain(|model| usable.iter().any(|id| id.as_str() == Some(&model.id)));
        }
        models
    }
}

/// A request's API key, found when the request is made: an expiring sign-in is refreshed first.
pub type RequestKey = Arc<dyn Fn() -> Result<String, String> + Send + Sync>;

/// Runs `work` with a signal that follows `aborted`, which a request only has as a plain flag.
pub(super) fn while_watching<T>(aborted: &(dyn Fn() -> bool + Sync), work: impl FnOnce(&CancelToken) -> T) -> T {
    let token = CancelToken::new();
    let finished = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            while !finished.load(Ordering::SeqCst) {
                if aborted() {
                    token.abort();
                    return;
                }
                std::thread::park_timeout(std::time::Duration::from_millis(20));
            }
        });
        let done = work(&token);
        finished.store(true, Ordering::SeqCst);
        watcher.thread().unpark();
        done
    })
}
