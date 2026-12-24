//! In-memory HMAC-keyed credential verification cache and in-flight scrypt derivation coalescer
//! (`main/services/aiden-remote-state.ts`, origin/main `#1115`).
//!
//! Never stores raw credentials. Every cached entry binds `device_id`, `credential_salt`,
//! `credential_digest`, and `credential` under a per-process 32-byte random HMAC-SHA256 key, and
//! is evicted synchronously on `begin_revocation` (before revocation is acknowledged) as well as
//! whenever the live [`StateDocument`] changes.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use indexmap::IndexMap;
use sha2::{Digest as _, Sha256};
use tokio::sync::watch;

use super::document::{MAX_RETAINED_DEVICES, StateDocument, StoredDevice};
use crate::HostResult;

const IPAD: u8 = 0x36;
const OPAD: u8 = 0x5c;

fn hmac_sha256(key: &[u8; 32], parts: &[&[u8]]) -> [u8; 32] {
    let mut ipad_block = [IPAD; 64];
    let mut opad_block = [OPAD; 64];
    for (idx, byte) in key.iter().enumerate() {
        ipad_block[idx] ^= byte;
        opad_block[idx] ^= byte;
    }
    let mut inner = Sha256::new();
    inner.update(ipad_block);
    for part in parts {
        inner.update(part);
    }
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad_block);
    outer.update(inner_hash);
    outer.finalize().into()
}

struct CachedCredential {
    credential_salt: String,
    credential_digest: String,
    tag: [u8; 32],
}

type DerivationResult = Option<HostResult<Vec<u8>>>;

pub(super) enum DerivationClaim {
    /// Caching/coalescing is disabled (no unpredictable process key available); derive directly.
    Bypass,
    Join(watch::Receiver<DerivationResult>),
    Lead {
        key: String,
        sender: watch::Sender<DerivationResult>,
    },
}

/// Bounded per-registry HMAC credential cache + in-flight scrypt coalescer.
///
/// When `key` is `None` (no cryptographic randomness available at construction), caching and
/// coalescing are disabled rather than falling back to a predictable key.
pub(super) struct AuthDigestCache {
    key: Option<[u8; 32]>,
    verified: Mutex<IndexMap<String, CachedCredential>>,
    in_flight: Mutex<HashMap<String, watch::Receiver<DerivationResult>>>,
}

impl AuthDigestCache {
    pub(super) fn new(random_key: Option<Vec<u8>>) -> Self {
        let key = random_key.and_then(|bytes| {
            if bytes.len() >= 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(&bytes[..32]);
                Some(key)
            } else {
                None
            }
        });
        Self { key, verified: Mutex::new(IndexMap::new()), in_flight: Mutex::new(HashMap::new()) }
    }

    fn credential_tag(&self, device_id: &str, salt: &str, digest: &str, credential: &str) -> Option<[u8; 32]> {
        let key = self.key.as_ref()?;
        Some(hmac_sha256(
            key,
            &[device_id.as_bytes(), b"\0", salt.as_bytes(), b"\0", digest.as_bytes(), b"\0", credential.as_bytes()],
        ))
    }

    fn derivation_key(&self, salt_b64: &str, credential: &str) -> Option<String> {
        let key = self.key.as_ref()?;
        let tag = hmac_sha256(key, &[b"derive\0", salt_b64.as_bytes(), b"\0", credential.as_bytes()]);
        Some(base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, tag))
    }

    /// Returns `true` when `device` has a matching cached HMAC tag and is not revoked or blocked.
    pub(super) fn verify_cached(&self, device: &StoredDevice, credential: &str, blocked: bool) -> bool {
        if blocked || device.revoked_at.is_some() {
            self.evict(&device.id);
            return false;
        }
        let Some(expected) =
            self.credential_tag(&device.id, &device.credential_salt, &device.credential_digest, credential)
        else {
            return false;
        };
        let mut map = self.verified.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = map.get(&device.id) else {
            return false;
        };
        if entry.credential_salt != device.credential_salt || entry.credential_digest != device.credential_digest {
            map.shift_remove(&device.id);
            return false;
        }
        aiden_remote_crypto::constant_time_eq(&entry.tag, &expected)
    }

    /// Records a newly verified credential if the device is neither revoked nor blocked.
    pub(super) fn remember(&self, device: &StoredDevice, credential: &str, blocked: bool) {
        if blocked || device.revoked_at.is_some() {
            return;
        }
        let Some(tag) = self.credential_tag(&device.id, &device.credential_salt, &device.credential_digest, credential)
        else {
            return;
        };
        let mut map = self.verified.lock().unwrap_or_else(PoisonError::into_inner);
        if !map.contains_key(&device.id) && map.len() >= MAX_RETAINED_DEVICES {
            map.shift_remove_index(0);
        }
        map.insert(
            device.id.clone(),
            CachedCredential {
                credential_salt: device.credential_salt.clone(),
                credential_digest: device.credential_digest.clone(),
                tag,
            },
        );
    }

    /// Synchronously evicts one device's cached credential (called on `begin_revocation`).
    pub(super) fn evict(&self, device_id: &str) {
        self.verified.lock().unwrap_or_else(PoisonError::into_inner).shift_remove(device_id);
    }

    /// Reconciles cached entries against the live [`StateDocument`] and blocked set, dropping any
    /// device that was removed, revoked, blocked, or had its salt/digest changed.
    pub(super) fn prune_for_document(&self, document: &StateDocument, blocked: &HashSet<String>) {
        let mut map = self.verified.lock().unwrap_or_else(PoisonError::into_inner);
        if map.is_empty() {
            return;
        }
        let by_id: HashMap<&str, &StoredDevice> = document.devices.iter().map(|d| (d.id.as_str(), d)).collect();
        map.retain(|device_id, cached| {
            if blocked.contains(device_id) {
                return false;
            }
            by_id.get(device_id.as_str()).is_some_and(|live| {
                live.revoked_at.is_none()
                    && live.credential_salt == cached.credential_salt
                    && live.credential_digest == cached.credential_digest
            })
        });
    }

    /// Claims or joins an in-flight scrypt derivation for `(salt_b64, credential)`.
    pub(super) fn claim_derivation(&self, salt_b64: &str, credential: &str) -> DerivationClaim {
        let Some(key) = self.derivation_key(salt_b64, credential) else {
            return DerivationClaim::Bypass;
        };
        let mut map = self.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(rx) = map.get(&key) {
            let abandoned = rx.has_changed().is_err() && rx.borrow().is_none();
            if !abandoned {
                return DerivationClaim::Join(rx.clone());
            }
        }
        let (sender, receiver) = watch::channel(None);
        map.insert(key.clone(), receiver);
        DerivationClaim::Lead { key, sender }
    }

    pub(super) fn finish_derivation(&self, key: &str, sender: &watch::Sender<DerivationResult>) {
        let mut map = self.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
        if map.get(key).is_some_and(|rx| rx.same_channel(&sender.subscribe())) {
            map.remove(key);
        }
    }
}

pub(super) struct DerivationGuard<'a> {
    cache: &'a AuthDigestCache,
    key: String,
    sender: Option<watch::Sender<DerivationResult>>,
}

impl<'a> DerivationGuard<'a> {
    pub(super) fn new(cache: &'a AuthDigestCache, key: String, sender: watch::Sender<DerivationResult>) -> Self {
        Self { cache, key, sender: Some(sender) }
    }

    pub(super) fn settle(mut self, result: HostResult<Vec<u8>>) {
        if let Some(sender) = self.sender.take() {
            self.cache.finish_derivation(&self.key, &sender);
            drop(sender.send(Some(result)));
        }
    }
}

impl Drop for DerivationGuard<'_> {
    fn drop(&mut self) {
        if let Some(sender) = &self.sender {
            self.cache.finish_derivation(&self.key, sender);
        }
    }
}
