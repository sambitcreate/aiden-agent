//! A stored key without a known shape stays out of command output and errors while it is stored.

use std::sync::Arc;

use aiden_core::Platform;
use aiden_json::{Value, json};
use aiden_secrets::pi_store::{EncryptedPiCredentialStore, PiStoreOptions};
use aiden_secrets::provider_keys::{ProviderConnection, ProviderKeyStore};
use aiden_secrets::{MemorySafeStorage, SecureStorage};
use aiden_shared::command_output::redact_command_output_line;
use aiden_shared::redaction::redact_diagnostic_text;
use aiden_testkit::TempRoot;

fn storage() -> SecureStorage {
    SecureStorage::new(Platform::MacOs, Arc::new(MemorySafeStorage::new(b"stored-secret-masking")))
}

/// Neither a command's output nor an error shows `key`.
fn is_masked(key: &str) -> bool {
    let command = redact_command_output_line(&format!("the key is {key} today\n"));
    let error = redact_diagnostic_text(&format!("401 no such account: {key}"));
    assert_eq!(command.contains(key), error.contains(key), "{command} / {error}");
    !command.contains(key)
}

#[test]
fn a_saved_provider_or_voice_key_is_masked_until_it_is_replaced_or_removed() {
    let root = TempRoot::new();
    let connection = ProviderConnection {
        id: "custom:gateway".to_owned(),
        kind: "openai".to_owned(),
        base_url: "https://gateway.example/v1".to_owned(),
        needs_key: true,
    };
    ProviderKeyStore::new(root.user_data(), storage()).save(&connection, "walnut-river-twelve-lamps").unwrap();
    assert!(is_masked("walnut-river-twelve-lamps"), "saving masks it");

    let store = ProviderKeyStore::new(root.user_data(), storage());
    store.save(&connection, "velvet-comet-eleven-doors").unwrap();
    assert!(!is_masked("walnut-river-twelve-lamps"), "the replaced key is not masked any more");
    assert!(is_masked("velvet-comet-eleven-doors"));
    assert!(!is_masked("https://gateway.example/v1"), "the connection a key belongs to is not a secret");

    store.set_internal_key("aiden-internal:tts-api-key", "marble-heron-thirty-cups", 512).unwrap();
    assert!(is_masked("marble-heron-thirty-cups"));
    store.delete_key("aiden-internal:tts-api-key").unwrap();
    assert!(!is_masked("marble-heron-thirty-cups"));
    store.remove(&connection.id).unwrap();
    assert!(!is_masked("velvet-comet-eleven-doors"));
}

/// rust-only: replacing a key leaves no moment in which neither the old nor the new one is masked.
#[test]
fn a_key_that_is_being_replaced_and_its_successor_are_both_masked() {
    let root = TempRoot::new();
    let id = "web-search:brave:api-key";
    ProviderKeyStore::new(root.user_data(), storage()).set_key(id, "copper-lantern-six-boats").unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = {
        let seen = Arc::clone(&seen);
        Arc::new(move || {
            seen.lock().unwrap().push((is_masked("copper-lantern-six-boats"), is_masked("silver-otter-ten-bridges")));
        })
    };
    let store = ProviderKeyStore::new(root.user_data(), storage()).with_publish_hook(hook);
    store.set_key(id, "silver-otter-ten-bridges").unwrap();
    assert_eq!(*seen.lock().unwrap(), [(true, true); 2], "before and after the file is replaced");
    assert!(!is_masked("copper-lantern-six-boats"));
    assert!(is_masked("silver-otter-ten-bridges"));
}

#[test]
fn a_key_that_another_process_changed_is_masked_as_soon_as_it_is_read() {
    let root = TempRoot::new();
    let file = root.user_data().join("provider-keys.json");
    let store = ProviderKeyStore::new(root.user_data(), storage());
    store.set_key("web-search:brave:api-key", "pebble-tiger-seven-ropes").unwrap();
    let first = std::fs::read(&file).unwrap();
    store.set_key("web-search:brave:api-key", "cotton-badger-nine-wheels").unwrap();

    // The file another Aiden process wrote.
    std::fs::write(&file, &first).unwrap();
    assert!(store.has_key("web-search:brave:api-key"));
    assert!(!is_masked("cotton-badger-nine-wheels"));
    assert_eq!(store.get_key("web-search:brave:api-key").unwrap().as_str(), "pebble-tiger-seven-ropes");
    assert!(is_masked("pebble-tiger-seven-ropes"));
    std::fs::remove_file(&file).unwrap();
    assert!(!store.has_key("web-search:brave:api-key"));
    assert!(!is_masked("pebble-tiger-seven-ropes"));
}

#[test]
fn a_sign_in_or_image_key_is_masked_until_sign_out() {
    let root = TempRoot::new();
    let file = root.user_data().join("pi-provider-credentials.json");
    let store = || EncryptedPiCredentialStore::new(PiStoreOptions::new(&file, Arc::new(storage())));
    let save = |id: &str, credential: Value| {
        let credential = credential.as_object().unwrap().clone();
        store().modify(id, Box::new(move |_| Ok(Some(credential))), None).unwrap();
    };
    save("aiden-internal:image-gen:fal", json!({ "type": "api_key", "key": "lantern-goose-eight-forks" }));
    assert!(is_masked("lantern-goose-eight-forks"));

    let session = |access: &str| json!({ "type": "oauth", "access": access, "refresh": "thistle-panda-sixty-coins", "expires": 1, "accountId": "acct-willow-meadow-42" });
    save("openai-codex", session("ginger-moose-fifty-kites"));
    save("openai-codex", session("saffron-koala-forty-tents"));
    assert!(!is_masked("ginger-moose-fifty-kites"), "a refresh replaces the token");
    assert!(is_masked("saffron-koala-forty-tents") && is_masked("thistle-panda-sixty-coins"));
    assert!(!is_masked("acct-willow-meadow-42"));

    store().delete("openai-codex", None).unwrap();
    assert!(!is_masked("saffron-koala-forty-tents") && !is_masked("thistle-panda-sixty-coins"));
    assert!(is_masked("lantern-goose-eight-forks"), "the other entry stays masked");
    store().delete("aiden-internal:image-gen:fal", None).unwrap();
    assert!(!is_masked("lantern-goose-eight-forks"));
}
