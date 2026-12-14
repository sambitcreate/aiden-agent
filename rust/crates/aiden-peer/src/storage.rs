//! Port of `main/services/peer-host-storage.ts`: atomic encrypted persistence for paired hosts.

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::registry::{PeerHostStorage, StoredPeerHost, parse_stored_peer_hosts};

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
        let validated = crate::registry::validate_stored_peer_hosts(&hosts)?;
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
