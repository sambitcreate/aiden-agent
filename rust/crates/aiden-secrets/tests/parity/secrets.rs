//! port-of: main/services/secrets.test.ts

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_core::Platform;
use aiden_secrets::provider_keys::{KeyMigration, ProviderKeyStore};
use aiden_secrets::{Cipher, SecureStorage, node_base64};
use aiden_testkit::TempRoot;

use crate::support::FakeSafeStorage;

const SENTINEL: &str = "sk-SENTINEL-provider-9f3c2a";
const IMAGE_SENTINEL: &str = "fal-SENTINEL-image-77d1e0";

struct Harness {
    _root: TempRoot,
    secrets: Arc<ProviderKeyStore>,
    safe_storage: Arc<FakeSafeStorage>,
    logged: Arc<Mutex<Vec<String>>>,
    user_data: PathBuf,
    file: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let root = TempRoot::new();
        let user_data = root.user_data();
        std::fs::create_dir_all(&user_data).unwrap();
        let safe_storage = FakeSafeStorage::new();
        let logged = Arc::new(Mutex::new(Vec::new()));
        let log = logged.clone();
        let secrets = ProviderKeyStore::new(&user_data, SecureStorage::new(Platform::Linux, safe_storage.clone()))
            .with_error_log(Arc::new(move |context, error| {
                log.lock().unwrap().push(format!("{context}\n{error}\n{error:?}"));
            }));
        let file = user_data.join("provider-keys.json");
        Self { _root: root, secrets: Arc::new(secrets), safe_storage, logged, user_data, file }
    }

    /// Every byte written under userData, for plaintext scans.
    fn disk_contents(&self) -> String {
        readdir(&self.user_data)
            .iter()
            .map(|name| std::fs::read_to_string(self.user_data.join(name)).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn log_text(&self) -> String {
        self.logged.lock().unwrap().join("\n")
    }

    fn get(&self, id: &str) -> Option<String> {
        self.secrets.get_key(id).map(|k| k.to_string())
    }

    fn provider(&self, id: &str, binding: &str) -> Option<String> {
        self.secrets.get_provider_key(id, binding).map(|k| k.to_string())
    }

    fn adopt(&self, id: &str, binding: &str) -> Option<String> {
        self.secrets.get_or_bind_legacy_provider_key(id, binding).map(|k| k.to_string())
    }
}

fn readdir(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn assert_no_plaintext(contents: &str, secret: &str) {
    assert!(!contents.contains(secret), "plaintext secret was written to disk");
    assert!(
        !contents.contains(&node_base64::encode(secret.as_bytes())),
        "base64-encoded plaintext secret was written to disk"
    );
}

fn stored_map(h: &Harness) -> aiden_json::Object {
    aiden_json::parse(&std::fs::read_to_string(&h.file).unwrap()).unwrap().as_object().unwrap().clone()
}

/// ts: a key round-trips through the encrypted store and survives a fresh service instance
#[test]
fn a_key_round_trips_through_the_encrypted_store_and_survives_a_fresh_service_instance() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::new();
    assert_eq!(h.get("openrouter"), None);
    assert!(!h.secrets.has_key("openrouter"));

    h.secrets.set_key("openrouter", SENTINEL).unwrap();

    assert_eq!(h.get("openrouter").as_deref(), Some(SENTINEL));
    assert_eq!(h.secrets.get_key_strict("openrouter").unwrap().as_deref().map(String::as_str), Some(SENTINEL));
    assert!(h.secrets.has_key("openrouter"));
    assert_no_plaintext(&h.disk_contents(), SENTINEL);
    // Only the published map remains; staged temp files are cleaned up.
    assert_eq!(readdir(&h.user_data), ["provider-keys.json"]);
    assert_eq!(std::fs::metadata(&h.file).unwrap().permissions().mode() & 0o777, 0o600);
    // A ciphertext that does not decrypt under the fake proves encryptString ran.
    let stored = stored_map(&h);
    let ciphertext = stored.get("openrouter").and_then(aiden_json::Value::as_str).unwrap();
    assert_ne!(String::from_utf8_lossy(&node_base64::decode(ciphertext)), SENTINEL);

    // A fresh service instance over the same userData reads it back.
    let fresh = ProviderKeyStore::new(&h.user_data, SecureStorage::new(Platform::Linux, h.safe_storage.clone()));
    assert_eq!(fresh.get_key("openrouter").as_deref().map(String::as_str), Some(SENTINEL));
}

/// ts: concurrent writes to different ids are serialized and none is lost
#[test]
fn concurrent_writes_to_different_ids_are_serialized_and_none_is_lost() {
    let h = Harness::new();
    let ids: Vec<String> = (0..8).map(|index| format!("provider-{index}")).collect();
    std::thread::scope(|scope| {
        for id in &ids {
            let secrets = h.secrets.clone();
            scope.spawn(move || secrets.set_key(id, &format!("{SENTINEL}-{id}")).unwrap());
        }
    });
    for id in &ids {
        assert_eq!(h.get(id), Some(format!("{SENTINEL}-{id}")));
    }
}

/// ts: when encryption is unavailable, saves are refused and no plaintext reaches disk
#[test]
fn when_encryption_is_unavailable_saves_are_refused_and_no_plaintext_reaches_disk() {
    let h = Harness::new();
    h.safe_storage.set_available(false);

    let expect_refused = |result: Result<(), aiden_secrets::SecretsError>| {
        let error = result.unwrap_err();
        assert!(error.to_string().contains("Cannot save the API key"), "{error}");
    };
    expect_refused(h.secrets.set_key("openrouter", SENTINEL));
    expect_refused(h.secrets.set_provider_key("openrouter", SENTINEL, "https://openrouter.ai/api/v1"));
    expect_refused(h.secrets.set_internal_key("aiden-internal:tts", SENTINEL, 1024));

    assert!(readdir(&h.user_data).is_empty());
    assert!(!h.secrets.has_key("openrouter"));
}

/// ts: a stored key cannot be read while encryption is unavailable, and reads recover afterwards
#[test]
fn a_stored_key_cannot_be_read_while_encryption_is_unavailable_and_reads_recover_afterwards() {
    let h = Harness::new();
    h.secrets.set_key("openrouter", SENTINEL).unwrap();
    h.safe_storage.set_available(false);

    assert_eq!(h.get("openrouter"), None);
    let error = h.secrets.get_key_strict("openrouter").unwrap_err();
    assert!(error.to_string().contains("Secure storage is unavailable"), "{error}");
    // The ciphertext is kept, so presence is still reported.
    assert!(h.secrets.has_key("openrouter"));
    assert_no_plaintext(&h.log_text(), SENTINEL);

    h.safe_storage.set_available(true);
    assert_eq!(h.get("openrouter").as_deref(), Some(SENTINEL));
}

/// ts: garbled ciphertext reads as absent for lenient callers and as an error for strict callers
#[test]
fn garbled_ciphertext_reads_as_absent_for_lenient_callers_and_as_an_error_for_strict_callers() {
    let h = Harness::new();
    h.secrets.set_key("openrouter", SENTINEL).unwrap();
    let mut stored = stored_map(&h);
    stored.insert("openrouter", aiden_json::Value::from(node_base64::encode(b"not-a-ciphertext")));
    std::fs::write(&h.file, aiden_json::to_string(&aiden_json::Value::Object(stored))).unwrap();

    assert_eq!(h.get("openrouter"), None);
    let error = h.secrets.get_key_strict("openrouter").unwrap_err();
    assert!(error.to_string().contains("decrypting the ciphertext"), "{error}");
    assert_eq!(h.provider("openrouter", "anything"), None);
    assert!(!h.logged.lock().unwrap().is_empty(), "the read failure is logged");
}

/// ts: reads that already ran still see a store replaced or removed behind the service
#[test]
fn reads_that_already_ran_still_see_a_store_replaced_or_removed_behind_the_service() {
    let h = Harness::new();
    h.secrets.set_key("openrouter", SENTINEL).unwrap();
    assert_eq!(h.get("openrouter").as_deref(), Some(SENTINEL));
    assert_eq!(h.get("openrouter").as_deref(), Some(SENTINEL));

    // Another writer (a restore, a second app instance) publishes a new map.
    let replacement = format!("{SENTINEL}-restored");
    let staged = h.user_data.join("provider-keys.json.restore");
    let ciphertext = node_base64::encode(&h.safe_storage.encrypt_string(&replacement).unwrap());
    std::fs::write(&staged, format!("{{\"openrouter\":\"{ciphertext}\"}}")).unwrap();
    std::fs::rename(&staged, &h.file).unwrap();
    assert_eq!(h.get("openrouter"), Some(replacement));

    std::fs::remove_file(&h.file).unwrap();
    assert_eq!(h.get("openrouter"), None);
    assert!(!h.secrets.has_key("openrouter"));
}

/// ts: a corrupt store (${label}) fails closed without being overwritten
#[test]
fn a_corrupt_store_label_fails_closed_without_being_overwritten() {
    for (_label, contents) in
        [("truncated JSON", "{\"openrouter\": \"dj".to_owned()), ("a JSON array", format!("[\"{SENTINEL}\"]"))]
    {
        let h = Harness::new();
        std::fs::write(&h.file, &contents).unwrap();

        assert_eq!(h.get("openrouter"), None);
        assert!(!h.secrets.has_key("openrouter"));
        assert!(h.secrets.get_key_strict("openrouter").is_err());
        // A write must not replace the unreadable map with a fresh one.
        assert!(h.secrets.set_key("anthropic", SENTINEL).is_err());
        assert_eq!(std::fs::read_to_string(&h.file).unwrap(), contents);
        assert_no_plaintext(&h.log_text(), SENTINEL);
    }
}

/// ts: a non-string entry is treated as absent rather than decrypted
#[test]
fn a_non_string_entry_is_treated_as_absent_rather_than_decrypted() {
    let h = Harness::new();
    std::fs::write(&h.file, r#"{"openrouter":{"future":"shape"}}"#).unwrap();
    assert_eq!(h.get("openrouter"), None);
    assert!(h.secrets.get_key_strict("openrouter").unwrap().is_none());
    assert!(!h.secrets.has_key("openrouter"));
}

/// ts: length bounds and a stale mutation guard refuse the write without touching disk
#[test]
fn length_bounds_and_a_stale_mutation_guard_refuse_the_write_without_touching_disk() {
    let h = Harness::new();
    let error = h.secrets.set_internal_key("aiden-internal:tts", &"x".repeat(17), 16).unwrap_err();
    assert!(error.to_string().contains("16 characters"), "{error}");
    let error = h.secrets.set_key_guarded("openrouter", SENTINEL, &|| false).unwrap_err();
    assert!(error.to_string().contains("no longer active"), "{error}");
    assert!(readdir(&h.user_data).is_empty());
}

/// ts: an image-generation slot and a chat provider slot never satisfy each other
#[test]
fn an_image_generation_slot_and_a_chat_provider_slot_never_satisfy_each_other() {
    let h = Harness::new();
    h.secrets.set_key("aiden-internal:image-gen:fal", IMAGE_SENTINEL).unwrap();
    h.secrets.set_provider_key("openrouter", SENTINEL, "https://openrouter.ai/api/v1").unwrap();

    assert_eq!(h.get("fal"), None);
    assert_eq!(h.provider("fal", "https://fal.run"), None);
    assert_eq!(h.get("aiden-internal:image-gen:openrouter"), None);
    assert_eq!(h.get("aiden-internal:image-gen:fal").as_deref(), Some(IMAGE_SENTINEL));
    assert_eq!(h.provider("openrouter", "https://openrouter.ai/api/v1").as_deref(), Some(SENTINEL));
}

/// ts: deleting a credential family removes its children only, at a colon boundary
#[test]
fn deleting_a_credential_family_removes_its_children_only_at_a_colon_boundary() {
    let h = Harness::new();
    h.secrets.set_key("aiden-internal:image-gen:fal", IMAGE_SENTINEL).unwrap();
    h.secrets.set_key("aiden-internal:image-gen:replicate", IMAGE_SENTINEL).unwrap();
    h.secrets.set_key("aiden-internal:image-generator", "unrelated-prefix-match").unwrap();
    h.secrets.set_provider_key("openrouter", SENTINEL, "https://openrouter.ai/api/v1").unwrap();
    h.secrets.set_key("open", "short-id").unwrap();

    h.secrets.delete_key_family("aiden-internal:image-gen").unwrap();
    h.secrets.delete_key_family("open").unwrap();

    assert!(!h.secrets.has_key("aiden-internal:image-gen:fal"));
    assert!(!h.secrets.has_key("aiden-internal:image-gen:replicate"));
    assert_eq!(h.get("aiden-internal:image-generator").as_deref(), Some("unrelated-prefix-match"));
    assert!(!h.secrets.has_key("open"));
    assert_eq!(h.provider("openrouter", "https://openrouter.ai/api/v1").as_deref(), Some(SENTINEL));
}

/// ts: a bound provider key is released only for its exact binding
#[test]
fn a_bound_provider_key_is_released_only_for_its_exact_binding() {
    let h = Harness::new();
    h.secrets.set_provider_key("custom", SENTINEL, "https://api.example.test/v1").unwrap();

    assert_eq!(h.provider("custom", "https://api.example.test/v1").as_deref(), Some(SENTINEL));
    assert_eq!(h.provider("custom", "https://attacker.example.test/v1"), None);
    assert_no_plaintext(&h.disk_contents(), "https://api.example.test/v1");

    h.secrets.delete_key("custom").unwrap();
    assert_eq!(h.provider("custom", "https://api.example.test/v1"), None);
    assert!(stored_map(&h).is_empty());
}

/// ts: an unbound key never satisfies a bound read until it is explicitly adopted once
#[test]
fn an_unbound_key_never_satisfies_a_bound_read_until_it_is_explicitly_adopted_once() {
    let h = Harness::new();
    h.secrets.set_key("context7", SENTINEL).unwrap();
    assert_eq!(h.provider("context7", "https://mcp.context7.com"), None);

    assert_eq!(h.adopt("context7", "https://mcp.context7.com").as_deref(), Some(SENTINEL));
    assert_eq!(h.provider("context7", "https://mcp.context7.com").as_deref(), Some(SENTINEL));
    // Once bound, a different endpoint can no longer adopt the key.
    assert_eq!(h.adopt("context7", "https://other.example.test"), None);
}

/// ts: quarantining an unbound legacy key hides it from every active read
#[test]
fn quarantining_an_unbound_legacy_key_hides_it_from_every_active_read() {
    let h = Harness::new();
    h.secrets.set_key("legacy", SENTINEL).unwrap();
    h.secrets.set_provider_key("bound", SENTINEL, "https://bound.example.test").unwrap();

    h.secrets.quarantine_unbound_provider_key("legacy").unwrap();
    h.secrets.quarantine_unbound_provider_key("bound").unwrap();

    assert_eq!(h.get("legacy"), None);
    assert_eq!(h.adopt("legacy", "https://x.example.test"), None);
    assert_eq!(h.provider("bound", "https://bound.example.test").as_deref(), Some(SENTINEL));
    assert_no_plaintext(&h.disk_contents(), SENTINEL);
}

/// ts: reconciling an endpoint rotation swaps the matching quarantined key back
#[test]
fn reconciling_an_endpoint_rotation_swaps_the_matching_quarantined_key_back() {
    let h = Harness::new();
    let first = "https://one.example.test";
    let second = "https://two.example.test";
    h.secrets.set_provider_key("custom", &format!("{SENTINEL}-one"), first).unwrap();

    h.secrets.reconcile_provider_key_quarantine("custom", Some(second)).unwrap();
    assert_eq!(h.provider("custom", first), None);
    assert_eq!(h.provider("custom", second), None);

    h.secrets.set_provider_key("custom", &format!("{SENTINEL}-two"), second).unwrap();
    h.secrets.reconcile_provider_key_quarantine("custom", Some(first)).unwrap();
    assert_eq!(h.provider("custom", first), Some(format!("{SENTINEL}-one")));
    assert_eq!(h.provider("custom", second), None);

    h.secrets.reconcile_provider_key_quarantine("custom", Some(second)).unwrap();
    assert_eq!(h.provider("custom", second), Some(format!("{SENTINEL}-two")));
}

/// ts: removing a provider drops its quarantined keys so re-adding the same ID starts keyless
#[test]
fn removing_a_provider_drops_its_quarantined_keys_so_re_adding_the_same_id_starts_keyless() {
    let h = Harness::new();
    let original = "https://one.example.test";
    let edited = "https://two.example.test";
    h.secrets.set_key("custom:lmstudio", &format!("{SENTINEL}-legacy")).unwrap();
    h.secrets.quarantine_unbound_provider_key("custom:lmstudio").unwrap();
    h.secrets.set_provider_key("custom:lmstudio", &format!("{SENTINEL}-bound"), original).unwrap();
    h.secrets.reconcile_provider_key_quarantine("custom:lmstudio", Some(edited)).unwrap();
    h.secrets.set_provider_key("custom:other", &format!("{SENTINEL}-other"), original).unwrap();

    h.secrets.delete_provider_key_with_quarantine("custom:lmstudio").unwrap();

    h.secrets.reconcile_provider_key_quarantine("custom:lmstudio", Some(original)).unwrap();
    assert_eq!(h.provider("custom:lmstudio", original), None);
    assert!(!h.secrets.has_key("custom:lmstudio"));
    let remaining: Vec<String> = stored_map(&h).keys().filter(|id| id.ends_with("custom:lmstudio")).cloned().collect();
    assert!(remaining.is_empty(), "no recovery copy of the removed provider's key survives");
    assert_eq!(h.provider("custom:other", original), Some(format!("{SENTINEL}-other")));
}

/// ts: alias migration moves and binds a key, and leaves the map untouched on conflict
#[test]
fn alias_migration_moves_and_binds_a_key_and_leaves_the_map_untouched_on_conflict() {
    let h = Harness::new();
    h.secrets.set_key("old-alias", SENTINEL).unwrap();
    let migration = |legacy: &str| KeyMigration {
        legacy_provider_id: legacy.to_owned(),
        provider_id: "new-id".to_owned(),
        binding: "https://new.example.test".to_owned(),
    };
    assert!(h.secrets.migrate_provider_keys_with_bindings(&[migration("old-alias")]).unwrap());
    assert_eq!(h.get("old-alias"), None);
    assert_eq!(h.provider("new-id", "https://new.example.test").as_deref(), Some(SENTINEL));

    h.secrets.set_key("second-alias", "other").unwrap();
    let before = std::fs::read_to_string(&h.file).unwrap();
    assert!(!h.secrets.migrate_provider_keys_with_bindings(&[migration("second-alias")]).unwrap());
    assert_eq!(std::fs::read_to_string(&h.file).unwrap(), before);
}

/// ts: clearAll removes every stored credential
#[test]
fn clear_all_removes_every_stored_credential() {
    let h = Harness::new();
    h.secrets.set_key("openrouter", SENTINEL).unwrap();
    h.secrets.set_key("aiden-internal:image-gen:fal", IMAGE_SENTINEL).unwrap();
    h.secrets.clear_all().unwrap();
    assert!(!h.secrets.has_key("openrouter"));
    assert!(!h.secrets.has_key("aiden-internal:image-gen:fal"));
    assert_no_plaintext(&h.disk_contents(), SENTINEL);
}
