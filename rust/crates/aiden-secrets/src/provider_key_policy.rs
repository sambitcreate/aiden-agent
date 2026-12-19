//! Port of `main/services/provider-key-policy.ts`: saved provider credentials stay bound to the
//! endpoint configuration that originally stored them, so a draft cannot redirect a key to a
//! different host through Test/Refresh before that endpoint is saved.

use crate::provider_keys::ProviderConnection;

/// `sameProviderConnection`.
pub fn same_provider_connection(saved: Option<&ProviderConnection>, draft: &ProviderConnection) -> bool {
    saved == Some(draft)
}

/// `canUseStoredProviderKey`.
pub fn can_use_stored_provider_key(saved: Option<&ProviderConnection>, draft: &ProviderConnection) -> bool {
    draft.needs_key && same_provider_connection(saved, draft)
}

/// `providerTransitionNeedsCredentialAccess`: keyless-to-keyless changes cannot expose, bind, or
/// rotate a provider secret.
pub fn provider_transition_needs_credential_access(
    previous: Option<&ProviderConnection>,
    current: Option<&ProviderConnection>,
) -> bool {
    previous.is_some_and(|connection| connection.needs_key) || current.is_some_and(|connection| connection.needs_key)
}
