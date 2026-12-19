//! port-of: main/services/provider-key-policy.test.ts

use aiden_secrets::provider_key_policy::{
    can_use_stored_provider_key, provider_transition_needs_credential_access, same_provider_connection,
};
use aiden_secrets::provider_keys::ProviderConnection;

fn saved() -> ProviderConnection {
    ProviderConnection {
        id: "openai".to_owned(),
        kind: "openai".to_owned(),
        base_url: "https://api.openai.com/v1".to_owned(),
        needs_key: true,
    }
}

/// ts: only reuses a saved key for the same provider connection
#[test]
fn only_reuses_a_saved_key_for_the_same_provider_connection() {
    let saved = saved();
    let moved = ProviderConnection { base_url: "https://example.invalid/v1".to_owned(), ..saved.clone() };
    assert!(can_use_stored_provider_key(Some(&saved), &saved.clone()));
    assert!(same_provider_connection(Some(&saved), &saved.clone()));
    assert!(!can_use_stored_provider_key(Some(&saved), &moved));
    assert!(!same_provider_connection(Some(&saved), &moved));
    let other_kind = ProviderConnection { kind: "anthropic".to_owned(), ..saved.clone() };
    assert!(!can_use_stored_provider_key(Some(&saved), &other_kind));
    let keyless = ProviderConnection { needs_key: false, ..saved.clone() };
    assert!(!can_use_stored_provider_key(Some(&saved), &keyless));
    assert!(!can_use_stored_provider_key(None, &saved));
}

/// ts: keyless provider changes do not require a desktop secret store
#[test]
fn keyless_provider_changes_do_not_require_a_desktop_secret_store() {
    let saved = saved();
    let keyless = ProviderConnection { needs_key: false, ..saved.clone() };
    let moved = ProviderConnection { base_url: "http://127.0.0.1:1234/v1".to_owned(), ..keyless.clone() };
    assert!(!provider_transition_needs_credential_access(None, Some(&keyless)));
    assert!(!provider_transition_needs_credential_access(Some(&keyless), Some(&moved)));
    assert!(!provider_transition_needs_credential_access(Some(&keyless), None));
    assert!(provider_transition_needs_credential_access(Some(&saved), Some(&keyless)));
    assert!(provider_transition_needs_credential_access(Some(&keyless), Some(&saved)));
}
