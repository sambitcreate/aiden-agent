//! port-of: main/services/pi-credential-store.test.ts

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::Platform;
use aiden_json::{Value, json};
use aiden_secrets::pi_store::{
    CredentialInfo, EncryptedPiCredentialStore, ImageCredentialView, Modifier, PiStoreOptions,
};
use aiden_secrets::{Cipher, SafeStorage, SecretsError, SecureStorage};
use aiden_testkit::{TempRoot, assert_json_eq};
use zeroize::Zeroizing;

use crate::support::Leases;

const CHAT_SENTINEL: &str = "sk-or-SENTINEL-chat-41b7";
const IMAGE_SENTINEL: &str = "fal-SENTINEL-image-9c21";

/// The wiring test's synthetic `safeStorage` (`v10` + bytes XOR 0x33).
#[derive(Default)]
struct XorStorage(std::sync::atomic::AtomicBool);

impl Cipher for XorStorage {
    fn is_encryption_available(&self) -> bool {
        !self.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, SecretsError> {
        Ok(b"v10".iter().copied().chain(value.bytes().map(|b| b ^ 0x33)).collect())
    }

    fn decrypt_string(&self, value: &[u8]) -> Result<Zeroizing<String>, SecretsError> {
        let bytes: Vec<u8> = value.iter().skip(3).map(|b| b ^ 0x33).collect();
        Ok(Zeroizing::new(String::from_utf8_lossy(&bytes).into_owned()))
    }
}

impl SafeStorage for XorStorage {
    fn selected_storage_backend(&self) -> Option<String> {
        Some("gnome_libsecret".to_owned())
    }
}

struct Harness {
    _root: TempRoot,
    store: EncryptedPiCredentialStore,
    storage: Arc<XorStorage>,
    leases: Arc<Leases>,
    user_data: PathBuf,
}

fn harness() -> Harness {
    let root = TempRoot::new();
    let user_data = root.user_data();
    std::fs::create_dir_all(&user_data).unwrap();
    let storage = Arc::new(XorStorage::default());
    let leases = Arc::new(Leases::default());
    let fence = leases.clone();
    let cipher = Arc::new(SecureStorage::new(Platform::Linux, storage.clone()));
    let options =
        PiStoreOptions::production(&user_data, cipher, Arc::new(move || fence.invalidate()), Arc::new(|_| {}));
    Harness { _root: root, store: EncryptedPiCredentialStore::new(options), storage, leases, user_data }
}

fn disk_contents(directory: &Path) -> String {
    let mut names: Vec<PathBuf> = std::fs::read_dir(directory).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    names.iter().map(|p| std::fs::read_to_string(p).unwrap()).collect::<Vec<_>>().join("\n")
}

fn chat_key() -> Modifier {
    Box::new(|_| Ok(json!({ "type": "api_key", "key": CHAT_SENTINEL }).as_object().cloned()))
}

fn image_key() -> Modifier {
    Box::new(|_| Ok(json!({ "type": "api_key", "key": IMAGE_SENTINEL }).as_object().cloned()))
}

/// ts: credentials persist encrypted in the userData credential file
#[test]
fn credentials_persist_encrypted_in_the_user_data_credential_file() {
    let h = harness();
    h.store.modify("openrouter", chat_key(), None).unwrap();

    let names: Vec<String> = std::fs::read_dir(&h.user_data)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["pi-provider-credentials.json"]);
    assert!(!disk_contents(&h.user_data).contains(CHAT_SENTINEL), "plaintext secret was written to disk");
    assert_json_eq(
        &Value::Object(h.store.read("openrouter", None).unwrap().unwrap()),
        &json!({ "type": "api_key", "key": CHAT_SENTINEL }),
    );
}

/// ts: unavailable OS encryption refuses writes and reads without leaking the key
#[test]
fn unavailable_os_encryption_refuses_writes_and_reads_without_leaking_the_key() {
    let h = harness();
    h.store.modify("openrouter", chat_key(), None).unwrap();
    let before = disk_contents(&h.user_data);
    h.storage.0.store(true, std::sync::atomic::Ordering::SeqCst);

    let error = h.store.modify("anthropic", chat_key(), None).unwrap_err();
    assert!(error.to_string().contains("Secure storage is unavailable") && !error.to_string().contains(CHAT_SENTINEL));
    let error = h.store.read("openrouter", None).unwrap_err();
    assert!(error.to_string().contains("Secure storage is unavailable"), "{error}");
    assert_eq!(disk_contents(&h.user_data), before);
}

/// ts: image-generation writes leave Bot authority intact while chat credential changes fence it
#[test]
fn image_generation_writes_leave_bot_authority_intact_while_chat_credential_changes_fence_it() {
    let h = harness();
    let images = ImageCredentialView::new(h.store.clone());
    let start = h.leases.revision();

    images.modify("fal", image_key(), None).unwrap();
    images.delete("fal", None).unwrap();
    assert_eq!(h.leases.revision(), start);

    h.store.modify("openrouter", chat_key(), None).unwrap();
    let after_login = h.leases.revision();
    assert!(after_login > start, "a chat key change invalidates Bot runtime authority");

    // Re-saving the same API key is not a grant change.
    h.store.modify("openrouter", chat_key(), None).unwrap();
    assert_eq!(h.leases.revision(), after_login);
}

/// ts: image keys and chat keys share the file but never authorize each other
#[test]
fn image_keys_and_chat_keys_share_the_file_but_never_authorize_each_other() {
    let h = harness();
    let images = ImageCredentialView::new(h.store.clone());
    images.modify("fal", image_key(), None).unwrap();
    h.store.modify("openrouter", chat_key(), None).unwrap();

    assert_eq!(h.store.read("fal", None).unwrap(), None);
    assert_eq!(images.read("openrouter", None).unwrap(), None);
    assert_eq!(
        images.list(None).unwrap(),
        vec![CredentialInfo { provider_id: "fal".to_owned(), credential_type: "api_key".to_owned() }]
    );
    assert_json_eq(
        &Value::Object(images.read("fal", None).unwrap().unwrap()),
        &json!({ "type": "api_key", "key": IMAGE_SENTINEL }),
    );
    let contents = disk_contents(&h.user_data);
    assert!(!contents.contains(IMAGE_SENTINEL), "plaintext image secret written to disk");
    assert!(!contents.contains(CHAT_SENTINEL), "plaintext chat secret written to disk");
}
