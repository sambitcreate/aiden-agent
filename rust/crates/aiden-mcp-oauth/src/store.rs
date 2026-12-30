//! `main/services/mcp-oauth-store-core.ts`, `mcp-oauth-session-cache.ts` and `mcp-oauth-store.ts`:
//! the commit fence around a mutation, the read cache the OAuth provider asks on every request,
//! and the encrypted `mcp-oauth.json` file (base64 ciphertext through `aiden-secrets`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_secrets::{Cipher, SecretsError};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::session::{McpOAuthSession, parse_mcp_oauth_session};

/// `McpOAuthCredentialStorageError`'s line: a saved sign-in exists but cannot be read.
pub const CREDENTIAL_STORAGE_UNAVAILABLE: &str = "Aiden could not read the saved sign-in for this MCP server because secure credential storage is unavailable. Unlock the keychain or sign in again in Settings → Skills & Connectors → Connectors.";

/// The error a store mutation reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthStoreError {
    message: String,
    storage_unavailable: bool,
}

impl McpOAuthStoreError {
    /// A plain store failure.
    pub fn plain(message: impl Into<String>) -> Self {
        Self { message: message.into(), storage_unavailable: false }
    }

    /// The "saved sign-in exists but cannot be read" failure.
    pub fn credential_storage_unavailable() -> Self {
        Self { message: CREDENTIAL_STORAGE_UNAVAILABLE.to_owned(), storage_unavailable: true }
    }

    /// Whether this is the credential-storage failure (not "never authorized").
    pub fn is_storage_unavailable(&self) -> bool {
        self.storage_unavailable
    }

    /// The line.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for McpOAuthStoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for McpOAuthStoreError {}

/// `MCP OAuth credentials changed while this operation was in progress.`
pub const CREDENTIALS_CHANGED: &str = "MCP OAuth credentials changed while this operation was in progress.";

/// `commitOwnedMutation`: an owner that is no longer current never publishes; a publication that
/// is superseded or fails rolls the durable state back (and reports a failed rollback itself).
pub fn commit_owned_mutation(
    is_current: impl Fn() -> bool,
    publish: impl FnOnce() -> Result<(), McpOAuthStoreError>,
    rollback: impl FnOnce() -> Result<(), McpOAuthStoreError>,
) -> Result<(), McpOAuthStoreError> {
    if !is_current() {
        return Err(McpOAuthStoreError::plain(CREDENTIALS_CHANGED));
    }
    if let Err(publish_error) = publish() {
        return match rollback() {
            Ok(()) => Err(publish_error),
            Err(rollback_error) => Err(McpOAuthStoreError::plain(format!(
                "MCP OAuth publication and rollback both failed: {publish_error}; {rollback_error}"
            ))),
        };
    }
    if is_current() {
        return Ok(());
    }
    match rollback() {
        Ok(()) => Err(McpOAuthStoreError::plain(CREDENTIALS_CHANGED)),
        Err(rollback_error) => Err(McpOAuthStoreError::plain(format!(
            "MCP OAuth ownership changed after publication and rollback failed: {rollback_error}"
        ))),
    }
}

/// The store the provider reads and writes (`McpOAuthSessionStore`).
pub trait McpOAuthSessionStore: Send + Sync {
    /// `get`.
    fn get(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<McpOAuthSession, McpOAuthStoreError>;

    /// `set`.
    fn set(
        &self,
        server_id: &str,
        session: &McpOAuthSession,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError>;

    /// `clear`.
    fn clear(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError>;

    /// The atomic read-modify-write a shared store offers (`update`); the default reads then
    /// writes.
    fn update(
        &self,
        server_id: &str,
        mutate: &mut dyn FnMut(&McpOAuthSession) -> Option<McpOAuthSession>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        let current = self.get(server_id, is_current)?;
        if let Some(next) = mutate(&current) {
            self.set(server_id, &next, is_current)?;
        }
        Ok(())
    }

    /// `clearAll`: forgets every saved sign-in (onboarding reset).
    ///
    /// # Errors
    /// The store's error, or that this store cannot clear everything.
    fn clear_all(&self, _is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        Err(McpOAuthStoreError::plain("This MCP OAuth store cannot clear every sign-in."))
    }
}

/// The encrypted store's injected parts (`McpOAuthSessionSource`).
pub trait McpOAuthSessionSource: Send + Sync {
    /// The `serverId → ciphertext` map; an absent file is an empty map.
    fn read_map(&self) -> Result<BTreeMap<String, String>, McpOAuthStoreError>;

    /// Decrypt and parse one entry.
    fn decrypt(&self, ciphertext: &str) -> Result<McpOAuthSession, McpOAuthStoreError>;
}

#[derive(Debug, Default)]
struct CacheState {
    generation: u64,
    map: Option<(u64, BTreeMap<String, String>)>,
    sessions: BTreeMap<String, McpOAuthSession>,
}

/// `createMcpOAuthSessionCache`: sessions are cached per server after their first successful
/// read; every write, clear and rollback calls [`McpOAuthSessionCache::invalidate`], which also
/// discards reads in flight, so a stale read never repopulates the cache. Failures are never
/// cached, and callers get their own copy.
pub struct McpOAuthSessionCache {
    source: Arc<dyn McpOAuthSessionSource>,
    state: Mutex<CacheState>,
}

impl std::fmt::Debug for McpOAuthSessionCache {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpOAuthSessionCache").finish_non_exhaustive()
    }
}

impl McpOAuthSessionCache {
    /// A cache over `source`.
    pub fn new(source: Arc<dyn McpOAuthSessionSource>) -> Self {
        Self { source, state: Mutex::new(CacheState::default()) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CacheState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `get`: the server's saved session, or an empty one when it never signed in.
    pub fn get(&self, server_id: &str) -> Result<McpOAuthSession, McpOAuthStoreError> {
        let started = {
            let state = self.lock();
            if let Some(session) = state.sessions.get(server_id) {
                return Ok(session.clone());
            }
            state.generation
        };
        let cached_map = {
            let state = self.lock();
            state.map.as_ref().filter(|(generation, _)| *generation == started).map(|(_, map)| map.clone())
        };
        let map = match cached_map {
            Some(map) => map,
            None => {
                let loaded =
                    self.source.read_map().map_err(|_| McpOAuthStoreError::credential_storage_unavailable())?;
                let mut state = self.lock();
                if state.generation == started {
                    state.map = Some((started, loaded.clone()));
                }
                loaded
            }
        };
        let Some(ciphertext) = map.get(server_id) else { return Ok(McpOAuthSession::default()) };
        let session =
            self.source.decrypt(ciphertext).map_err(|_| McpOAuthStoreError::credential_storage_unavailable())?;
        {
            let mut state = self.lock();
            if state.generation == started {
                state.sessions.insert(server_id.to_owned(), session.clone());
            }
        }
        Ok(session)
    }

    /// `invalidate`: forget the map and every decrypted session, and supersede reads in flight.
    pub fn invalidate(&self) {
        let mut state = self.lock();
        state.generation += 1;
        state.map = None;
        state.sessions.clear();
    }
}

fn fs_error(error: std::io::Error) -> McpOAuthStoreError {
    McpOAuthStoreError::plain(format!("Could not read or write the MCP OAuth store: {error}"))
}

fn secrets_error(error: SecretsError) -> McpOAuthStoreError {
    McpOAuthStoreError::plain(format!("Secure credential storage failed: {error}"))
}

/// `mcp-oauth.json` over `aiden-secrets`: `serverId → base64(safeStorage ciphertext)`.
///
/// The file is written to a temporary file, synced and renamed with mode 0600; every mutation
/// invalidates the read cache whether it publishes, rolls back or fails part-way.
pub struct EncryptedSessionStore {
    path: PathBuf,
    storage: Arc<dyn Cipher>,
    cache: McpOAuthSessionCache,
    queue: Mutex<()>,
}

impl std::fmt::Debug for EncryptedSessionStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EncryptedSessionStore").field("path", &self.path).finish_non_exhaustive()
    }
}

struct FileSource {
    path: PathBuf,
    storage: Arc<dyn Cipher>,
}

impl McpOAuthSessionSource for FileSource {
    fn read_map(&self) -> Result<BTreeMap<String, String>, McpOAuthStoreError> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(error) => return Err(fs_error(error)),
        };
        let parsed = aiden_json::parse(&String::from_utf8_lossy(&bytes))
            .map_err(|error| McpOAuthStoreError::plain(format!("MCP OAuth store is not valid JSON: {error}")))?;
        let mut map = BTreeMap::new();
        if let Some(object) = parsed.as_object() {
            for (key, value) in object {
                if let Some(ciphertext) = value.as_str() {
                    map.insert(key.clone(), ciphertext.to_owned());
                }
            }
        }
        Ok(map)
    }

    fn decrypt(&self, ciphertext: &str) -> Result<McpOAuthSession, McpOAuthStoreError> {
        let decoded = STANDARD
            .decode(ciphertext)
            .map_err(|error| McpOAuthStoreError::plain(format!("MCP OAuth store entry is not base64: {error}")))?;
        let plain = self.storage.decrypt_string(&decoded).map_err(secrets_error)?;
        parse_mcp_oauth_session(&aiden_json::parse(&plain).unwrap_or(aiden_json::Value::Null))
            .map_err(McpOAuthStoreError::plain)
    }
}

/// The "secure storage cannot save" line.
pub const STORAGE_CANNOT_SAVE: &str = "Secure credential storage is unavailable. Cannot save the sign-in.";

impl EncryptedSessionStore {
    /// A store at `path` (typically `<userData>/mcp-oauth.json`) backed by `storage`.
    pub fn new(path: impl Into<PathBuf>, storage: Arc<dyn Cipher>) -> Self {
        let path = path.into();
        let source = Arc::new(FileSource { path: path.clone(), storage: Arc::clone(&storage) })
            as Arc<dyn McpOAuthSessionSource>;
        Self { path, storage, cache: McpOAuthSessionCache::new(source), queue: Mutex::new(()) }
    }

    fn read_map(&self) -> Result<BTreeMap<String, String>, McpOAuthStoreError> {
        FileSource { path: self.path.clone(), storage: Arc::clone(&self.storage) }.read_map()
    }

    fn write_map(&self, map: &BTreeMap<String, String>) -> Result<(), McpOAuthStoreError> {
        let mut object = aiden_json::Object::new();
        for (key, value) in map {
            object.insert(key.clone(), aiden_json::Value::from(value.as_str()));
        }
        let text = aiden_json::to_string_pretty(&aiden_json::Value::Object(object));
        let temporary = self.path.with_extension(format!("{}.tmp", uuid_suffix()));
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(fs_error)?;
        }
        write_private(&temporary, text.as_bytes())?;
        std::fs::rename(&temporary, &self.path).map_err(|error| {
            drop(std::fs::remove_file(&temporary));
            fs_error(error)
        })
    }

    /// Every credential-bearing read observes mutations admitted before it, then proves its
    /// generation is still current.
    fn mutate(
        &self,
        is_current: &dyn Fn() -> bool,
        operation: impl FnOnce() -> Result<(), McpOAuthStoreError>,
    ) -> Result<(), McpOAuthStoreError> {
        let _queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        self.cache.invalidate();
        let result = operation();
        self.cache.invalidate();
        if !is_current() {
            return Err(McpOAuthStoreError::plain(CREDENTIALS_CHANGED));
        }
        result
    }
}

fn uuid_suffix() -> String {
    use aiden_core::IdSource;
    aiden_core::RandomIds.uuid()
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), McpOAuthStoreError> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(fs_error)?;
    file.write_all(bytes).map_err(fs_error)?;
    file.sync_all().map_err(fs_error)?;
    Ok(())
}

impl McpOAuthSessionStore for EncryptedSessionStore {
    fn get(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<McpOAuthSession, McpOAuthStoreError> {
        let _queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if !is_current() {
            return Err(McpOAuthStoreError::plain(CREDENTIALS_CHANGED));
        }
        let session = self.cache.get(server_id)?;
        if !is_current() {
            return Err(McpOAuthStoreError::plain(CREDENTIALS_CHANGED));
        }
        Ok(session)
    }

    fn set(
        &self,
        server_id: &str,
        session: &McpOAuthSession,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        if !self.storage.is_encryption_available() {
            return Err(McpOAuthStoreError::plain(STORAGE_CANNOT_SAVE));
        }
        let encrypted = self.storage.encrypt_string(&session.to_json_text()).map_err(secrets_error)?;
        let ciphertext = STANDARD.encode(&encrypted);
        self.mutate(is_current, || {
            let mut map = self.read_map()?;
            map.insert(server_id.to_owned(), ciphertext);
            self.write_map(&map)
        })
    }

    fn clear(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        self.mutate(is_current, || {
            let mut map = self.read_map()?;
            if map.remove(server_id).is_some() {
                self.write_map(&map)?;
            }
            Ok(())
        })
    }

    fn update(
        &self,
        server_id: &str,
        mutate: &mut dyn FnMut(&McpOAuthSession) -> Option<McpOAuthSession>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        self.mutate(is_current, || {
            let current = {
                let ciphertext = {
                    let map = self.read_map()?;
                    map.get(server_id).cloned()
                };
                match ciphertext {
                    Some(ciphertext) => FileSource { path: self.path.clone(), storage: Arc::clone(&self.storage) }
                        .decrypt(&ciphertext)?,
                    None => McpOAuthSession::default(),
                }
            };
            let Some(next) = mutate(&current) else { return Ok(()) };
            let envelope = self.storage.encrypt_string(&next.to_json_text()).map_err(secrets_error)?;
            let mut map = self.read_map()?;
            map.insert(server_id.to_owned(), STANDARD.encode(&envelope));
            self.write_map(&map)
        })
    }

    fn clear_all(&self, is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        self.mutate(is_current, || if self.read_map()?.is_empty() { Ok(()) } else { self.write_map(&BTreeMap::new()) })
    }
}
