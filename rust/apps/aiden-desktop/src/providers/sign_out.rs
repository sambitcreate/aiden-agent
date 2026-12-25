//! Signing a built-in provider out (`providerRegistry.logoutBackend` in
//! `main/services/provider-registry.ts`): Aiden's saved credential goes, and what an older version
//! kept for the provider goes with it.

use aiden_providers::legacy_migration::{LegacyApiKeyLogoutDependencies, delete_legacy_api_keys_for_pi_provider};
use aiden_providers::provider_list::{OPENAI_CODEX_PROVIDER_ID, registered_builtin_provider};
use aiden_settings_service::ConfigStore;

use super::services::ProviderServices;

/// Removes `provider_id`'s credential. Answers whether the provider can still be used, with a key
/// from the environment. It reads and writes the encrypted store, so call it off the UI thread.
///
/// # Errors
/// The credential could not be removed, or the id is not a built-in provider's.
pub fn sign_out(services: &ProviderServices, config: &ConfigStore, provider_id: &str) -> Result<bool, String> {
    if provider_id == OPENAI_CODEX_PROVIDER_ID {
        let codex = services.codex.as_ref().ok_or(super::CODEX_UNAVAILABLE)?;
        return codex.logout().map(|()| false);
    }
    if registered_builtin_provider(provider_id).is_none() {
        return Err("This Pi provider is no longer available.".to_owned());
    }
    if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
        // The agent keeps the real sign-in in its own profile. Pi's marker goes even when that
        // cannot be cleared, so the provider never looks signed in after this.
        if let Ok(runtime) = runtime {
            runtime.block_on(services.antigravity.sign_out());
        }
    }
    services.pi_credentials.delete(provider_id, None).map_err(|error| error.to_string())?;
    delete_legacy_api_keys_for_pi_provider(
        provider_id,
        &LegacyApiKeyLogoutDependencies {
            owned_by_builtin: &|legacy_id| Ok(config.legacy_provider_key_owned_by_builtin(legacy_id)),
            delete_legacy: &|legacy_id| services.key_store.delete_key(legacy_id).map_err(|error| error.to_string()),
            mark_signed_out: &|legacy_id| {
                let marker = format!("aiden-internal:legacy-pi-signed-out:{legacy_id}");
                services.key_store.set_internal_key(&marker, "1", 1).map_err(|error| error.to_string())
            },
        },
    )?;
    Ok(services.env_api_key(provider_id).is_some())
}
