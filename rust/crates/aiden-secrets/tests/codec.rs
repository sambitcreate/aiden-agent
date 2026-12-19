//! Electron `safeStorage` codec and key-lookup behavior (not a TS port): the vectors in
//! `rust/parity/fixtures/provider-protocol/safe-storage-vectors.json` come from Node's OpenSSL
//! (`rust/tools/ts-fixtures/provider-protocol/safe-storage-vectors.mjs`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use aiden_core::{EnvSnapshot, Platform};
use aiden_json::Value;
use aiden_secrets::provider_keys::{ProviderConnection, ProviderKeyStore};
use aiden_secrets::safe_storage::{decrypt_with_key, derive_key, encrypt_with_key};
use aiden_secrets::{
    Cipher, ElectronSafeStorage, KeyLookup, LinuxBackend, MemoryKeyring, SafeStorage, SafeStorageKeyring,
    SafeStorageNames, SecretsError, SecureStorage, node_base64,
};
use aiden_testkit::TempRoot;

fn vectors() -> Vec<Value> {
    let text = aiden_testkit::repo_file("rust/parity/fixtures/provider-protocol/safe-storage-vectors.json");
    aiden_json::parse(&text).unwrap().get("vectors").and_then(Value::as_array).cloned().unwrap()
}

fn field<'a>(v: &'a Value, name: &str) -> &'a str {
    v.get(name).and_then(Value::as_str).unwrap()
}

#[test]
fn derives_keys_and_round_trips_every_fixture_vector_byte_for_byte() {
    let vectors = vectors();
    assert_eq!(vectors.len(), 15);
    for v in &vectors {
        let iterations = v.get("iterations").and_then(Value::as_f64).unwrap() as u32;
        let key = derive_key(field(v, "password").as_bytes(), iterations);
        let key_hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(key_hex, field(v, "keyHex"));
        let prefix: [u8; 3] = field(v, "prefix").as_bytes().try_into().unwrap();
        let encrypted = encrypt_with_key(&prefix, &key, field(v, "plaintext").as_bytes()).unwrap();
        assert_eq!(node_base64::encode(&encrypted), field(v, "ciphertextBase64"));
        let decrypted = decrypt_with_key(&key, &encrypted[3..]).unwrap();
        assert_eq!(decrypted.as_slice(), field(v, "plaintext").as_bytes());
    }
}

fn storage(platform: Platform, backend: LinuxBackend, keyring: Arc<MemoryKeyring>) -> ElectronSafeStorage {
    ElectronSafeStorage::new(platform, backend, SafeStorageNames::new("Aiden"), keyring)
}

#[test]
fn electron_storage_decrypts_the_vectors_with_the_stored_os_password() {
    for v in vectors() {
        let keyring = Arc::new(MemoryKeyring::new());
        keyring.insert(&SafeStorageNames::new("Aiden"), field(&v, "password").as_bytes());
        let (platform, backend) = match (field(&v, "platform"), field(&v, "prefix")) {
            ("darwin", _) => (Platform::MacOs, LinuxBackend::GnomeLibsecret),
            (_, "v11") => (Platform::Linux, LinuxBackend::GnomeLibsecret),
            _ => (Platform::Linux, LinuxBackend::BasicText),
        };
        let cipher = storage(platform, backend, keyring);
        let ciphertext = node_base64::decode(field(&v, "ciphertextBase64"));
        assert_eq!(cipher.decrypt_string(&ciphertext).unwrap().as_str(), field(&v, "plaintext"));
        // Writes use the platform's own prefix and read back.
        let written = cipher.encrypt_string(field(&v, "plaintext")).unwrap();
        assert_eq!(&written[..3], field(&v, "prefix").as_bytes());
        assert_eq!(cipher.decrypt_string(&written).unwrap().as_str(), field(&v, "plaintext"));
    }
}

#[test]
fn keychain_names_come_from_the_injected_app_name() {
    let names = SafeStorageNames::new("Aiden Agent");
    assert_eq!(names.keychain_service(), "Aiden Agent Safe Storage");
    assert_eq!(names.keychain_account(), "Aiden Agent Key");
    assert_eq!(names.libsecret_application(), "Aiden Agent");
    let keyring = Arc::new(MemoryKeyring::new());
    keyring.insert(&SafeStorageNames::new("Electron"), b"other-app");
    let cipher = ElectronSafeStorage::new(Platform::MacOs, LinuxBackend::BasicText, names, keyring.clone());
    assert!(!cipher.is_encryption_available(), "another app's item is never used");
}

#[test]
fn access_denied_fails_closed_never_creates_an_item_and_is_not_retried() {
    let keyring = Arc::new(MemoryKeyring::new());
    keyring.set_denied(true);
    let cipher = storage(Platform::MacOs, LinuxBackend::GnomeLibsecret, keyring.clone()).with_item_creation(true);
    let secure = SecureStorage::new(Platform::MacOs, Arc::new(cipher));
    assert!(!secure.is_encryption_available());
    let error = secure.encrypt_string("secret").unwrap_err();
    assert!(error.to_string().contains("Secure storage is unavailable"), "{error}");
    assert_eq!(keyring.adds(), 0);
    assert!(keyring.is_empty());
    assert!(!secure.is_encryption_available());
    assert_eq!(keyring.lookups(), 1, "a denial is remembered for the process");
}

#[test]
fn a_missing_item_is_not_created_by_default() {
    let keyring = Arc::new(MemoryKeyring::new());
    let cipher = storage(Platform::MacOs, LinuxBackend::GnomeLibsecret, keyring.clone());
    assert!(!cipher.is_encryption_available());
    assert_eq!(keyring.adds(), 0);
}

#[test]
fn opted_in_creation_stores_one_chromium_format_password() {
    let keyring = Arc::new(MemoryKeyring::new());
    let cipher = storage(Platform::MacOs, LinuxBackend::GnomeLibsecret, keyring.clone()).with_item_creation(true);
    let written = cipher.encrypt_string("secret").unwrap();
    assert_eq!(keyring.adds(), 1);
    let password = keyring.password(&SafeStorageNames::new("Aiden")).unwrap();
    assert_eq!(node_base64::decode(std::str::from_utf8(&password).unwrap()).len(), 16);
    // A second process with the same item reads the value back.
    let again = storage(Platform::MacOs, LinuxBackend::GnomeLibsecret, keyring.clone());
    assert_eq!(again.decrypt_string(&written).unwrap().as_str(), "secret");
    assert_eq!(keyring.adds(), 1);
}

/// A keyring whose first two lookups both finish before either caller can add an item.
struct RacingKeyring {
    items: MemoryKeyring,
    lookups: AtomicUsize,
    both: Barrier,
}

impl SafeStorageKeyring for RacingKeyring {
    fn find_password(&self, names: &SafeStorageNames) -> KeyLookup {
        let found = self.items.find_password(names);
        if self.lookups.fetch_add(1, Ordering::SeqCst) < 2 {
            self.both.wait();
        }
        found
    }
    fn add_password(&self, names: &SafeStorageNames, password: &[u8]) -> Result<(), SecretsError> {
        self.items.add_password(names, password)
    }
}

#[test]
fn two_storages_that_both_find_no_item_share_the_one_that_is_created() {
    let keyring =
        Arc::new(RacingKeyring { items: MemoryKeyring::new(), lookups: AtomicUsize::new(0), both: Barrier::new(2) });
    let open = || {
        let names = SafeStorageNames::new("Aiden");
        ElectronSafeStorage::new(Platform::MacOs, LinuxBackend::GnomeLibsecret, names, keyring.clone())
            .with_item_creation(true)
    };
    let (one, two) = (open(), open());
    let (from_one, from_two) = std::thread::scope(|scope| {
        let other = scope.spawn(|| two.encrypt_string("two").unwrap());
        (one.encrypt_string("one").unwrap(), other.join().unwrap())
    });
    assert_eq!(keyring.items.adds(), 1);
    assert_eq!(two.decrypt_string(&from_one).unwrap().as_str(), "one");
    assert_eq!(one.decrypt_string(&from_two).unwrap().as_str(), "two");
}

#[test]
fn kwallet_and_basic_text_are_unavailable_on_linux() {
    for backend in [LinuxBackend::Kwallet, LinuxBackend::Kwallet5, LinuxBackend::Kwallet6] {
        let keyring = Arc::new(MemoryKeyring::new());
        keyring.insert(&SafeStorageNames::new("Aiden"), b"pw");
        let cipher = storage(Platform::Linux, backend, keyring.clone());
        assert!(!cipher.is_encryption_available(), "{backend:?}");
        assert_eq!(keyring.lookups(), 0, "KWallet is never queried in v0.1 (D25)");
    }
    let basic = Arc::new(storage(Platform::Linux, LinuxBackend::BasicText, Arc::new(MemoryKeyring::new())));
    assert_eq!(basic.selected_storage_backend().as_deref(), Some("basic_text"));
    assert!(basic.is_encryption_available());
    assert!(!SecureStorage::new(Platform::Linux, basic).is_encryption_available(), "basic_text fails closed");
}

#[test]
fn linux_backend_selection_follows_the_desktop_session() {
    let env = |pairs: &[(&str, &str)]| EnvSnapshot::from_pairs(pairs.iter().copied());
    assert_eq!(
        LinuxBackend::select(&env(&[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")]), None),
        LinuxBackend::GnomeLibsecret
    );
    assert_eq!(
        LinuxBackend::select(&env(&[("XDG_CURRENT_DESKTOP", "KDE"), ("KDE_SESSION_VERSION", "6")]), None),
        LinuxBackend::Kwallet6
    );
    assert_eq!(LinuxBackend::select(&env(&[]), None), LinuxBackend::BasicText);
    assert_eq!(LinuxBackend::select(&env(&[("XDG_CURRENT_DESKTOP", "GNOME")]), Some("basic")), LinuxBackend::BasicText);
}

#[test]
fn unprefixed_and_foreign_prefixed_data_never_decrypts() {
    let keyring = Arc::new(MemoryKeyring::new());
    keyring.insert(&SafeStorageNames::new("Aiden"), b"pw");
    let cipher = storage(Platform::MacOs, LinuxBackend::GnomeLibsecret, keyring);
    assert!(cipher.decrypt_string(b"plain text value").is_err());
    let mut v11 = cipher.encrypt_string("x").unwrap();
    v11[2] = b'1';
    assert!(cipher.decrypt_string(&v11).is_err());
}

#[test]
fn provider_key_file_bytes_are_electron_safe_storage_compatible() {
    let vector = vectors()
        .into_iter()
        .find(|v| field(v, "platform") == "darwin" && field(v, "plaintext") == "sk-SENTINEL-provider-9f3c2a")
        .unwrap();
    let names = SafeStorageNames::new("Aiden Agent");
    let keyring = Arc::new(MemoryKeyring::new());
    keyring.insert(&names, field(&vector, "password").as_bytes());
    let root = TempRoot::new();
    let user_data = root.user_data();
    std::fs::create_dir_all(&user_data).unwrap();
    let cipher =
        ElectronSafeStorage::new(Platform::MacOs, LinuxBackend::GnomeLibsecret, names.clone(), keyring.clone());
    let store = ProviderKeyStore::new(&user_data, SecureStorage::new(Platform::MacOs, Arc::new(cipher)));
    let connection = ProviderConnection {
        id: "openai".to_owned(),
        kind: "openai".to_owned(),
        base_url: "https://api.openai.com/v1".to_owned(),
        needs_key: true,
    };

    store.save(&connection, field(&vector, "plaintext")).unwrap();

    assert_eq!(store.load(&connection).unwrap().to_string(), field(&vector, "plaintext"));
    let rotated = ProviderConnection { base_url: "https://api.openai.com/v2".to_owned(), ..connection.clone() };
    assert!(store.load(&rotated).is_none(), "a key is released only for its exact connection binding");

    let text = std::fs::read_to_string(user_data.join("provider-keys.json")).unwrap();
    assert!(!text.contains("sk-SENTINEL"), "no plaintext on disk");
    let map = aiden_json::parse(&text).unwrap();
    assert_eq!(
        map.get("openai").and_then(Value::as_str),
        Some(field(&vector, "ciphertextBase64")),
        "Electron's safeStorage ciphertext for the same Keychain password"
    );
    // The binding is encrypted the same way Electron writes it.
    let reader = ElectronSafeStorage::new(Platform::MacOs, LinuxBackend::GnomeLibsecret, names, keyring);
    let binding = map.get("__aiden_internal_provider_binding_v1__:openai").and_then(Value::as_str).unwrap();
    assert_eq!(reader.decrypt_string(&node_base64::decode(binding)).unwrap().as_str(), connection.binding());

    store.remove(&connection.id).unwrap();
    assert!(store.load(&connection).is_none());
    let remaining = aiden_json::parse(&std::fs::read_to_string(user_data.join("provider-keys.json")).unwrap()).unwrap();
    assert!(remaining.as_object().unwrap().is_empty(), "remove drops the key, its binding and quarantines");
}
