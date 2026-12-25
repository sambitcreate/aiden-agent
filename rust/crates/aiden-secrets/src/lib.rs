//! Electron `safeStorage` codec (v10/v11), Keychain/Secret Service/KWallet key lookup, provider key map with bindings, Pi credential store and legacy migration.
//!
//! Tier 3 headless crate owned by `w1-provider-protocol` (master plan 2.2, D3, D25). It merges
//! storage.md's `aiden-secure-storage` with providers.md's `aiden-secrets`:
//!
//! - [`secure_storage_core`]: `main/services/secure-storage-core.ts` (Linux fails closed unless a
//!   desktop keyring backs Electron's encryption).
//! - [`safe_storage`]: Chromium `os_crypt` as Electron's `safeStorage` uses it (v10 on macOS with
//!   PBKDF2-SHA1 1003 rounds, v11 on Linux with 1 round, AES-128-CBC, IV of 16 spaces), the OS key
//!   lookup ([`keyring`]) and [`SecureStorage`], the port of `main/services/secure-storage.ts`.
//! - [`secret_map`] ports `main/services/secret-map-core.ts`.
//! - [`provider_keys`]: `main/services/secrets.ts` (`provider-keys.json`, endpoint bindings,
//!   quarantine slots, stat-stamp parse cache, one writer at a time).
//! - [`provider_key_policy`] and [`provider_credential_rotation`]: which connection a stored key
//!   belongs to, and the journaled provider save/remove that keeps the two in step.
//! - [`pi_store`]: `main/services/pi-credential-store-core.ts` and the production wiring of
//!   `main/services/pi-credential-store.ts` (`pi-provider-credentials.json`).
//! - [`stored_secrets`]: registers what the stores read and save in the process's secret registry.
//! - [`migration`] ports `main/services/legacy-pi-credential-migration-core.ts`.
//!
//! Nothing here reads the process environment, the clock or the network: platform, desktop
//! session variables, app name, ids and paths are injected.

#![forbid(unsafe_code)]

mod durable;
mod error;
pub mod keyring;
mod linux_password_store;
pub mod migration;
pub mod node_base64;
pub mod pi_store;
pub mod provider_credential_rotation;
pub mod provider_key_policy;
pub mod provider_keys;
pub mod safe_storage;
pub mod secret_map;
pub mod secure_storage_core;
pub mod stored_secrets;

pub use error::SecretsError;
pub use keyring::{
    KeyLookup, MemoryKeyring, SafeStorageKeyring, install_test_keyring, system_keyring, test_keyring_installed,
};
pub use linux_password_store::{linux_session_bus_address, resolve_linux_password_store};
pub use safe_storage::{
    Cipher, ElectronSafeStorage, LinuxBackend, MemorySafeStorage, SafeStorage, SafeStorageNames, SecureStorage,
};

/// `MAX_PROVIDER_KEY_LENGTH` (`main/services/types.ts`): UTF-16 code units.
pub const MAX_PROVIDER_KEY_LENGTH: usize = 1_048_576;

/// A cooperative cancellation flag (`AbortSignal`). Clones share the flag.
#[derive(Debug, Clone, Default)]
pub struct AbortSignal(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl AbortSignal {
    /// A signal that is not aborted.
    pub fn new() -> Self {
        Self::default()
    }

    /// `AbortSignal.abort()`: a signal that is already aborted.
    pub fn aborted_signal() -> Self {
        let signal = Self::new();
        signal.abort();
        signal
    }

    /// `controller.abort()`.
    pub fn abort(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// `signal.aborted`.
    pub fn is_aborted(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `signal.throwIfAborted()`.
    pub fn throw_if_aborted(&self) -> Result<(), SecretsError> {
        if self.is_aborted() { Err(SecretsError::Aborted) } else { Ok(()) }
    }
}
