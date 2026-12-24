//! Port of `main/services/peer-host-storage.ts`: atomic encrypted persistence for paired hosts.

use std::collections::HashSet;
use std::sync::Arc;

use aiden_json::Value;
use async_trait::async_trait;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::pairing::{PEER_MAX_CAPABILITIES, peer_record, peer_strings, peer_text};
use crate::registry::{PEER_MAX_SERVER_FEATURES, PeerHostStorage, StoredPeerHost};
use crate::routes::parse_peer_routes;
use crate::transport::{PeerTrust, validate_peer_trust};
use crate::types::{LOCAL_HOST_ID, MAX_PEER_HOSTS, host_identifier};

const MAX_CIPHERTEXT_CHARS: usize = 524_288;
const MAX_PLAINTEXT_BYTES: usize = 262_144;

/// On-disk encrypted envelope for the paired-device store (`PeerEncryptedDocument`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerEncryptedDocument {
    pub version: u32,
    pub ciphertext: Option<String>,
}

/// Abstract encrypted-document backing store.
#[async_trait]
pub trait PeerEncryptedDocumentStore: Send + Sync {
    async fn load(&self) -> Result<PeerEncryptedDocument, String>;
    async fn save(
        &self,
        value: PeerEncryptedDocument,
        is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String>;
}

/// Abstract credential cipher (`CredentialCipher`).
#[async_trait]
pub trait PeerCredentialCipher: Send + Sync {
    async fn is_encryption_available(&self) -> bool;
    async fn encrypt_string(&self, plaintext: &str) -> Result<Vec<u8>, String>;
    async fn decrypt_string(&self, ciphertext: &[u8]) -> Result<String, String>;
}

/// One atomic encrypted document avoids a registry/credential two-file commit gap (`EncryptedPeerHostStorage`).
pub struct EncryptedPeerHostStorage<S, C> {
    storage: S,
    cipher: C,
}

impl<S, C> EncryptedPeerHostStorage<S, C> {
    /// Creates an encrypted peer-host storage wrapper.
    pub fn new(storage: S, cipher: C) -> Self {
        Self { storage, cipher }
    }
}

#[async_trait]
impl<S, C> PeerHostStorage for EncryptedPeerHostStorage<S, C>
where
    S: PeerEncryptedDocumentStore,
    C: PeerCredentialCipher,
{
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        let document = self.storage.load().await?;
        if document.version != 1 {
            return Err("Unsupported paired-device store.".to_owned());
        }
        let Some(ciphertext) = document.ciphertext else {
            return Ok(Vec::new());
        };
        if ciphertext.len() > MAX_CIPHERTEXT_CHARS {
            return Err("Invalid paired-device store.".to_owned());
        }
        if !self.cipher.is_encryption_available().await {
            return Err("Unlock secure storage to access paired devices.".to_owned());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(ciphertext.as_bytes())
            .map_err(|_| "Invalid paired-device store.".to_owned())?;
        let serialized = self.cipher.decrypt_string(&bytes).await?;
        if serialized.len() > MAX_PLAINTEXT_BYTES {
            return Err("Paired-device store exceeds its limit.".to_owned());
        }
        let parsed: aiden_json::Value =
            aiden_json::parse(&serialized).map_err(|_| "Invalid paired-device store.".to_owned())?;
        parse_stored_peer_hosts(&parsed)
    }

    async fn assert_writable(&self) -> Result<(), String> {
        if !self.cipher.is_encryption_available().await {
            return Err("Unlock secure storage before pairing devices.".to_owned());
        }
        Ok(())
    }

    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        let validated = validate_stored_peer_hosts(&hosts)?;
        let value = serde_json::to_string(&validated).map_err(|e| e.to_string())?;
        if value.len() > MAX_PLAINTEXT_BYTES {
            return Err("Paired-device store exceeds its limit.".to_owned());
        }
        if !self.cipher.is_encryption_available().await {
            return Err("Unlock secure storage before pairing devices.".to_owned());
        }
        let encrypted = self.cipher.encrypt_string(&value).await?;
        let ciphertext = base64::engine::general_purpose::STANDARD.encode(encrypted);
        if let Some(check) = &is_current
            && !check()
        {
            return Err("Pairing was cancelled.".to_owned());
        }
        self.storage.save(PeerEncryptedDocument { version: 1, ciphertext: Some(ciphertext) }, is_current).await
    }
}

fn stored_peer_name(value: Option<&Value>) -> Result<String, String> {
    let text = value.and_then(Value::as_str).ok_or_else(|| "Invalid peer text.".to_owned())?;
    if text.is_empty() || text.chars().count() > 80 || text.chars().any(char::is_control) {
        return Err("Invalid peer text.".to_owned());
    }
    Ok(text.to_owned())
}

fn is_valid_credential(text: &str) -> bool {
    text.len() == 43 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Validates a serialized array of stored peer hosts (`parseStoredPeerHosts`).
pub fn parse_stored_peer_hosts(value: &Value) -> Result<Vec<StoredPeerHost>, String> {
    let Some(items) = value.as_array() else {
        return Err("Invalid paired-host registry.".to_owned());
    };
    if items.len() > MAX_PEER_HOSTS {
        return Err("Invalid paired-host registry.".to_owned());
    }
    let mut ids = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let record = peer_record(item)?;
        let id_str = record.get("id").and_then(Value::as_str).ok_or_else(|| "Invalid host identifier.".to_owned())?;
        let id = host_identifier(id_str)?;
        let enabled =
            record.get("enabled").and_then(Value::as_bool).ok_or_else(|| "Invalid paired-host identity.".to_owned())?;
        if ids.contains(&id) || id == LOCAL_HOST_ID {
            return Err("Invalid paired-host identity.".to_owned());
        }
        ids.insert(id.clone());

        let credential = peer_text(record.get("credential"), 43)?;
        if !is_valid_credential(&credential) {
            return Err("Invalid paired-host credential.".to_owned());
        }
        let trust = validate_peer_trust(&PeerTrust {
            endpoint: peer_text(record.get("endpoint"), 2048)?,
            server_spki_sha256: peer_text(record.get("serverSpkiSha256"), 51)?,
            ca_certificate_der_base64: match record.get("caCertificateDerBase64") {
                None | Some(Value::Null) => None,
                Some(v) => Some(peer_text(Some(v), 8192)?),
            },
        })?;
        let name = stored_peer_name(record.get("name"))?;
        let device_id_str =
            record.get("deviceId").and_then(Value::as_str).ok_or_else(|| "Invalid host identifier.".to_owned())?;
        let device_id = host_identifier(device_id_str)?;
        let capabilities = peer_strings(record.get("capabilities"), PEER_MAX_CAPABILITIES)?;
        let features = peer_strings(record.get("features"), PEER_MAX_SERVER_FEATURES)?;
        let routes = match record.get("routes") {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse_peer_routes(v)?),
        };
        let suppressed_routes = match record.get("suppressedRoutes") {
            None | Some(Value::Null) => None,
            Some(v) => Some(peer_strings(Some(v), 2)?),
        };
        out.push(StoredPeerHost {
            id,
            name,
            device_id,
            credential,
            enabled,
            endpoint: trust.endpoint,
            server_spki_sha256: trust.server_spki_sha256,
            ca_certificate_der_base64: trust.ca_certificate_der_base64,
            capabilities,
            features,
            routes,
            suppressed_routes,
        });
    }
    Ok(out)
}

/// Validates an already-typed `Vec<StoredPeerHost>` through the exact same parser rules.
pub fn validate_stored_peer_hosts(hosts: &[StoredPeerHost]) -> Result<Vec<StoredPeerHost>, String> {
    let val = aiden_json::to_value(hosts).map_err(|_| "Invalid paired-host registry.".to_owned())?;
    parse_stored_peer_hosts(&val)
}
