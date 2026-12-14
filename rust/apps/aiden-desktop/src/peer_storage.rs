//! Encrypted on-disk stores for paired computers, 1:1 with TS:
//! - `main/services/peer-host-service-main.ts`: `EncryptedPeerHostStorage` over
//!   `DataStore("paired-hosts.json", {version:1, ciphertext:null}, { maxBytes: 600000, fileMode: 0o600,
//!   rejectCorruptWrite, rejectUnsafeWrite, isSafe })` and `secureStorage`;
//! - `main/services/peer-intent-store-main.ts`: `peer-pending-requests.json` (`{ciphertext}`, 8 MiB,
//!   0600) holding `secureStorage.encryptString(JSON.stringify(intents))` in base64.
//!
//! Both files are written atomically by [`DataStore`] and encrypted with the same Electron-compatible
//! Safe Storage as provider keys, so the Electron app's files read here unchanged.
//!
//! Earlier Rust development builds wrote the same records in plaintext to `peer-hosts.json` and
//! `peer-intents.json`. The first load imports them into the encrypted store and then deletes them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_fs::{DataStore, DataStoreOptions};
use aiden_peer::storage::{
    EncryptedPeerHostStorage, PeerCredentialCipher, PeerEncryptedDocument, PeerEncryptedDocumentStore,
};
use aiden_peer::{BoundIntent, PeerHostStorage, PeerIntentStorage, StoredPeerHost};
use aiden_secrets::Cipher;
use async_trait::async_trait;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

/// `DataStore("paired-hosts.json", …)` (TS `getPeerHostRegistry`).
pub const PAIRED_HOSTS_FILE: &str = "paired-hosts.json";
/// `DataStore("peer-pending-requests.json", …)` (TS `getPeerIntentStore`).
pub const PEER_PENDING_REQUESTS_FILE: &str = "peer-pending-requests.json";
/// The plaintext file earlier Rust development builds kept paired computers in.
pub const LEGACY_PEER_HOSTS_FILE: &str = "peer-hosts.json";
/// The plaintext file earlier Rust development builds kept queued remote requests in.
pub const LEGACY_PEER_INTENTS_FILE: &str = "peer-intents.json";

const PAIRED_HOSTS_MAX_BYTES: u64 = 600_000;
const PENDING_REQUESTS_MAX_BYTES: u64 = 8 * 1024 * 1024;
const PRIVATE_FILE_MODE: u32 = 0o600;

/// `secureStorage` as the registry's `CredentialCipher`.
pub struct SecureStorageCipher(pub Arc<dyn Cipher>);

#[async_trait]
impl PeerCredentialCipher for SecureStorageCipher {
    async fn is_encryption_available(&self) -> bool {
        self.0.is_encryption_available()
    }

    async fn encrypt_string(&self, plaintext: &str) -> Result<Vec<u8>, String> {
        self.0.encrypt_string(plaintext).map_err(|error| error.to_string())
    }

    async fn decrypt_string(&self, ciphertext: &[u8]) -> Result<String, String> {
        self.0.decrypt_string(ciphertext).map(|plain| plain.as_str().to_owned()).map_err(|error| error.to_string())
    }
}

/// The `paired-hosts.json` document store (`store.load()` refusing a corrupt or unsafe file).
pub struct PairedHostsDocumentStore(DataStore<PeerEncryptedDocument>);

impl PairedHostsDocumentStore {
    /// `new DataStore<PeerEncryptedDocument>("paired-hosts.json", …)` under `user_data`.
    pub fn new(user_data: &Path) -> Self {
        let is_safe: aiden_fs::store::IsSafe = Arc::new(|value: &aiden_json::Value| {
            value.as_object().is_some_and(|record| {
                record.get("version").and_then(aiden_json::Value::as_i64) == Some(1)
                    && matches!(record.get("ciphertext"), Some(aiden_json::Value::Null | aiden_json::Value::String(_)))
            })
        });
        Self(DataStore::at(
            PAIRED_HOSTS_FILE,
            PeerEncryptedDocument { version: 1, ciphertext: None },
            user_data.to_path_buf(),
            DataStoreOptions {
                max_bytes: Some(PAIRED_HOSTS_MAX_BYTES),
                file_mode: Some(PRIVATE_FILE_MODE),
                reject_corrupt_write: true,
                reject_unsafe_write: true,
                is_safe: Some(is_safe),
                ..DataStoreOptions::default()
            },
        ))
    }
}

#[async_trait]
impl PeerEncryptedDocumentStore for PairedHostsDocumentStore {
    async fn load(&self) -> Result<PeerEncryptedDocument, String> {
        let value = self.0.load().map_err(|error| error.to_string())?;
        let corrupt = self.0.loaded_from_corrupt_file().map_err(|error| error.to_string())?;
        let unsafe_ = self.0.loaded_from_unsafe_file().map_err(|error| error.to_string())?;
        if corrupt || unsafe_ {
            return Err("Paired-device storage needs recovery.".to_owned());
        }
        Ok(value)
    }

    async fn save(
        &self,
        value: PeerEncryptedDocument,
        is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        let current = move || is_current.as_ref().is_none_or(|check| check());
        self.0.save(value, &current).map_err(|error| error.to_string())
    }
}

/// `peer-pending-requests.json`'s `{ ciphertext }` document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerIntentDocument {
    /// `secureStorage.encryptString(JSON.stringify(intents))` in base64, or `null`.
    pub ciphertext: Option<String>,
}

/// `getPeerIntentStore()`'s encrypted storage.
pub struct EncryptedPeerIntentStorage {
    disk: DataStore<PeerIntentDocument>,
    cipher: Arc<dyn Cipher>,
}

impl EncryptedPeerIntentStorage {
    /// `new DataStore("peer-pending-requests.json", { ciphertext: null }, …)` under `user_data`.
    pub fn new(user_data: &Path, cipher: Arc<dyn Cipher>) -> Self {
        let disk = DataStore::at(
            PEER_PENDING_REQUESTS_FILE,
            PeerIntentDocument { ciphertext: None },
            user_data.to_path_buf(),
            DataStoreOptions {
                max_bytes: Some(PENDING_REQUESTS_MAX_BYTES),
                file_mode: Some(PRIVATE_FILE_MODE),
                reject_corrupt_write: true,
                reject_unsafe_write: true,
                ..DataStoreOptions::default()
            },
        );
        Self { disk, cipher }
    }
}

#[async_trait]
impl PeerIntentStorage for EncryptedPeerIntentStorage {
    async fn load(&self) -> Result<Vec<BoundIntent>, String> {
        let recovery = || "Saved requests need recovery.".to_owned();
        let value = self.disk.load().map_err(|error| error.to_string())?;
        if self.disk.loaded_from_corrupt_file().map_err(|error| error.to_string())?
            || self.disk.loaded_from_unsafe_file().map_err(|error| error.to_string())?
        {
            return Err(recovery());
        }
        let Some(ciphertext) = value.ciphertext else {
            return Ok(Vec::new());
        };
        let bytes = base64::engine::general_purpose::STANDARD.decode(ciphertext.as_bytes()).map_err(|_| recovery())?;
        let plain = self.cipher.decrypt_string(&bytes).map_err(|error| error.to_string())?;
        serde_json::from_str::<Vec<BoundIntent>>(plain.as_str()).map_err(|error| error.to_string())
    }

    async fn save(&self, value: Vec<BoundIntent>) -> Result<(), String> {
        let serialized = serde_json::to_string(&value).map_err(|error| error.to_string())?;
        let encrypted = self.cipher.encrypt_string(&serialized).map_err(|error| error.to_string())?;
        let ciphertext = base64::engine::general_purpose::STANDARD.encode(encrypted);
        self.disk.save(PeerIntentDocument { ciphertext: Some(ciphertext) }, &|| true).map_err(|error| error.to_string())
    }
}

/// Reads a legacy plaintext file. `Ok(None)` when it does not exist; a file that cannot be parsed
/// still holds plaintext secrets, so it reads as empty and is deleted like an imported one.
fn read_legacy<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<Vec<T>>, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(Some(serde_json::from_str::<Vec<T>>(&raw).unwrap_or_default())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("Saved connections are temporarily unavailable.".to_owned()),
    }
}

fn remove_legacy(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// [`EncryptedPeerHostStorage`] that first imports the plaintext `peer-hosts.json` a development
/// build wrote, then deletes it. Hosts already in the encrypted store win over legacy ones.
pub struct DesktopPeerHostStorage {
    inner: EncryptedPeerHostStorage<PairedHostsDocumentStore, SecureStorageCipher>,
    legacy: PathBuf,
    migrated: tokio::sync::Mutex<bool>,
}

impl DesktopPeerHostStorage {
    /// The paired-computer store under `user_data`, encrypted with `cipher` (`secureStorage`).
    pub fn new(user_data: &Path, cipher: Arc<dyn Cipher>) -> Self {
        Self {
            inner: EncryptedPeerHostStorage::new(PairedHostsDocumentStore::new(user_data), SecureStorageCipher(cipher)),
            legacy: user_data.join(LEGACY_PEER_HOSTS_FILE),
            migrated: tokio::sync::Mutex::new(false),
        }
    }

    async fn migrate(&self) -> Result<(), String> {
        let mut done = self.migrated.lock().await;
        if *done {
            return Ok(());
        }
        if let Some(legacy) = read_legacy::<StoredPeerHost>(&self.legacy)? {
            let mut hosts = self.inner.load().await?;
            let before = hosts.len();
            for host in legacy {
                if !hosts.iter().any(|saved| saved.id == host.id) {
                    hosts.push(host);
                }
            }
            if hosts.len() != before {
                self.inner.save(hosts, None).await?;
            }
            remove_legacy(&self.legacy)?;
        }
        *done = true;
        Ok(())
    }
}

#[async_trait]
impl PeerHostStorage for DesktopPeerHostStorage {
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        self.migrate().await?;
        self.inner.load().await
    }

    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        self.migrate().await?;
        self.inner.save(hosts, is_current).await
    }

    async fn assert_writable(&self) -> Result<(), String> {
        self.inner.assert_writable().await
    }
}

/// [`EncryptedPeerIntentStorage`] that first imports the plaintext `peer-intents.json` a
/// development build wrote, then deletes it.
pub struct DesktopPeerIntentStorage {
    inner: EncryptedPeerIntentStorage,
    legacy: PathBuf,
    migrated: tokio::sync::Mutex<bool>,
}

impl DesktopPeerIntentStorage {
    /// The queued remote requests under `user_data`, encrypted with `cipher` (`secureStorage`).
    pub fn new(user_data: &Path, cipher: Arc<dyn Cipher>) -> Self {
        Self {
            inner: EncryptedPeerIntentStorage::new(user_data, cipher),
            legacy: user_data.join(LEGACY_PEER_INTENTS_FILE),
            migrated: tokio::sync::Mutex::new(false),
        }
    }

    async fn migrate(&self) -> Result<(), String> {
        let mut done = self.migrated.lock().await;
        if *done {
            return Ok(());
        }
        if let Some(legacy) = read_legacy::<BoundIntent>(&self.legacy)? {
            let mut intents = self.inner.load().await?;
            let before = intents.len();
            for intent in legacy {
                if !intents.contains(&intent) {
                    intents.push(intent);
                }
            }
            if intents.len() != before {
                self.inner.save(intents).await?;
            }
            remove_legacy(&self.legacy)?;
        }
        *done = true;
        Ok(())
    }
}

#[async_trait]
impl PeerIntentStorage for DesktopPeerIntentStorage {
    async fn load(&self) -> Result<Vec<BoundIntent>, String> {
        self.migrate().await?;
        self.inner.load().await
    }

    async fn save(&self, value: Vec<BoundIntent>) -> Result<(), String> {
        self.migrate().await?;
        self.inner.save(value).await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "test fixtures fail loudly")]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    const CREDENTIAL: &str = "Cq3xTn0pS8vYb2Lk5Wm9Rz1Hd7Fg4Ja6Ue0Io3Pt8Ny";

    fn spki() -> String {
        format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([3u8; 32]))
    }

    fn host(id: &str) -> StoredPeerHost {
        StoredPeerHost {
            id: id.to_owned(),
            name: "Studio".to_owned(),
            device_id: "device_a".to_owned(),
            credential: CREDENTIAL.to_owned(),
            enabled: true,
            endpoint: "https://studio.local:47820/api/aiden/v1".to_owned(),
            server_spki_sha256: spki(),
            ca_certificate_der_base64: None,
            capabilities: vec!["chat:read".to_owned()],
            features: Vec::new(),
            routes: None,
            suppressed_routes: None,
        }
    }

    fn cipher() -> Arc<dyn Cipher> {
        Arc::new(aiden_secrets::MemorySafeStorage::new(b"peer-storage-test"))
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(future)
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn paired_hosts_are_saved_encrypted_atomically_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let storage = DesktopPeerHostStorage::new(dir.path(), cipher());
        block_on(storage.save(vec![host("host_a")], None)).unwrap();
        let path = dir.path().join(PAIRED_HOSTS_FILE);
        let raw = std::fs::read_to_string(&path).unwrap();
        let document = aiden_json::parse(&raw).unwrap();
        assert_eq!(document.get("version").and_then(aiden_json::Value::as_i64), Some(1));
        assert!(document.get("ciphertext").and_then(aiden_json::Value::as_str).is_some());
        for plaintext in [CREDENTIAL, "device_a", "studio.local", "host_a"] {
            assert!(!raw.contains(plaintext), "{plaintext} must not be stored in plaintext");
        }
        assert_eq!(mode(&path), 0o600);
        let reopened = DesktopPeerHostStorage::new(dir.path(), cipher());
        assert_eq!(block_on(reopened.load()).unwrap(), vec![host("host_a")]);
        assert!(!dir.path().join(LEGACY_PEER_HOSTS_FILE).exists());
    }

    #[test]
    fn a_cancelled_pairing_is_refused_and_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let storage = DesktopPeerHostStorage::new(dir.path(), cipher());
        let error = block_on(storage.save(vec![host("host_a")], Some(Arc::new(|| false)))).unwrap_err();
        assert_eq!(error, "Pairing was cancelled.");
        assert!(!dir.path().join(PAIRED_HOSTS_FILE).exists());
        assert_eq!(block_on(storage.load()).unwrap(), Vec::new());
    }

    #[test]
    fn the_electron_apps_encrypted_paired_hosts_file_reads_unchanged() {
        // `paired-hosts.json` exactly as Electron writes it: DataStore's 2-space JSON around
        // `secureStorage.encryptString(JSON.stringify(hosts))` in base64, through the desktop's
        // Electron-compatible Safe Storage (test keyring, never the real Keychain).
        crate::providers::services::install_memory_keyring_for_test();
        let dir = tempfile::tempdir().unwrap();
        let secure: Arc<dyn Cipher> = Arc::new(crate::providers::services::secure_storage(
            &crate::providers::services::safe_storage_app_name(dir.path()),
            aiden_core::Platform::current(),
            &aiden_core::EnvSnapshot::default(),
        ));
        let ts_json = format!(
            r#"[{{"id":"host_e","name":"Electron Mac","deviceId":"device_e","credential":"{CREDENTIAL}","enabled":true,"endpoint":"https://studio.local:47820/api/aiden/v1","serverSpkiSha256":"{}","capabilities":["chat:read","chat:write"],"features":["peer-routes-v1"]}}]"#,
            spki()
        );
        let ciphertext = base64::engine::general_purpose::STANDARD.encode(secure.encrypt_string(&ts_json).unwrap());
        std::fs::write(
            dir.path().join(PAIRED_HOSTS_FILE),
            format!("{{\n  \"version\": 1,\n  \"ciphertext\": \"{ciphertext}\"\n}}"),
        )
        .unwrap();
        let storage = DesktopPeerHostStorage::new(dir.path(), secure);
        let hosts = block_on(storage.load()).unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].id, "host_e");
        assert_eq!(hosts[0].name, "Electron Mac");
        assert_eq!(hosts[0].credential, CREDENTIAL);
        assert_eq!(hosts[0].capabilities, vec!["chat:read".to_owned(), "chat:write".to_owned()]);
        assert_eq!(hosts[0].features, vec!["peer-routes-v1".to_owned()]);
    }

    #[test]
    fn plaintext_files_from_development_builds_are_imported_then_deleted() {
        let dir = tempfile::tempdir().unwrap();
        // An encrypted host already saved wins over a legacy record with the same id.
        let mut kept = host("host_a");
        kept.name = "Encrypted name".to_owned();
        block_on(DesktopPeerHostStorage::new(dir.path(), cipher()).save(vec![kept.clone()], None)).unwrap();
        let mut stale = host("host_a");
        stale.name = "Legacy name".to_owned();
        let legacy_hosts = dir.path().join(LEGACY_PEER_HOSTS_FILE);
        std::fs::write(&legacy_hosts, serde_json::to_string_pretty(&vec![stale, host("host_b")]).unwrap()).unwrap();
        let intent = BoundIntent {
            identity: "identity_a".to_owned(),
            intent: aiden_json::json!({ "hostId": "host_a", "text": "queued secret prompt" }),
        };
        let legacy_intents = dir.path().join(LEGACY_PEER_INTENTS_FILE);
        std::fs::write(&legacy_intents, serde_json::to_string_pretty(&vec![intent.clone()]).unwrap()).unwrap();

        let hosts = block_on(DesktopPeerHostStorage::new(dir.path(), cipher()).load()).unwrap();
        assert_eq!(hosts, vec![kept, host("host_b")]);
        assert!(!legacy_hosts.exists(), "the plaintext paired-host file is deleted after the import");
        let raw = std::fs::read_to_string(dir.path().join(PAIRED_HOSTS_FILE)).unwrap();
        assert!(!raw.contains(CREDENTIAL) && !raw.contains("host_b"));

        let intents = block_on(DesktopPeerIntentStorage::new(dir.path(), cipher()).load()).unwrap();
        assert_eq!(intents, vec![intent]);
        assert!(!legacy_intents.exists(), "the plaintext request file is deleted after the import");
        let path = dir.path().join(PEER_PENDING_REQUESTS_FILE);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("queued secret prompt"));
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn an_unreadable_store_needs_recovery_and_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let hosts_path = dir.path().join(PAIRED_HOSTS_FILE);
        std::fs::write(&hosts_path, "{not json").unwrap();
        let storage = DesktopPeerHostStorage::new(dir.path(), cipher());
        assert_eq!(block_on(storage.load()).unwrap_err(), "Paired-device storage needs recovery.");
        assert!(block_on(storage.save(vec![host("host_a")], None)).is_err());
        assert_eq!(std::fs::read_to_string(&hosts_path).unwrap(), "{not json");

        let unsafe_dir = tempfile::tempdir().unwrap();
        std::fs::write(unsafe_dir.path().join(PAIRED_HOSTS_FILE), r#"{"version":2,"ciphertext":null}"#).unwrap();
        let storage = DesktopPeerHostStorage::new(unsafe_dir.path(), cipher());
        assert_eq!(block_on(storage.load()).unwrap_err(), "Paired-device storage needs recovery.");

        let intents_path = dir.path().join(PEER_PENDING_REQUESTS_FILE);
        std::fs::write(&intents_path, r#"{"ciphertext":7}"#).unwrap();
        let intents = DesktopPeerIntentStorage::new(dir.path(), cipher());
        assert_eq!(block_on(intents.load()).unwrap_err(), "Saved requests need recovery.");
        assert!(block_on(intents.save(Vec::new())).is_err());
        assert_eq!(std::fs::read_to_string(&intents_path).unwrap(), r#"{"ciphertext":7}"#);
    }

    #[test]
    fn queued_requests_round_trip_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let intent = BoundIntent {
            identity: "identity_b".to_owned(),
            intent: aiden_json::json!({ "hostId": "host_b", "text": "private words" }),
        };
        block_on(DesktopPeerIntentStorage::new(dir.path(), cipher()).save(vec![intent.clone()])).unwrap();
        let path = dir.path().join(PEER_PENDING_REQUESTS_FILE);
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("private words") && !raw.contains("identity_b"));
        assert!(aiden_json::parse(&raw).unwrap().get("ciphertext").and_then(aiden_json::Value::as_str).is_some());
        assert_eq!(mode(&path), 0o600);
        assert_eq!(block_on(DesktopPeerIntentStorage::new(dir.path(), cipher()).load()).unwrap(), vec![intent]);
    }
}
