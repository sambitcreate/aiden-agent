//! Signing a built-in provider out (`providerRegistry.logoutBackend` in
//! `main/services/provider-registry.ts`): Aiden's saved credential goes, and what an older version
//! kept for the provider goes with it.

use std::sync::Arc;

use aiden_chat_orchestration::mcp::provider_auth::McpProviderAuthService;
use aiden_json::{Value, json};
use aiden_providers::auth_flow::{AuthFailure, LogoutBackend};
use aiden_providers::legacy_migration::{LegacyApiKeyLogoutDependencies, delete_legacy_api_keys_for_pi_provider};
use aiden_providers::provider_list::{OPENAI_CODEX_PROVIDER_ID, registered_builtin_provider};
use aiden_settings_service::ConfigStore;

use super::services::ProviderServices;

/// Lets connectors use a provider's key.
type Sharing = Arc<McpProviderAuthService>;

/// Removes `provider_id`'s credential, and with it the permission for connectors to use it. Answers
/// whether the provider can still be used, with a key from the environment. It reads and writes the
/// encrypted store, so call it off the UI thread.
///
/// It takes the turn every sign-in and sign-out takes ([`aiden_providers::sign_ins::SignIns`]), so it is
/// refused while another is under way, and quitting waits for it.
///
/// # Errors
/// Why it was refused, or that the credential could not be removed: words to show the person. What
/// went wrong inside goes to the diagnostics only.
pub fn sign_out(
    services: &ProviderServices,
    config: &Arc<ConfigStore>,
    sharing: Option<Sharing>,
    provider_id: &str,
) -> Result<bool, String> {
    if provider_id == OPENAI_CODEX_PROVIDER_ID {
        services.codex.as_ref().ok_or(super::CODEX_UNAVAILABLE)?.logout()?;
        stop_sharing(sharing.as_ref(), provider_id);
        return Ok(false);
    }
    let account = Account {
        provider_id: provider_id.to_owned(),
        services: services.clone(),
        config: Arc::clone(config),
        sharing,
    };
    services.sign_in.logout_through(provider_id, Arc::new(account))?;
    Ok(services.env_api_key(provider_id).is_some())
}

/// The opt-in belongs to the removed credential. Failing to clear it undoes nothing.
pub(super) fn stop_sharing(sharing: Option<&Sharing>, provider_id: &str) {
    if let Some(sharing) = sharing {
        sharing.set_sharing(provider_id, false).ok();
    }
}

/// `providerRegistry.logoutBackend` of a provider whose credential Aiden keeps itself.
struct Account {
    provider_id: String,
    services: ProviderServices,
    config: Arc<ConfigStore>,
    sharing: Option<Sharing>,
}

impl Account {
    /// Forgets the key a version before Pi's credentials kept, and marks the provider signed out, so
    /// the next launch does not bring that key back.
    fn forget_legacy_key(&self) -> Result<(), String> {
        let keys = &self.services.key_store;
        delete_legacy_api_keys_for_pi_provider(
            &self.provider_id,
            &LegacyApiKeyLogoutDependencies {
                owned_by_builtin: &|legacy_id| Ok(self.config.legacy_provider_key_owned_by_builtin(legacy_id)),
                delete_legacy: &|legacy_id| keys.delete_key(legacy_id).map_err(|error| error.to_string()),
                mark_signed_out: &|legacy_id| {
                    let marker = format!("aiden-internal:legacy-pi-signed-out:{legacy_id}");
                    keys.set_internal_key(&marker, "1", 1).map_err(|error| error.to_string())
                },
            },
        )
    }
}

impl LogoutBackend for Account {
    fn snapshot(&self) -> Result<Value, AuthFailure> {
        Ok(json!({ "providerId": self.provider_id.as_str(), "configured": false }))
    }

    fn logout(&self) -> Result<(), AuthFailure> {
        let provider_id = self.provider_id.as_str();
        if registered_builtin_provider(provider_id).is_none() {
            return Err(AuthFailure::new("This Pi provider is no longer available."));
        }
        if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            // The agent keeps the real sign-in in its own profile. Pi's marker goes even when that
            // cannot be cleared, so the provider never looks signed in after this.
            if let Ok(runtime) = runtime {
                runtime.block_on(self.services.antigravity.sign_out());
            }
        }
        // Before the credential goes: a stop between the two leaves the provider signed in, to sign
        // out again, and not signed out until the next launch reads the old key.
        self.forget_legacy_key().map_err(AuthFailure::new)?;
        self.services.pi_credentials.delete(provider_id, None).map_err(|error| AuthFailure::new(error.to_string()))?;
        stop_sharing(self.sharing.as_ref(), provider_id);
        Ok(())
    }
}
