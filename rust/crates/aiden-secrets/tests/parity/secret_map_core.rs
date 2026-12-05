//! port-of: main/services/secret-map-core.test.ts

use aiden_json::{Value, json};
use aiden_secrets::secret_map::{
    SecretEntryPair, bind_secret_entry_if_unbound, delete_secret_key_entry, delete_secret_key_family,
    move_secret_entry_pair_if_vacant, move_secret_entry_with_binding_if_vacant, normalize_secret_key_map,
    parse_secret_key_map, secret_key_entry, set_secret_key_entry, swap_secret_entry_pairs,
};
use aiden_testkit::assert_json_eq;

fn map_of(pairs: &[(&str, Value)]) -> Value {
    Value::Object(pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect())
}

/// ts: prototype-sensitive provider IDs round-trip as own secret-map entries
#[test]
fn prototype_sensitive_provider_ids_round_trip_as_own_secret_map_entries() {
    for provider_id in ["__proto__", "constructor", "toString"] {
        let mut map = normalize_secret_key_map(&json!({}));
        assert_eq!(secret_key_entry(&map, provider_id), None);

        set_secret_key_entry(&mut map, provider_id, &format!("ciphertext:{provider_id}"));
        let text = aiden_json::to_string(&Value::Object(map));
        let mut restarted = normalize_secret_key_map(&aiden_json::parse(&text).unwrap());

        let expected = format!("ciphertext:{provider_id}");
        assert_eq!(secret_key_entry(&restarted, provider_id), Some(expected.as_str()));
        assert!(delete_secret_key_entry(&mut restarted, provider_id));
        assert_eq!(secret_key_entry(&restarted, provider_id), None);
    }
}

/// ts: deleting a secret family removes descendant values and bindings only
#[test]
fn deleting_a_secret_family_removes_descendant_values_and_bindings_only() {
    let root = "web-search:tavily:api-key";
    let binding_prefix = "__binding__:";
    let pool_index = format!("{root}:pool-index");
    let orphaned_pool_key = format!("{root}:pool:orphaned-entry");
    let binding_only_orphan = format!("{root}:pool:binding-only-orphan");
    let similarly_named_key = format!("{root}-backup");
    let s = |v: &str| Value::from(v);
    let mut map = normalize_secret_key_map(&map_of(&[
        (root, s("encrypted-primary")),
        (&format!("{binding_prefix}{root}"), s("encrypted-primary-binding")),
        (&pool_index, s("encrypted-index")),
        (&format!("{binding_prefix}{pool_index}"), s("encrypted-index-binding")),
        (&orphaned_pool_key, s("encrypted-orphaned-key")),
        (&format!("{binding_prefix}{orphaned_pool_key}"), s("encrypted-orphaned-binding")),
        (&format!("{binding_prefix}{binding_only_orphan}"), s("encrypted-binding-only-orphan")),
        (&similarly_named_key, s("encrypted-backup")),
        (&format!("{binding_prefix}{similarly_named_key}"), s("encrypted-backup-binding")),
        ("unrelated", s("encrypted-unrelated")),
    ]));

    assert!(delete_secret_key_family(&mut map, root, binding_prefix).unwrap());
    assert_json_eq(
        &Value::Object(map.clone()),
        &map_of(&[
            (&similarly_named_key, s("encrypted-backup")),
            (&format!("{binding_prefix}{similarly_named_key}"), s("encrypted-backup-binding")),
            ("unrelated", s("encrypted-unrelated")),
        ]),
    );
    assert!(!delete_secret_key_family(&mut map, root, binding_prefix).unwrap());
}

/// ts: strict secret-map parsing rejects roots that a write must never replace
#[test]
fn strict_secret_map_parsing_rejects_roots_that_a_write_must_never_replace() {
    for value in [json!(null), json!([]), json!("ciphertext"), json!(1)] {
        let error = parse_secret_key_map(&value).unwrap_err();
        assert!(error.to_string().contains("Invalid encrypted secret map"), "{error}");
    }
    assert_json_eq(
        &Value::Object(parse_secret_key_map(&json!({ "provider": "ciphertext", "future": {} })).unwrap()),
        &json!({ "provider": "ciphertext", "future": {} }),
    );
}

/// ts: secret maps preserve unknown future entries without exposing them as ciphertext
#[test]
fn secret_maps_preserve_unknown_future_entries_without_exposing_them_as_ciphertext() {
    assert_json_eq(
        &Value::Object(normalize_secret_key_map(&json!({ "valid": "ciphertext", "invalid": {}, "empty": "" }))),
        &json!({ "valid": "ciphertext", "invalid": {}, "empty": "" }),
    );
    assert_eq!(
        secret_key_entry(&normalize_secret_key_map(&json!({ "future": { "ciphertext": "value" } })), "future"),
        None
    );
}

/// ts: bound credential pairs move to quarantine without losing ciphertext
#[test]
fn bound_credential_pairs_move_to_quarantine_without_losing_ciphertext() {
    let active = SecretEntryPair::new("provider", "binding:provider");
    let quarantine = SecretEntryPair::new("quarantine:provider", "quarantine-binding:provider");
    let mut map = normalize_secret_key_map(&json!({
        "provider": "encrypted-key-a",
        "binding:provider": "encrypted-binding-a",
    }));

    assert!(move_secret_entry_pair_if_vacant(&mut map, &active, &quarantine));
    assert_eq!(secret_key_entry(&map, &active.value_id), None);
    assert_eq!(secret_key_entry(&map, &quarantine.value_id), Some("encrypted-key-a"));
    assert_eq!(secret_key_entry(&map, &quarantine.binding_id), Some("encrypted-binding-a"));
}

/// ts: unbound legacy credentials move to quarantine without deleting ciphertext
#[test]
fn unbound_legacy_credentials_move_to_quarantine_without_deleting_ciphertext() {
    let quarantine = SecretEntryPair::new("quarantine:provider", "quarantine-binding:provider");
    let mut map = normalize_secret_key_map(&json!({ "provider": "encrypted-legacy-key" }));

    assert!(move_secret_entry_with_binding_if_vacant(&mut map, "provider", &quarantine, "encrypted-legacy-marker"));
    assert_eq!(secret_key_entry(&map, "provider"), None);
    assert_eq!(secret_key_entry(&map, &quarantine.value_id), Some("encrypted-legacy-key"));
    assert_eq!(secret_key_entry(&map, &quarantine.binding_id), Some("encrypted-legacy-marker"));
}

/// ts: an occupied quarantine never destroys an unbound legacy credential
#[test]
fn an_occupied_quarantine_never_destroys_an_unbound_legacy_credential() {
    let quarantine = SecretEntryPair::new("quarantine:provider", "quarantine-binding:provider");
    let mut map = normalize_secret_key_map(&json!({
        "provider": "encrypted-legacy-key",
        "quarantine:provider": "encrypted-quarantined-key",
        "quarantine-binding:provider": "encrypted-quarantined-binding",
    }));

    assert!(!move_secret_entry_with_binding_if_vacant(&mut map, "provider", &quarantine, "encrypted-legacy-marker"));
    assert_eq!(secret_key_entry(&map, "provider"), Some("encrypted-legacy-key"));
    assert_eq!(secret_key_entry(&map, &quarantine.value_id), Some("encrypted-quarantined-key"));
}

/// ts: a separate legacy slot remains available when bound-key quarantine is occupied
#[test]
fn a_separate_legacy_slot_remains_available_when_bound_key_quarantine_is_occupied() {
    let bound_quarantine = SecretEntryPair::new("quarantine:provider", "quarantine-binding:provider");
    let legacy_quarantine = SecretEntryPair::new("legacy-quarantine:provider", "legacy-quarantine-binding:provider");
    let mut map = normalize_secret_key_map(&json!({
        "provider": "encrypted-legacy-key",
        "quarantine:provider": "encrypted-bound-key",
        "quarantine-binding:provider": "encrypted-bound-binding",
    }));

    assert!(move_secret_entry_with_binding_if_vacant(
        &mut map,
        "provider",
        &legacy_quarantine,
        "encrypted-legacy-marker"
    ));
    assert_eq!(secret_key_entry(&map, &legacy_quarantine.value_id), Some("encrypted-legacy-key"));
    assert_eq!(secret_key_entry(&map, &bound_quarantine.value_id), Some("encrypted-bound-key"));
}

/// ts: a legacy secret gains a binding only when no binding record exists
#[test]
fn a_legacy_secret_gains_a_binding_only_when_no_binding_record_exists() {
    let mut map = normalize_secret_key_map(&json!({ "legacy": "encrypted-key" }));
    assert!(bind_secret_entry_if_unbound(&mut map, "legacy", "binding:legacy", "encrypted-binding"));
    assert_eq!(secret_key_entry(&map, "legacy"), Some("encrypted-key"));
    assert_eq!(secret_key_entry(&map, "binding:legacy"), Some("encrypted-binding"));

    assert!(!bind_secret_entry_if_unbound(&mut map, "legacy", "binding:legacy", "replacement-binding"));
    assert_eq!(secret_key_entry(&map, "binding:legacy"), Some("encrypted-binding"));
}

/// ts: binding migration leaves absent and future-shaped secret entries untouched
#[test]
fn binding_migration_leaves_absent_and_future_shaped_secret_entries_untouched() {
    let mut absent = normalize_secret_key_map(&json!({}));
    assert!(!bind_secret_entry_if_unbound(&mut absent, "legacy", "binding:legacy", "binding"));

    let mut future = normalize_secret_key_map(&json!({
        "legacy": "encrypted-key",
        "binding:legacy": { "version": 2 },
    }));
    assert!(!bind_secret_entry_if_unbound(&mut future, "legacy", "binding:legacy", "binding"));
    assert_json_eq(future.get("binding:legacy").unwrap(), &json!({ "version": 2 }));
}

/// ts: returning endpoints swap active and quarantined bound credentials atomically
#[test]
fn returning_endpoints_swap_active_and_quarantined_bound_credentials_atomically() {
    let active = SecretEntryPair::new("provider", "binding:provider");
    let quarantine = SecretEntryPair::new("quarantine:provider", "quarantine-binding:provider");
    let mut map = normalize_secret_key_map(&json!({
        "provider": "encrypted-key-c",
        "binding:provider": "encrypted-binding-c",
        "quarantine:provider": "encrypted-key-b",
        "quarantine-binding:provider": "encrypted-binding-b",
    }));

    assert!(swap_secret_entry_pairs(&mut map, &active, &quarantine));
    assert_eq!(secret_key_entry(&map, &active.value_id), Some("encrypted-key-b"));
    assert_eq!(secret_key_entry(&map, &active.binding_id), Some("encrypted-binding-b"));
    assert_eq!(secret_key_entry(&map, &quarantine.value_id), Some("encrypted-key-c"));
    assert_eq!(secret_key_entry(&map, &quarantine.binding_id), Some("encrypted-binding-c"));
}
