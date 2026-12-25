//! Where Electron keeps the Safe Storage password (D3, D25).
//!
//! - macOS: a Keychain generic password, service `<appName> Safe Storage`, account
//!   `<appName> Key` (storage.md 3.8 verified `Aiden Agent Safe Storage` / `Aiden Agent Key`).
//! - Linux: Secret Service item of Chromium's libsecret schema
//!   (`chrome_libsecret_os_crypt_password_v2`, created with `SECRET_SCHEMA_DONT_MATCH_NAME`, so
//!   lookups match the `application` attribute alone; Electron sets it to the app name).
//! - KWallet: not read in v0.1. Chromium's KWallet folder/key naming for Electron apps could not
//!   be verified against Electron in this package, so per D25 `kwallet*` backends report
//!   "secure storage unavailable" ([`LinuxBackend::is_supported`]).
//!
//! "Item not found" and "access denied" are different outcomes ([`KeyLookup`]): a denied lookup
//! fails closed and never creates an item.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use zeroize::Zeroizing;

use crate::SecretsError;

/// The keyring the platform would use, unless a test installed one.
///
/// The app calls this with its launch platform: the macOS login Keychain, the freedesktop Secret
/// Service on Linux, and an empty in-memory keyring elsewhere (where secure storage is unavailable
/// anyway). Tests install [`install_test_keyring`] first so no test ever touches the real OS
/// keyring (COMMON.md rule 7).
///
/// `session_bus` is the local bus address ([`crate::linux_session_bus_address`]) the Secret Service
/// is reached on: `DBUS_SESSION_BUS_ADDRESS` may be a list, which zbus does not read.
pub fn system_keyring(platform: aiden_core::Platform, session_bus: Option<String>) -> Arc<dyn SafeStorageKeyring> {
    if let Some(keyring) = TEST_KEYRING.get() {
        return Arc::clone(keyring);
    }
    match platform {
        aiden_core::Platform::MacOs => {
            #[cfg(target_os = "macos")]
            {
                Arc::new(Keychain)
            }
            #[cfg(not(target_os = "macos"))]
            {
                Arc::new(MemoryKeyring::new())
            }
        }
        aiden_core::Platform::Linux => {
            #[cfg(target_os = "linux")]
            {
                Arc::new(SecretService { session_bus })
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = session_bus;
                Arc::new(MemoryKeyring::new())
            }
        }
        aiden_core::Platform::Other => Arc::new(MemoryKeyring::new()),
    }
}

static TEST_KEYRING: OnceLock<Arc<dyn SafeStorageKeyring>> = OnceLock::new();

/// Test-only: every [`system_keyring`] call from now on returns `keyring`. The app never calls
/// this; it exists so an in-process e2e harness can use [`MemoryKeyring`] instead of the real
/// Keychain (COMMON.md rule 7). The first installation wins.
pub fn install_test_keyring(keyring: Arc<dyn SafeStorageKeyring>) {
    // The first installation wins; a repeated call keeps the first keyring.
    drop(TEST_KEYRING.set(keyring));
}

/// Whether a test keyring replaced the platform's (diagnostics and tests).
pub fn test_keyring_installed() -> bool {
    TEST_KEYRING.get().is_some()
}

/// The names Electron derives from the resolved profile's app name (`Aiden Agent` or
/// `Aiden Agent Dev`, injected by `aiden-profile`; never hard-coded here).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeStorageNames {
    app_name: String,
}

impl SafeStorageNames {
    /// Names for `app_name` (Electron's `app.getName()`).
    pub fn new(app_name: impl Into<String>) -> Self {
        Self { app_name: app_name.into() }
    }

    /// The app name.
    pub fn app_name(&self) -> &str {
        &self.app_name
    }

    /// Keychain service: `<appName> Safe Storage`.
    pub fn keychain_service(&self) -> String {
        format!("{} Safe Storage", self.app_name)
    }

    /// Keychain account: `<appName> Key`.
    pub fn keychain_account(&self) -> String {
        format!("{} Key", self.app_name)
    }

    /// Secret Service `application` attribute.
    pub fn libsecret_application(&self) -> &str {
        &self.app_name
    }
}

/// Chromium's libsecret schema name for the Safe Storage password.
pub const LIBSECRET_SCHEMA: &str = "chrome_libsecret_os_crypt_password_v2";

/// The outcome of one password lookup.
pub enum KeyLookup {
    /// The stored password bytes.
    Found(Zeroizing<Vec<u8>>),
    /// No item exists under these names.
    NotFound,
    /// The OS refused access (Keychain denial, cancelled prompt, locked keyring that needs a
    /// prompt). Fail closed; never create an item.
    AccessDenied,
    /// The service is missing or failed (no D-Bus session, no Secret Service, unsupported
    /// backend).
    Unavailable,
}

impl std::fmt::Debug for KeyLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Found(_) => "Found(..)",
            Self::NotFound => "NotFound",
            Self::AccessDenied => "AccessDenied",
            Self::Unavailable => "Unavailable",
        })
    }
}

/// An OS password store holding Electron's Safe Storage password.
pub trait SafeStorageKeyring: Send + Sync {
    /// Look the password up.
    fn find_password(&self, names: &SafeStorageNames) -> KeyLookup;
    /// Add a new item holding `password` (only after [`KeyLookup::NotFound`]).
    fn add_password(&self, names: &SafeStorageNames, password: &[u8]) -> Result<(), SecretsError>;
}

type KeyringItems = HashMap<(String, String), Zeroizing<Vec<u8>>>;

/// An in-memory keyring for tests (`RUNE_CREDENTIALS=memory` semantics).
#[derive(Default)]
pub struct MemoryKeyring {
    items: Mutex<KeyringItems>,
    deny: AtomicBool,
    unavailable: AtomicBool,
    lookups: AtomicUsize,
    adds: AtomicUsize,
}

impl MemoryKeyring {
    /// An empty keyring.
    pub fn new() -> Self {
        Self::default()
    }

    /// Store `password` under `names` (as if Electron had created it).
    pub fn insert(&self, names: &SafeStorageNames, password: &[u8]) {
        if let Ok(mut items) = self.items.lock() {
            items.insert((names.keychain_service(), names.keychain_account()), Zeroizing::new(password.to_vec()));
        }
    }

    /// Make lookups answer [`KeyLookup::AccessDenied`].
    pub fn set_denied(&self, deny: bool) {
        self.deny.store(deny, Ordering::SeqCst);
    }

    /// Make lookups answer [`KeyLookup::Unavailable`].
    pub fn set_unavailable(&self, unavailable: bool) {
        self.unavailable.store(unavailable, Ordering::SeqCst);
    }

    /// Items stored.
    pub fn len(&self) -> usize {
        self.items.lock().map(|items| items.len()).unwrap_or(0)
    }

    /// Whether no item is stored.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The stored password, for assertions.
    pub fn password(&self, names: &SafeStorageNames) -> Option<Vec<u8>> {
        let items = self.items.lock().ok()?;
        items.get(&(names.keychain_service(), names.keychain_account())).map(|p| p.to_vec())
    }

    /// Lookups made so far.
    pub fn lookups(&self) -> usize {
        self.lookups.load(Ordering::SeqCst)
    }

    /// Items added so far.
    pub fn adds(&self) -> usize {
        self.adds.load(Ordering::SeqCst)
    }
}

impl SafeStorageKeyring for MemoryKeyring {
    fn find_password(&self, names: &SafeStorageNames) -> KeyLookup {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        if self.unavailable.load(Ordering::SeqCst) {
            return KeyLookup::Unavailable;
        }
        if self.deny.load(Ordering::SeqCst) {
            return KeyLookup::AccessDenied;
        }
        match self.password(names) {
            Some(password) => KeyLookup::Found(Zeroizing::new(password)),
            None => KeyLookup::NotFound,
        }
    }

    fn add_password(&self, names: &SafeStorageNames, password: &[u8]) -> Result<(), SecretsError> {
        self.adds.fetch_add(1, Ordering::SeqCst);
        let mut items = self.items.lock().map_err(|_| SecretsError::msg("keyring lock poisoned"))?;
        let key = (names.keychain_service(), names.keychain_account());
        if items.contains_key(&key) {
            return Err(SecretsError::msg("The keyring item already exists."));
        }
        items.insert(key, Zeroizing::new(password.to_vec()));
        Ok(())
    }
}

/// The macOS login Keychain (`security-framework`, `SecItemCopyMatching`).
#[cfg(target_os = "macos")]
#[derive(Debug, Default, Clone, Copy)]
pub struct Keychain;

#[cfg(target_os = "macos")]
impl Keychain {
    /// `errSecItemNotFound`.
    const ITEM_NOT_FOUND: i32 = -25300;
    /// `errSecUserCanceled`, `errSecAuthFailed`, `errSecInteractionNotAllowed`,
    /// `errSecNoAccessForItem`, `errSecInvalidOwnerEdit`: the user or the ACL refused.
    const DENIED: [i32; 5] = [-128, -25293, -25308, -25243, -25244];
}

#[cfg(target_os = "macos")]
impl SafeStorageKeyring for Keychain {
    fn find_password(&self, names: &SafeStorageNames) -> KeyLookup {
        match security_framework::passwords::get_generic_password(&names.keychain_service(), &names.keychain_account())
        {
            Ok(password) => KeyLookup::Found(Zeroizing::new(password)),
            Err(e) if e.code() == Self::ITEM_NOT_FOUND => KeyLookup::NotFound,
            Err(e) if Self::DENIED.contains(&e.code()) => KeyLookup::AccessDenied,
            Err(_) => KeyLookup::Unavailable,
        }
    }

    fn add_password(&self, names: &SafeStorageNames, password: &[u8]) -> Result<(), SecretsError> {
        security_framework::passwords::set_generic_password(
            &names.keychain_service(),
            &names.keychain_account(),
            password,
        )
        .map_err(|_| SecretsError::msg("Could not add the Safe Storage item to the Keychain."))
    }
}

/// The freedesktop Secret Service over the session bus (GNOME Keyring, KeePassXC, ...).
#[cfg(target_os = "linux")]
#[derive(Debug, Default, Clone)]
pub struct SecretService {
    session_bus: Option<String>,
}

#[cfg(target_os = "linux")]
mod secret_service {
    use std::collections::HashMap;

    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
    use zeroize::Zeroizing;

    use super::{KeyLookup, LIBSECRET_SCHEMA, SafeStorageNames};
    use crate::SecretsError;

    const DEST: &str = "org.freedesktop.secrets";
    const PATH: &str = "/org/freedesktop/secrets";
    const SERVICE: &str = "org.freedesktop.Secret.Service";
    const COLLECTION: &str = "org.freedesktop.Secret.Collection";
    const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";

    type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

    fn service(conn: &Connection) -> zbus::Result<Proxy<'static>> {
        Proxy::new(conn, DEST, PATH, SERVICE)
    }

    fn open_session(proxy: &Proxy<'_>) -> zbus::Result<OwnedObjectPath> {
        let (_, session): (OwnedValue, OwnedObjectPath) = proxy.call("OpenSession", &("plain", Value::from("")))?;
        Ok(session)
    }

    fn connect(session_bus: Option<&str>) -> zbus::Result<Connection> {
        match session_bus {
            Some(address) => zbus::blocking::connection::Builder::address(address)?.build(),
            None => Connection::session(),
        }
    }

    pub(super) fn find(session_bus: Option<&str>, names: &SafeStorageNames) -> KeyLookup {
        let Ok(conn) = connect(session_bus) else { return KeyLookup::Unavailable };
        let Ok(proxy) = service(&conn) else { return KeyLookup::Unavailable };
        let attributes = HashMap::from([("application", names.libsecret_application())]);
        let found: zbus::Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)> =
            proxy.call("SearchItems", &(attributes,));
        let Ok((unlocked, locked)) = found else { return KeyLookup::Unavailable };
        let items = if unlocked.is_empty() && !locked.is_empty() {
            // Unlocking needs a prompt only the keyring's own UI can show: fail closed.
            let unlock: zbus::Result<(Vec<OwnedObjectPath>, OwnedObjectPath)> = proxy.call("Unlock", &(locked,));
            match unlock {
                Ok((now_unlocked, prompt)) if prompt.as_str() == "/" && !now_unlocked.is_empty() => now_unlocked,
                Ok(_) => return KeyLookup::AccessDenied,
                Err(_) => return KeyLookup::Unavailable,
            }
        } else {
            unlocked
        };
        let Some(first) = items.into_iter().next() else { return KeyLookup::NotFound };
        let Ok(session) = open_session(&proxy) else { return KeyLookup::Unavailable };
        let secrets: zbus::Result<HashMap<OwnedObjectPath, Secret>> =
            proxy.call("GetSecrets", &(vec![first.clone()], &session));
        match secrets {
            Ok(mut map) => match map.remove(&first) {
                Some((_, _, value, _)) => KeyLookup::Found(Zeroizing::new(value)),
                None => KeyLookup::NotFound,
            },
            Err(zbus::Error::MethodError(name, _, _)) if name.as_str().ends_with("IsLocked") => KeyLookup::AccessDenied,
            Err(_) => KeyLookup::Unavailable,
        }
    }

    pub(super) fn add(
        session_bus: Option<&str>,
        names: &SafeStorageNames,
        password: &[u8],
    ) -> Result<(), SecretsError> {
        let failed = |_| SecretsError::msg("Could not add the Safe Storage item to the Secret Service.");
        let conn = connect(session_bus).map_err(failed)?;
        let proxy = service(&conn).map_err(failed)?;
        let session = open_session(&proxy).map_err(failed)?;
        let collection = Proxy::new(&conn, DEST, DEFAULT_COLLECTION, COLLECTION).map_err(failed)?;
        let attributes = HashMap::from([
            ("xdg:schema".to_owned(), LIBSECRET_SCHEMA.to_owned()),
            ("application".to_owned(), names.libsecret_application().to_owned()),
        ]);
        let mut properties: HashMap<&str, Value<'_>> = HashMap::new();
        properties.insert("org.freedesktop.Secret.Item.Label", Value::from(names.keychain_service()));
        properties.insert("org.freedesktop.Secret.Item.Attributes", Value::from(attributes));
        let secret = (session, Vec::<u8>::new(), password.to_vec(), "text/plain");
        let _: (OwnedObjectPath, OwnedObjectPath) =
            collection.call("CreateItem", &(properties, secret, false)).map_err(failed)?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl SafeStorageKeyring for SecretService {
    fn find_password(&self, names: &SafeStorageNames) -> KeyLookup {
        secret_service::find(self.session_bus.as_deref(), names)
    }

    fn add_password(&self, names: &SafeStorageNames, password: &[u8]) -> Result<(), SecretsError> {
        secret_service::add(self.session_bus.as_deref(), names, password)
    }
}
