//! Electron `safeStorage` as Chromium's `os_crypt` implements it (storage.md 3.8, plan 4.5), and
//! `main/services/secure-storage.ts` on top of it.
//!
//! | Platform | Key | Ciphertext |
//! | --- | --- | --- |
//! | macOS | PBKDF2-HMAC-SHA1(Keychain password, `saltysalt`, 1003 rounds, 16 bytes) | `v10` + AES-128-CBC(PKCS#7, IV = 16 spaces) |
//! | Linux keyring | PBKDF2-HMAC-SHA1(Secret Service password, `saltysalt`, 1 round) | `v11` + AES-128-CBC, same IV |
//! | Linux `basic_text` | PBKDF2-HMAC-SHA1(`peanuts`, `saltysalt`, 1 round) | `v10` + AES-128-CBC (refused by [`SecureStorage`]) |
//!
//! Plaintext has no `SHA256(host)` prefix (that is the cookie format). One deliberate difference
//! from Chromium: data without a `v10`/`v11` prefix is refused rather than returned as legacy
//! plaintext, so a tampered file cannot inject an unencrypted key.

use std::sync::{Arc, Mutex, PoisonError};

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use aiden_core::{EnvSnapshot, Platform};
use zeroize::Zeroizing;

pub use crate::keyring::SafeStorageNames;
use crate::keyring::{KeyLookup, SafeStorageKeyring};
use crate::secure_storage_core::{secure_storage_is_safe, secure_storage_unavailable_message};
use crate::{SecretsError, node_base64};

/// Chromium's PBKDF2 salt.
pub const SALT: &[u8] = b"saltysalt";
/// Chromium's CBC IV: 16 spaces.
pub const IV: [u8; 16] = [b' '; 16];
/// PBKDF2 rounds on macOS.
pub const MAC_ITERATIONS: u32 = 1003;
/// PBKDF2 rounds on Linux.
pub const LINUX_ITERATIONS: u32 = 1;
/// The fixed `basic_text` password on Linux.
pub const LINUX_BASIC_PASSWORD: &[u8] = b"peanuts";
/// Version prefix of macOS and Linux `basic_text` ciphertexts.
pub const V10: &[u8; 3] = b"v10";
/// Version prefix of Linux keyring ciphertexts.
pub const V11: &[u8; 3] = b"v11";

/// A derived AES-128 key, zeroized on drop.
pub type AesKey = Zeroizing<[u8; 16]>;

/// `PBKDF2-HMAC-SHA1(password, "saltysalt", iterations)` truncated to 16 bytes.
pub fn derive_key(password: &[u8], iterations: u32) -> AesKey {
    let mut key = Zeroizing::new([0u8; 16]);
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, SALT, iterations.max(1), key.as_mut());
    key
}

/// `prefix` + AES-128-CBC(PKCS#7) of `plaintext` under `key` with Chromium's IV.
pub fn encrypt_with_key(prefix: &[u8; 3], key: &[u8; 16], plaintext: &[u8]) -> Result<Vec<u8>, SecretsError> {
    let encryptor = cbc::Encryptor::<aes::Aes128>::new_from_slices(key, &IV).map_err(|_| SecretsError::Encrypt)?;
    let body = encryptor.encrypt_padded_vec::<Pkcs7>(plaintext);
    let mut out = Vec::with_capacity(3 + body.len());
    out.extend_from_slice(prefix);
    out.extend_from_slice(&body);
    Ok(out)
}

/// Decrypt the bytes after the version prefix.
pub fn decrypt_with_key(key: &[u8; 16], body: &[u8]) -> Result<Zeroizing<Vec<u8>>, SecretsError> {
    if body.is_empty() || !body.len().is_multiple_of(16) {
        return Err(SecretsError::Decrypt);
    }
    let decryptor = cbc::Decryptor::<aes::Aes128>::new_from_slices(key, &IV).map_err(|_| SecretsError::Decrypt)?;
    decryptor.decrypt_padded_vec::<Pkcs7>(body).map(Zeroizing::new).map_err(|_| SecretsError::Decrypt)
}

fn utf8(bytes: Zeroizing<Vec<u8>>) -> Result<Zeroizing<String>, SecretsError> {
    match std::str::from_utf8(&bytes) {
        Ok(text) => Ok(Zeroizing::new(text.to_owned())),
        Err(_) => Err(SecretsError::Decrypt),
    }
}

/// The `CredentialCipher` seam both stores use (`isEncryptionAvailable`, `encryptString`,
/// `decryptString`).
pub trait Cipher: Send + Sync {
    /// Whether values can be encrypted and decrypted now.
    fn is_encryption_available(&self) -> bool;
    /// Encrypt a UTF-8 string.
    fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, SecretsError>;
    /// Decrypt to a UTF-8 string.
    fn decrypt_string(&self, value: &[u8]) -> Result<Zeroizing<String>, SecretsError>;
}

impl<C: Cipher + ?Sized> Cipher for Arc<C> {
    fn is_encryption_available(&self) -> bool {
        (**self).is_encryption_available()
    }
    fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, SecretsError> {
        (**self).encrypt_string(value)
    }
    fn decrypt_string(&self, value: &[u8]) -> Result<Zeroizing<String>, SecretsError> {
        (**self).decrypt_string(value)
    }
}

/// Electron's `safeStorage` module surface.
pub trait SafeStorage: Cipher {
    /// `safeStorage.getSelectedStorageBackend()` (Linux only; `None` elsewhere).
    fn selected_storage_backend(&self) -> Option<String>;
}

/// Chromium's Linux key-storage backend (`os_crypt::SelectedLinuxBackend`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxBackend {
    /// `basic_text`: the fixed `peanuts` password.
    BasicText,
    /// `gnome_libsecret`: Secret Service.
    GnomeLibsecret,
    /// `kwallet` (KDE 4).
    Kwallet,
    /// `kwallet5`.
    Kwallet5,
    /// `kwallet6`.
    Kwallet6,
}

impl LinuxBackend {
    /// Electron's backend name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BasicText => "basic_text",
            Self::GnomeLibsecret => "gnome_libsecret",
            Self::Kwallet => "kwallet",
            Self::Kwallet5 => "kwallet5",
            Self::Kwallet6 => "kwallet6",
        }
    }

    /// Whether this port can read the backend's password in v0.1 (D25: KWallet is not).
    pub fn is_supported(self) -> bool {
        matches!(self, Self::BasicText | Self::GnomeLibsecret)
    }

    /// Chromium's `SelectBackend` for Electron's default `--password-store` (absent or
    /// `detect`): the desktop environment from `XDG_CURRENT_DESKTOP`, `DESKTOP_SESSION`,
    /// `GNOME_DESKTOP_SESSION_ID`, `KDE_FULL_SESSION` and `KDE_SESSION_VERSION`.
    pub fn select(env: &EnvSnapshot, password_store: Option<&str>) -> Self {
        match password_store {
            Some("basic") => return Self::BasicText,
            Some("gnome" | "gnome-keyring" | "gnome-libsecret") => return Self::GnomeLibsecret,
            Some("kwallet") => return Self::Kwallet,
            Some("kwallet5") => return Self::Kwallet5,
            Some("kwallet6") => return Self::Kwallet6,
            _ => {}
        }
        let kde = || match env.get("KDE_SESSION_VERSION") {
            Some("5") => Self::Kwallet5,
            Some("6") => Self::Kwallet6,
            _ => Self::Kwallet,
        };
        if let Some(current) = env.non_empty("XDG_CURRENT_DESKTOP") {
            for desktop in current.split(':') {
                match desktop.trim() {
                    "Unity" | "Deepin" | "GNOME" | "X-Cinnamon" | "Pantheon" | "XFCE" | "UKUI" => {
                        return Self::GnomeLibsecret;
                    }
                    "KDE" => return kde(),
                    "LXQt" => return Self::BasicText,
                    _ => {}
                }
            }
        }
        if let Some(session) = env.non_empty("DESKTOP_SESSION") {
            match session {
                "deepin" | "gnome" | "mate" | "ukui" | "xfce" | "xubuntu" => return Self::GnomeLibsecret,
                "kde4" | "kde-plasma" => return Self::Kwallet,
                "kde" => return kde(),
                s if s.contains("xfce") => return Self::GnomeLibsecret,
                _ => {}
            }
        }
        if env.non_empty("GNOME_DESKTOP_SESSION_ID").is_some() {
            return Self::GnomeLibsecret;
        }
        if env.non_empty("KDE_FULL_SESSION").is_some() {
            return kde();
        }
        Self::BasicText
    }
}

enum KeyState {
    Ready(AesKey),
    Unavailable,
}

/// Electron's `safeStorage` over the OS password store: the default cipher of v0.1 (D3), so
/// `provider-keys.json` and `pi-provider-credentials.json` stay byte-compatible with Electron.
///
/// The password is read once, lazily, on the first operation (the macOS Keychain may prompt;
/// call it off the UI thread). A denied or failed lookup is remembered for the process, as in
/// Chromium, so the user is not prompted again until restart.
pub struct ElectronSafeStorage {
    platform: Platform,
    linux_backend: LinuxBackend,
    names: SafeStorageNames,
    keyring: Arc<dyn SafeStorageKeyring>,
    create_missing_item: bool,
    key: Mutex<Option<KeyState>>,
}

/// Held while a missing item is looked up again and added.
static ITEM_CREATION: Mutex<()> = Mutex::new(());

impl ElectronSafeStorage {
    /// `platform` and `linux_backend` come from the host ([`Platform::current`],
    /// [`LinuxBackend::select`]); `names` from the resolved profile's app name.
    ///
    /// Creating a missing item is off unless [`Self::with_item_creation`] opts in. The desktop app
    /// opts in, as Electron does: Chromium's `KeychainPassword` / libsecret backends add exactly one
    /// item (16 random bytes, base64, under the names above) when none exists, so a machine that
    /// never ran Aiden can still save keys (D3; the format is pinned by
    /// `opted_in_creation_stores_one_chromium_format_password`). A denied lookup never creates one.
    pub fn new(
        platform: Platform,
        linux_backend: LinuxBackend,
        names: SafeStorageNames,
        keyring: Arc<dyn SafeStorageKeyring>,
    ) -> Self {
        Self { platform, linux_backend, names, keyring, create_missing_item: false, key: Mutex::new(None) }
    }

    /// Allow creating exactly one item in Chromium's format when the lookup answers "not found"
    /// (never after "access denied" or "unavailable").
    pub fn with_item_creation(mut self, create: bool) -> Self {
        self.create_missing_item = create;
        self
    }

    fn uses_keyring(&self) -> bool {
        match self.platform {
            Platform::MacOs => true,
            Platform::Linux => self.linux_backend != LinuxBackend::BasicText,
            Platform::Other => false,
        }
    }

    fn iterations(&self) -> u32 {
        if self.platform == Platform::MacOs { MAC_ITERATIONS } else { LINUX_ITERATIONS }
    }

    fn load_key(&self) -> KeyState {
        if self.platform == Platform::Other {
            return KeyState::Unavailable;
        }
        if self.platform == Platform::Linux && !self.linux_backend.is_supported() {
            return KeyState::Unavailable;
        }
        if !self.uses_keyring() {
            return KeyState::Ready(derive_key(LINUX_BASIC_PASSWORD, LINUX_ITERATIONS));
        }
        match self.keyring.find_password(&self.names) {
            KeyLookup::Found(password) => self.ready(&password),
            KeyLookup::NotFound if self.create_missing_item => self.create_item(),
            KeyLookup::NotFound | KeyLookup::AccessDenied | KeyLookup::Unavailable => KeyState::Unavailable,
        }
    }

    fn ready(&self, password: &[u8]) -> KeyState {
        KeyState::Ready(derive_key(trim_newlines(password), self.iterations()))
    }

    /// Adds the missing item. Every storage in this process shares that one item, so one creates
    /// at a time and the others then read it: a second add would fail, or replace the first key.
    fn create_item(&self) -> KeyState {
        let _creating = ITEM_CREATION.lock().unwrap_or_else(PoisonError::into_inner);
        match self.keyring.find_password(&self.names) {
            KeyLookup::Found(password) => return self.ready(&password),
            KeyLookup::NotFound => {}
            KeyLookup::AccessDenied | KeyLookup::Unavailable => return KeyState::Unavailable,
        }
        let mut raw = Zeroizing::new([0u8; 16]);
        if getrandom::fill(raw.as_mut()).is_err() {
            return KeyState::Unavailable;
        }
        let password = Zeroizing::new(node_base64::encode(raw.as_ref()));
        match self.keyring.add_password(&self.names, password.as_bytes()) {
            Ok(()) => self.ready(password.as_bytes()),
            Err(_) => KeyState::Unavailable,
        }
    }

    fn with_key<T>(&self, f: impl FnOnce(&[u8; 16]) -> T) -> Option<T> {
        let mut guard = self.key.lock().ok()?;
        if guard.is_none() {
            *guard = Some(self.load_key());
        }
        match guard.as_ref() {
            Some(KeyState::Ready(key)) => Some(f(key)),
            _ => None,
        }
    }

    fn write_prefix(&self) -> &'static [u8; 3] {
        if self.uses_keyring() && self.platform == Platform::Linux { V11 } else { V10 }
    }
}

fn trim_newlines(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    &bytes[..end]
}

impl Cipher for ElectronSafeStorage {
    fn is_encryption_available(&self) -> bool {
        self.with_key(|_| ()).is_some()
    }

    fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, SecretsError> {
        let prefix = self.write_prefix();
        self.with_key(|key| encrypt_with_key(prefix, key, value.as_bytes())).unwrap_or(Err(SecretsError::Encrypt))
    }

    fn decrypt_string(&self, value: &[u8]) -> Result<Zeroizing<String>, SecretsError> {
        if value.len() < 3 {
            return Err(SecretsError::Decrypt);
        }
        let (prefix, body) = value.split_at(3);
        match (self.platform, prefix) {
            (Platform::Linux, p) if p == V10 => utf8(decrypt_with_key(&derive_key(LINUX_BASIC_PASSWORD, 1), body)?),
            (Platform::Linux, p) if p == V11 && self.linux_backend != LinuxBackend::BasicText => {
                self.with_key(|key| decrypt_with_key(key, body)).unwrap_or(Err(SecretsError::Decrypt)).and_then(utf8)
            }
            (Platform::MacOs, p) if p == V10 => {
                self.with_key(|key| decrypt_with_key(key, body)).unwrap_or(Err(SecretsError::Decrypt)).and_then(utf8)
            }
            _ => Err(SecretsError::Decrypt),
        }
    }
}

impl SafeStorage for ElectronSafeStorage {
    fn selected_storage_backend(&self) -> Option<String> {
        (self.platform == Platform::Linux).then(|| self.linux_backend.as_str().to_owned())
    }
}

/// An in-memory `safeStorage` for tests: the real codec under a fixed password, with switchable
/// availability and backend.
pub struct MemorySafeStorage {
    key: AesKey,
    prefix: &'static [u8; 3],
    available: std::sync::atomic::AtomicBool,
    backend: Mutex<Option<String>>,
}

impl MemorySafeStorage {
    /// A store whose key derives from `password` with macOS parameters (`v10`, 1003 rounds).
    pub fn new(password: &[u8]) -> Self {
        Self {
            key: derive_key(password, MAC_ITERATIONS),
            prefix: V10,
            available: std::sync::atomic::AtomicBool::new(true),
            backend: Mutex::new(Some("gnome_libsecret".to_owned())),
        }
    }

    /// Switch availability (`safeStorage.isEncryptionAvailable()`).
    pub fn set_available(&self, available: bool) {
        self.available.store(available, std::sync::atomic::Ordering::SeqCst);
    }

    /// Set the reported Linux backend.
    pub fn set_backend(&self, backend: Option<&str>) {
        if let Ok(mut slot) = self.backend.lock() {
            *slot = backend.map(str::to_owned);
        }
    }

    fn available(&self) -> bool {
        self.available.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Cipher for MemorySafeStorage {
    fn is_encryption_available(&self) -> bool {
        self.available()
    }

    fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, SecretsError> {
        if !self.available() {
            return Err(SecretsError::Encrypt);
        }
        encrypt_with_key(self.prefix, &self.key, value.as_bytes())
    }

    fn decrypt_string(&self, value: &[u8]) -> Result<Zeroizing<String>, SecretsError> {
        if !self.available() || !value.starts_with(self.prefix) {
            return Err(SecretsError::Decrypt);
        }
        utf8(decrypt_with_key(&self.key, &value[3..])?)
    }
}

impl SafeStorage for MemorySafeStorage {
    fn selected_storage_backend(&self) -> Option<String> {
        self.backend.lock().ok().and_then(|b| b.clone())
    }
}

/// Port of `main/services/secure-storage.ts`: `safeStorage` with Aiden's fail-closed policy.
/// Every operation refuses with the unavailable message when [`Self::is_encryption_available`]
/// is false.
#[derive(Clone)]
pub struct SecureStorage {
    platform: Platform,
    inner: Arc<dyn SafeStorage>,
}

impl SecureStorage {
    /// Wrap Electron-compatible `safeStorage`.
    pub fn new(platform: Platform, inner: Arc<dyn SafeStorage>) -> Self {
        Self { platform, inner }
    }

    /// `secureStorage.unavailableMessage()`.
    pub fn unavailable_message(&self) -> &'static str {
        secure_storage_unavailable_message(self.platform)
    }

    fn selected_backend(&self) -> Option<String> {
        if self.platform != Platform::Linux {
            return None;
        }
        Some(self.inner.selected_storage_backend().unwrap_or_else(|| "unknown".to_owned()))
    }

    fn assert_available(&self) -> Result<(), SecretsError> {
        if self.is_encryption_available() {
            Ok(())
        } else {
            Err(SecretsError::Unavailable(self.unavailable_message().to_owned()))
        }
    }
}

impl Cipher for SecureStorage {
    fn is_encryption_available(&self) -> bool {
        let backend = self.selected_backend();
        secure_storage_is_safe(self.platform, self.inner.is_encryption_available(), backend.as_deref())
    }

    fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, SecretsError> {
        self.assert_available()?;
        self.inner.encrypt_string(value)
    }

    fn decrypt_string(&self, value: &[u8]) -> Result<Zeroizing<String>, SecretsError> {
        self.assert_available()?;
        self.inner.decrypt_string(value)
    }
}
