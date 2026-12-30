//! Using a stored account sign-in for a built-in provider's requests (`models.getAuth`): Pi's
//! refresh of a token that is about to expire, then the key, headers and address the provider
//! derives from it. Credentials Electron stored are read the same way.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID;
use aiden_json::Value;
use aiden_pi_ai::Model;
use aiden_pi_ai::catalog::{is_reachable, model_not_supported};
use aiden_pi_ai::catalog_generated::BuiltinProvider;
use aiden_pi_ai::provider_env::{ProviderEnv, has_provider_env};
use aiden_providers::pi_auth::EncryptedPiCredentials;
use aiden_providers::pi_catalog_refresh::{CredentialStore as _, PiModelsRegistry};
use aiden_providers::pi_registry_hydration::PiCatalogRefresher;
use aiden_providers::pi_remote_catalog::{AuthContext, CancelToken, Credential};
use aiden_providers::provider_list::{OPENAI_CODEX_PROVIDER_ID, registered_builtin_provider};
use aiden_providers::runtime::AuthResult;
use aiden_secrets::stored_secrets::remember_stored_secrets;

/// The built-in provider `provider_id`.
///
/// # Errors
/// There is none.
pub(super) fn offered_provider(provider_id: &str) -> Result<&'static BuiltinProvider, String> {
    registered_builtin_provider(provider_id).ok_or_else(|| "This Pi provider is no longer available.".to_owned())
}

/// Resolves the stored account sign-ins of the built-in providers.
#[derive(Clone)]
pub struct AccountAuth {
    models: PiModelsRegistry,
    credentials: EncryptedPiCredentials,
    context: AuthContext,
    /// Restores the saved catalogs before a model is looked up.
    catalogs: Arc<PiCatalogRefresher>,
}

impl std::fmt::Debug for AccountAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountAuth").finish_non_exhaustive()
    }
}

impl AccountAuth {
    pub(super) fn new(
        models: PiModelsRegistry,
        credentials: EncryptedPiCredentials,
        context: AuthContext,
        catalogs: Arc<PiCatalogRefresher>,
    ) -> Self {
        Self { models, credentials, context, catalogs }
    }

    /// Whether `provider_id` is used through an account sign-in, not an API key. Decrypts nothing.
    ///
    /// # Errors
    /// The credential store cannot be read. What it holds is then unknown, so no other key may
    /// take its place.
    pub fn signed_in(&self, provider_id: &str) -> Result<bool, String> {
        Ok(self.stored_type(provider_id)?.is_some_and(|stored| stored == "oauth"))
    }

    /// Whether the store holds any credential for `provider_id`. Decrypts nothing.
    ///
    /// # Errors
    /// The credential store cannot be read.
    pub fn stored(&self, provider_id: &str) -> Result<bool, String> {
        Ok(self.stored_type(provider_id)?.is_some())
    }

    fn stored_type(&self, provider_id: &str) -> Result<Option<String>, String> {
        let stored = self.credentials.0.list(None).map_err(|error| unreadable(provider_id, &error.to_string()))?;
        Ok(stored.into_iter().find(|entry| entry.provider_id == provider_id).map(|entry| entry.credential_type))
    }

    /// The credential the store holds for `provider_id`.
    ///
    /// # Errors
    /// The credential cannot be read or decrypted.
    pub(super) fn credential(&self, provider_id: &str) -> Result<Option<Credential>, String> {
        self.credentials.read(provider_id).map_err(|error| unreadable(provider_id, &error.message))
    }

    /// `provider-env.js`: the settings a request to `provider_id` reads beside its key, such as an AWS
    /// profile or a Cloudflare account. The stored credential's own come before the environment's.
    ///
    /// # Errors
    /// The stored credential cannot be read.
    pub fn request_env(&self, provider_id: &str) -> Result<ProviderEnv, String> {
        if !has_provider_env(provider_id) {
            return Ok(ProviderEnv::default());
        }
        let stored = if self.stored(provider_id)? { self.credential(provider_id)? } else { None };
        let own = stored.as_ref().and_then(|credential| credential.get("env")).and_then(Value::as_object);
        let env = ProviderEnv::of(provider_id, own, &|name| self.context.env(name));
        for (name, secret) in env.environment_secrets() {
            remember_stored_secrets(std::path::Path::new("environment"), name, secret, [secret]);
        }
        Ok(env)
    }

    /// `assertBuiltinModelAvailable`: refuses a model that a built-in provider does not offer this
    /// account, or any model of one that is not set up. Codex and Antigravity check their own.
    ///
    /// # Errors
    /// The model may not be used, or the credential store cannot be read.
    pub fn assert_model_available(&self, provider_id: &str, model_id: &str) -> Result<(), String> {
        let Some(provider) = registered_builtin_provider(provider_id) else { return Ok(()) };
        if [OPENAI_CODEX_PROVIDER_ID, ANTIGRAVITY_PROVIDER_ID].contains(&provider_id) {
            return Ok(());
        }
        self.catalogs.ensure_builtin_catalogs();
        let configured = self
            .models
            .check_auth(provider_id, &self.context, &self.credentials, &CancelToken::new())
            .map_err(|error| error.message)?;
        let model = self.models(provider_id).into_iter().find(|model| configured && model.id == model_id);
        if let Some(model) = model {
            return if is_reachable(&model) { Ok(()) } else { Err(model_not_supported(&model.name, provider.name)) };
        }
        Err(format!(
            "Model \"{model_id}\" is not currently available through Pi's {} provider. Refresh its setup or choose another model.",
            provider.name
        ))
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
        if !self.signed_in(provider_id)? {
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
            && self.signed_in(provider_id) == Ok(true)
            && let Some(credential) = self.credentials.read(provider_id).ok().flatten()
            && let Some(usable) = credential.get("availableModelIds").and_then(Value::as_array)
        {
            models.retain(|model| usable.iter().any(|id| id.as_str() == Some(&model.id)));
        }
        models
    }
}

/// Pi's `ModelsError` for a store that fails.
fn unreadable(provider_id: &str, error: &str) -> String {
    format!("Credential store read failed for {provider_id}: {error}")
}

/// A request's API key, found when the request is made: an expiring sign-in is refreshed first,
/// which stops waiting when the given check says that the request was cancelled.
pub type RequestKey = Arc<dyn Fn(&(dyn Fn() -> bool + Sync)) -> Result<String, String> + Send + Sync>;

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
