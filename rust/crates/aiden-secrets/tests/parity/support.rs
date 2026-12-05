//! Shared fakes for the ported tests (not a port itself).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_secrets::{Cipher, SafeStorage, SecretsError};
use zeroize::Zeroizing;

const CIPHER_PREFIX: &[u8] = b"v10";

/// The TS tests' fake `safeStorage`: a reversible byte transform that never contains the
/// plaintext, `v10`-prefixed, with a switchable lock.
#[derive(Debug)]
pub struct FakeSafeStorage {
    available: AtomicBool,
}

impl FakeSafeStorage {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { available: AtomicBool::new(true) })
    }

    pub fn set_available(&self, available: bool) {
        self.available.store(available, Ordering::SeqCst);
    }
}

impl Cipher for FakeSafeStorage {
    fn is_encryption_available(&self) -> bool {
        self.available.load(Ordering::SeqCst)
    }

    fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, SecretsError> {
        if !self.is_encryption_available() {
            return Err(SecretsError::msg("fake safeStorage is locked"));
        }
        let mut out = CIPHER_PREFIX.to_vec();
        out.extend(value.bytes().map(|b| b ^ 0x5a));
        Ok(out)
    }

    fn decrypt_string(&self, value: &[u8]) -> Result<Zeroizing<String>, SecretsError> {
        if !self.is_encryption_available() {
            return Err(SecretsError::msg("fake safeStorage is locked"));
        }
        let Some(body) = value.strip_prefix(CIPHER_PREFIX) else { return Err(SecretsError::Decrypt) };
        let bytes: Vec<u8> = body.iter().map(|b| b ^ 0x5a).collect();
        Ok(Zeroizing::new(String::from_utf8_lossy(&bytes).into_owned()))
    }
}

impl SafeStorage for FakeSafeStorage {
    fn selected_storage_backend(&self) -> Option<String> {
        Some("gnome_libsecret".to_owned())
    }
}

type EncryptFn = Box<dyn Fn(&str) -> Vec<u8> + Send + Sync>;
type DecryptFn = Box<dyn Fn(&[u8]) -> Result<String, SecretsError> + Send + Sync>;

/// `pi-credential-store-core.test.ts`'s `cipher(overrides)`: `encrypted:<value>`.
pub struct PrefixCipher {
    pub available: bool,
    pub encrypt: Option<EncryptFn>,
    pub decrypt: Option<DecryptFn>,
}

impl PrefixCipher {
    pub fn new() -> Self {
        Self { available: true, encrypt: None, decrypt: None }
    }
}

impl Cipher for PrefixCipher {
    fn is_encryption_available(&self) -> bool {
        self.available
    }

    fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, SecretsError> {
        Ok(match &self.encrypt {
            Some(encrypt) => encrypt(value),
            None => format!("encrypted:{value}").into_bytes(),
        })
    }

    fn decrypt_string(&self, value: &[u8]) -> Result<Zeroizing<String>, SecretsError> {
        if let Some(decrypt) = &self.decrypt {
            return decrypt(value).map(Zeroizing::new);
        }
        let text = String::from_utf8_lossy(value);
        match text.strip_prefix("encrypted:") {
            Some(rest) => Ok(Zeroizing::new(rest.to_owned())),
            None => Err(SecretsError::msg("bad ciphertext")),
        }
    }
}

/// A stand-in for `BotRuntimeInventoryLeaseRegistry` (owned by the Bots spec): a revision that
/// every invalidation bumps, and leases that are current while the revision is unchanged.
#[derive(Debug, Default)]
pub struct Leases(std::sync::atomic::AtomicU64);

impl Leases {
    pub fn invalidate(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    pub fn revision(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    pub fn acquire(self: &Arc<Self>) -> Lease {
        Lease { leases: self.clone(), revision: self.revision() }
    }
}

pub struct Lease {
    leases: Arc<Leases>,
    revision: u64,
}

impl Lease {
    pub fn is_current(&self) -> bool {
        self.leases.revision() == self.revision
    }
}
