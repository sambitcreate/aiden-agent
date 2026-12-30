//! Signing in to a provider's account (`providers:auth:*` in `main/handlers/providers.ts`): the
//! app's one sign-in at a time and the built-in providers' side of it
//! (`providerRegistry.authBackend`). ChatGPT / Codex brings its own side ([`super::codex`]).
//!
//! Nothing here contacts a provider until the person signs in.

use std::sync::Arc;

use aiden_core::IdSource;
use aiden_json::Value;
use aiden_providers::auth_flow::{
    AuthBackend, AuthFailure, AuthFlowDependencies, AuthInteraction, AuthType, LogoutBackend, OpenExternal,
};
use aiden_providers::oauth::ProviderOAuth;
use aiden_providers::pi_catalog_refresh::catalog_refresh_warning;
use aiden_providers::pi_registry_hydration::PiCatalogRefresher;
use aiden_providers::pi_remote_catalog::CancelToken;
use aiden_providers::provider_list::OPENAI_CODEX_PROVIDER_ID;
use aiden_providers::sign_ins::SignIns;
use aiden_secrets::pi_store::{EncryptedPiCredentialStore, pi_credential_with_fresh_grant};

use crate::app::App;

/// The built-in providers' side of a sign-in: what [`BuiltinBackend`] stores into and refreshes.
#[derive(Clone)]
pub(super) struct BuiltinAccounts {
    pub(super) oauth: ProviderOAuth,
    pub(super) credentials: EncryptedPiCredentialStore,
    pub(super) refresher: Arc<PiCatalogRefresher>,
    pub(super) ids: Arc<dyn IdSource>,
}

/// `providerRegistry.authBackend(providerId, authType)`.
struct BuiltinBackend {
    provider_id: String,
    /// What the provider calls its key, for a set-up with one. `None` signs in to its account.
    key_name: Option<&'static str>,
    accounts: BuiltinAccounts,
}

impl LogoutBackend for BuiltinBackend {
    fn snapshot(&self) -> Result<Value, AuthFailure> {
        let stored = self.accounts.credentials.list(None).map_err(|error| AuthFailure::new(error.to_string()))?;
        let signed_in = stored.iter().any(|entry| entry.provider_id == self.provider_id);
        Ok(aiden_json::json!({ "id": self.provider_id, "canLogout": signed_in }))
    }
    fn logout(&self) -> Result<(), AuthFailure> {
        self.accounts.credentials.delete(&self.provider_id, None).map_err(|error| AuthFailure::new(error.to_string()))
    }
}

impl AuthBackend for BuiltinBackend {
    fn authenticate(&self, interaction: &AuthInteraction) -> Result<Value, AuthFailure> {
        match self.key_name {
            Some(name) => aiden_providers::api_key_login::login(&self.provider_id, name, interaction),
            None => self.accounts.oauth.login(&self.provider_id, interaction),
        }
    }
    fn commit_credential(&self, credential: Value) -> Result<Option<String>, AuthFailure> {
        let Value::Object(credential) = credential else {
            return Err(AuthFailure::new("A provider credential must be an object."));
        };
        // An explicit sign-in is a new grant even when it looks like the old one: a Custom Bot
        // bound to the previous account needs its access reviewed.
        let credential = pi_credential_with_fresh_grant(&credential, self.accounts.ids.as_ref());
        self.accounts
            .credentials
            .modify(&self.provider_id, Box::new(move |_| Ok(Some(credential))), None)
            .map(|_| None)
            .map_err(|error| AuthFailure::new(error.to_string()))
    }
    fn after_commit(&self, signal: &CancelToken) -> Option<String> {
        // Signing in is an explicit network action: the provider's current models show at once.
        let provider = Some(vec![self.provider_id.clone()]);
        let refreshed = self.accounts.refresher.refresh_builtin_catalogs_until(provider, true, signal.clone());
        catalog_refresh_warning(&refreshed.errors)
    }
}

/// The app's sign-ins (`providerAuthFlow`): to `accounts` and, when Pi has it, ChatGPT / Codex.
pub(super) fn account_sign_ins(
    accounts: BuiltinAccounts,
    codex: Option<Arc<super::codex::Backend>>,
    open_external: Arc<OpenExternal>,
) -> Arc<SignIns> {
    let mut flow = AuthFlowDependencies::new(
        move |id, auth_type| {
            if id == OPENAI_CODEX_PROVIDER_ID {
                if auth_type != AuthType::OAuth {
                    return Err(AuthFailure::new("ChatGPT / Codex uses its native OAuth sign-in."));
                }
                let codex = codex.clone().ok_or_else(|| AuthFailure::new(super::CODEX_UNAVAILABLE))?;
                return Ok(codex as Arc<dyn AuthBackend>);
            }
            let provider = aiden_providers::provider_list::registered_builtin_provider(id)
                .ok_or_else(|| AuthFailure::new("This Pi provider is no longer available."))?;
            let refused = |method: &str| {
                Err(AuthFailure::new(format!("{} does not offer interactive {method} setup.", provider.name)))
            };
            let key_name = match auth_type {
                AuthType::OAuth if aiden_providers::oauth::offers_login(id) => None,
                AuthType::OAuth => return refused("OAuth"),
                AuthType::ApiKey if provider.api_key_login => provider.api_key_name,
                AuthType::ApiKey => return refused("API-key"),
            };
            Ok(Arc::new(BuiltinBackend { provider_id: id.to_owned(), key_name, accounts: accounts.clone() })
                as Arc<dyn AuthBackend>)
        },
        move |url| open_external(url),
    );
    // Names and codes only; the coordinator has already dropped everything else.
    flow.diagnostic = Arc::new(|diagnostic| {
        eprintln!(
            "Provider authentication {} failed: {} {}",
            diagnostic.operation,
            diagnostic.error_name,
            diagnostic.error_code.as_deref().unwrap_or_default()
        );
    });
    flow.connected = Arc::new(super::analytics::report_builtin_signed_in);
    SignIns::new(flow)
}

/// Follows what is on screen: leaving a sign-in's surface cancels it.
pub(crate) fn track_surface(app: &mut App) {
    super::codex_sign_in::track_surface(app);
    super::account_sign_in::track_surface(app);
}

/// Invalidates the document/window owner when the main window closes on macOS or reloads:
/// suppresses and cancels any active sign-in so no late callback can commit a credential after the
/// window is gone, while keeping the coordinator usable for a reopened/reloaded window.
pub(crate) fn invalidate_owner(app: &mut App, next_document_id: Option<&str>) {
    app.services.provider_services.sign_in.invalidate_document(next_document_id);
    super::codex_sign_in::forget_surface(app);
    super::account_sign_in::forget_surface(app);
}

/// A refresh that nobody waits for any more may be storing the only valid refresh token: the last
/// step of quitting waits for that write.
pub(crate) fn finish_credential_writes(store: &aiden_secrets::pi_store::EncryptedPiCredentialStore) {
    if !store.finish_writes(std::time::Duration::from_secs(5)) {
        eprintln!("aiden: a provider credential was not saved before quitting");
    }
}
