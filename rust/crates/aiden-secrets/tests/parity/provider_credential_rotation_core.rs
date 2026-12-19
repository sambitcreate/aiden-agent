//! port-of: main/services/provider-credential-rotation-core.test.ts

use std::cell::RefCell;

use aiden_json::{Value, json, parse};
use aiden_secrets::SecureStorage;
use aiden_secrets::provider_credential_rotation::{
    JOURNAL_KEY, MAX_PROVIDER_CREDENTIAL_ROTATION_JOURNAL_LENGTH, PendingProviderCredentialRotation,
    ProviderCredentialRotation, ProviderCredentialState, assert_provider_credential_length,
    credential_after_provider_rotation, normalize_provider_credential_input,
    parse_pending_provider_credential_rotation, provider_credential_state,
    serialize_pending_provider_credential_rotation,
};
use aiden_secrets::provider_keys::{ProviderConnection, ProviderKeyStore};

use crate::support::FakeSafeStorage;

fn previous() -> ProviderConnection {
    ProviderConnection {
        id: "custom-provider".to_owned(),
        kind: "openai".to_owned(),
        base_url: "https://old.example/v1".to_owned(),
        needs_key: true,
    }
}

fn at(base_url: &str) -> ProviderConnection {
    ProviderConnection { base_url: base_url.to_owned(), ..previous() }
}

fn target() -> ProviderConnection {
    at("https://new.example/v1")
}

fn pending() -> PendingProviderCredentialRotation {
    PendingProviderCredentialRotation {
        provider_id: previous().id,
        previous: Some(previous()),
        target: Some(target()),
        previous_key: Some("old-key".to_owned()),
        target_key: Some("new-key".to_owned()),
    }
}

fn encoded(pending: &PendingProviderCredentialRotation) -> Value {
    parse(&serialize_pending_provider_credential_rotation(pending).unwrap()).unwrap()
}

fn assert_invalid(value: &Value) {
    let error = parse_pending_provider_credential_rotation(value).unwrap_err().to_string();
    assert!(error.contains("Invalid pending provider credential rotation"), "{error}");
}

/// ts: provider credential rotation chooses the key bound to the committed endpoint
#[test]
fn provider_credential_rotation_chooses_the_key_bound_to_the_committed_endpoint() {
    assert_eq!(credential_after_provider_rotation(&pending(), Some(&previous())), Some("old-key"));
    assert_eq!(credential_after_provider_rotation(&pending(), Some(&target())), Some("new-key"));
    assert_eq!(credential_after_provider_rotation(&pending(), Some(&at("https://third.example/v1"))), None);
}

/// ts: a provider rotation journal skipped by a later edit converges without reusing a stale key
#[test]
fn a_provider_rotation_journal_skipped_by_a_later_edit_converges_without_reusing_a_stale_key() {
    assert_eq!(credential_after_provider_rotation(&pending(), Some(&at("https://later.example/v1"))), None);
}

/// ts: a failed first provider save discards its staged credential
#[test]
fn a_failed_first_provider_save_discards_its_staged_credential() {
    let first = PendingProviderCredentialRotation { previous: None, previous_key: None, ..pending() };
    assert_eq!(credential_after_provider_rotation(&first, None), None);
}

/// ts: an interrupted provider removal restores or deletes the key from config authority
#[test]
fn an_interrupted_provider_removal_restores_or_deletes_the_key_from_config_authority() {
    let removal = PendingProviderCredentialRotation { target: None, target_key: None, ..pending() };
    assert_eq!(credential_after_provider_rotation(&removal, Some(&previous())), Some("old-key"));
    assert_eq!(credential_after_provider_rotation(&removal, None), None);
    assert_eq!(parse_pending_provider_credential_rotation(&encoded(&removal)).unwrap(), removal);
}

/// ts: pending provider credential rotations are strictly bounded and parsed
#[test]
fn pending_provider_credential_rotations_are_strictly_bounded_and_parsed() {
    let with = |path: &[&str], value: Value| {
        let mut record = encoded(&pending());
        let mut slot = &mut record;
        for key in path {
            slot = slot.as_object_mut().unwrap().get_mut(key).unwrap();
        }
        *slot = value;
        record
    };
    assert_eq!(parse_pending_provider_credential_rotation(&encoded(&pending())).unwrap(), pending());
    assert_invalid(&with(&["target", "id"], json!("other")));
    // `providerConnectionSnapshot`: an extra field never survives a parse.
    let mut noisy = encoded(&pending());
    let record = noisy.as_object_mut().unwrap().get_mut("target").unwrap().as_object_mut().unwrap();
    record.insert("ignored", Value::from(true));
    assert_eq!(parse_pending_provider_credential_rotation(&noisy).unwrap().target, Some(target()));
    assert_invalid(&with(&["target", "baseUrl"], Value::from(format!("https://example.test/{}", "x".repeat(4_096)))));
    assert_invalid(&with(&["targetKey"], Value::from("x".repeat(1_048_577))));
}

/// ts: an offline endpoint edit quarantines rather than rebinds the old key
#[test]
fn an_offline_endpoint_edit_quarantines_rather_than_rebinds_the_old_key() {
    assert_eq!(provider_credential_state(true, None), ProviderCredentialState { previous_key: None, mismatched: true });
    let bound = "key-bound-to-current-endpoint".to_owned();
    assert_eq!(
        provider_credential_state(true, Some(bound.clone())),
        ProviderCredentialState { previous_key: Some(bound), mismatched: false }
    );
}

/// ts: direct provider key writes share the durable rotation-journal bound
#[test]
fn direct_provider_key_writes_share_the_durable_rotation_journal_bound() {
    assert_eq!(normalize_provider_credential_input("  key  ").unwrap().as_deref(), Some("key"));
    assert_eq!(normalize_provider_credential_input("   ").unwrap(), None);
    let error = normalize_provider_credential_input("CANARY_SECRET\nSECOND").unwrap_err().to_string();
    assert!(error.contains("control characters") && !error.contains("CANARY_SECRET"), "{error}");
    let too_long = "x".repeat(1_048_577);
    let error = normalize_provider_credential_input(&too_long).unwrap_err().to_string();
    assert!(error.contains("cannot exceed 1048576 characters"), "{error}");
    assert_provider_credential_length(&"x".repeat(1_048_576)).unwrap();
    let error = assert_provider_credential_length(&too_long).unwrap_err().to_string();
    assert!(error.contains("cannot exceed 1048576 characters"), "{error}");
}

/// ts: the durable rotation journal fits two independently maximum-size keys
#[test]
fn the_durable_rotation_journal_fits_two_independently_maximum_size_keys() {
    let maximum = "x".repeat(1_048_576);
    let largest = PendingProviderCredentialRotation {
        previous_key: Some(maximum.clone()),
        target_key: Some(maximum),
        ..pending()
    };
    let text = serialize_pending_provider_credential_rotation(&largest).unwrap();
    assert!(text.len() > 1_048_576);
    assert!(text.len() <= MAX_PROVIDER_CREDENTIAL_ROTATION_JOURNAL_LENGTH);
    assert_eq!(parse_pending_provider_credential_rotation(&parse(&text).unwrap()).unwrap(), largest);
}

/// The journaled save over the real encrypted store: a failed config write keeps both keys
/// recoverable, and the next reconciliation follows the configuration on disk. The TS wrapper
/// (`provider-credential-rotation.ts`) has no test of its own.
#[test]
fn an_interrupted_save_converges_to_the_connection_on_disk() {
    for committed in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let storage = SecureStorage::new(aiden_core::Platform::Linux, FakeSafeStorage::new());
        let keys = ProviderKeyStore::new(directory.path(), storage);
        let disk = RefCell::new(Some(previous()));
        let config = |_: &str| Ok(disk.borrow().clone());
        let rotation = ProviderCredentialRotation::new();
        keys.save(&previous(), "old-key").unwrap();

        let error = rotation
            .save(&keys, &config, &target(), Some("new-key"), &mut || {
                if committed {
                    *disk.borrow_mut() = Some(target());
                }
                Err("disk full".to_owned())
            })
            .unwrap_err();
        assert_eq!(error, "disk full");
        assert!(keys.load(&previous()).is_none(), "the rotated endpoint never sees the old key early");
        assert!(keys.has_key(JOURNAL_KEY));

        rotation.reconcile(&keys, &config).unwrap();
        assert!(!keys.has_key(JOURNAL_KEY));
        let load = |connection: &ProviderConnection| keys.load(connection).map(|key| key.to_string());
        if committed {
            assert_eq!(load(&target()).as_deref(), Some("new-key"));
            assert_eq!(load(&previous()), None);
        } else {
            assert_eq!(load(&previous()).as_deref(), Some("old-key"));
            assert_eq!(load(&target()), None);
        }
    }
}
