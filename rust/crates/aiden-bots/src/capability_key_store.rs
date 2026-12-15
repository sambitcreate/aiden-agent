//! Installation-stable private opaque capability key:
//! `main/services/bot-capability-key-store.ts`.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_fs::error::io_code;
use aiden_fs::private::{RealStorageIo, StorageIo};

/// `BOT_CAPABILITY_OPAQUE_KEY_BYTES` (`main/services/bot-capability-bindings.ts`).
pub const BOT_CAPABILITY_OPAQUE_KEY_BYTES: u32 = 32;

/// `BOT_CAPABILITY_OPAQUE_KEY_FILENAME`.
pub const BOT_CAPABILITY_OPAQUE_KEY_FILENAME: &str = "capability-opaque-key.bin";
const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
const PRIVATE_FILE_MODE: u32 = 0o600;

/// An opaque key store failure with the TS error message.
#[derive(Debug, thiserror::Error)]
pub enum BotCapabilityKeyError {
    /// Root is not absolute.
    #[error("Bot capability key storage requires an absolute private root.")]
    RootNotAbsolute,
    /// Root is a filesystem root.
    #[error("Bot capability key storage cannot use a filesystem root.")]
    FilesystemRoot,
    /// Root is not a private directory.
    #[error("Bot capability key root is not a private directory.")]
    RootNotPrivate,
    /// Root has the wrong owner.
    #[error("Bot capability key root is not owned by the current user.")]
    RootOwner,
    /// Key file is not a private regular file.
    #[error("Bot capability key is not a private regular file.")]
    NotRegular,
    /// Key file has the wrong owner.
    #[error("Bot capability key is not owned by the current user.")]
    FileOwner,
    /// Key file has the wrong length.
    #[error("Bot capability key has an invalid length and was preserved.")]
    InvalidLength,
    /// Key file changed while being read.
    #[error("Bot capability key changed while it was being read.")]
    ChangedWhileReading,
    /// Root escaped.
    #[error("Bot capability key escaped its private root.")]
    Escaped,
    /// Generator returned the wrong length.
    #[error("Bot capability key generator returned an invalid length.")]
    InvalidGenerator,
    /// I/O failure.
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// Options for [`BotCapabilityOpaqueKeyStore`].
#[derive(Clone)]
pub struct BotCapabilityOpaqueKeyStoreOptions {
    /// Private absolute root directory.
    pub root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Key generator; defaults to 32 random bytes.
    pub random_key: Option<Arc<dyn Fn() -> Vec<u8> + Send + Sync>>,
}

impl BotCapabilityOpaqueKeyStoreOptions {
    /// Options rooted at one directory.
    pub fn new(root: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self { root: Arc::new(root), random_key: None }
    }

    /// Use a fixed key generator.
    pub fn with_random_key(mut self, random_key: impl Fn() -> Vec<u8> + Send + Sync + 'static) -> Self {
        self.random_key = Some(Arc::new(random_key));
        self
    }
}

/// The key store with one cached load.
pub struct BotCapabilityOpaqueKeyStore {
    options: BotCapabilityOpaqueKeyStoreOptions,
    cached: Mutex<Option<(Vec<u8>, bool)>>,
}

fn assert_private_root(candidate: &Path) -> Result<PathBuf, BotCapabilityKeyError> {
    if !candidate.is_absolute() {
        return Err(BotCapabilityKeyError::RootNotAbsolute);
    }
    let resolved = aiden_fs::private::resolve_lexically(candidate, Path::new("/"));
    if resolved == Path::new("/") {
        return Err(BotCapabilityKeyError::FilesystemRoot);
    }
    Ok(resolved)
}

fn ensure_private_root(candidate: &Path) -> Result<PathBuf, BotCapabilityKeyError> {
    let requested = assert_private_root(candidate)?;
    // Only missing folders get the mode here: an existing one is checked before it is changed, so a
    // link in its place never has its target's permissions rewritten.
    fs::DirBuilder::new().recursive(true).mode(PRIVATE_DIRECTORY_MODE).create(&requested)?;
    let info = fs::symlink_metadata(&requested)?;
    if info.file_type().is_symlink() || !info.is_dir() {
        return Err(BotCapabilityKeyError::RootNotPrivate);
    }
    if info.uid() != RealStorageIo.uid() {
        return Err(BotCapabilityKeyError::RootOwner);
    }
    fs::set_permissions(&requested, fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE))?;
    Ok(fs::canonicalize(&requested)?)
}

fn read_exact_private_key(file: &Path) -> Result<Vec<u8>, BotCapabilityKeyError> {
    let mut handle = match RealStorageIo.open_file(file) {
        Ok(handle) => handle,
        Err(error) if io_code(&error) == Some("ELOOP") => {
            return Err(BotCapabilityKeyError::NotRegular);
        }
        Err(error) => return Err(BotCapabilityKeyError::Io(error)),
    };
    let info = handle.metadata()?;
    if !info.is_file() || info.nlink() != 1 {
        return Err(BotCapabilityKeyError::NotRegular);
    }
    if info.uid() != RealStorageIo.uid() {
        return Err(BotCapabilityKeyError::FileOwner);
    }
    if info.len() != u64::from(BOT_CAPABILITY_OPAQUE_KEY_BYTES) {
        return Err(BotCapabilityKeyError::InvalidLength);
    }
    if info.mode() & 0o777 != PRIVATE_FILE_MODE {
        handle.set_permissions(fs::Permissions::from_mode(PRIVATE_FILE_MODE))?;
    }
    let mut value = Vec::new();
    handle.read_to_end(&mut value)?;
    if value.len() != BOT_CAPABILITY_OPAQUE_KEY_BYTES as usize {
        return Err(BotCapabilityKeyError::ChangedWhileReading);
    }
    Ok(value)
}

impl BotCapabilityOpaqueKeyStore {
    /// Create the key store.
    pub fn new(options: BotCapabilityOpaqueKeyStoreOptions) -> Self {
        Self { options, cached: Mutex::new(None) }
    }

    /// A key store rooted at one directory.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self::new(BotCapabilityOpaqueKeyStoreOptions::new(move || root.clone()))
    }

    fn load_uncached(&self) -> Result<(Vec<u8>, bool), BotCapabilityKeyError> {
        let root = ensure_private_root(&(self.options.root)())?;
        let file = root.join(BOT_CAPABILITY_OPAQUE_KEY_FILENAME);
        if file.parent() != Some(root.as_path()) {
            return Err(BotCapabilityKeyError::Escaped);
        }
        match read_exact_private_key(&file) {
            Ok(key) => return Ok((key, false)),
            Err(BotCapabilityKeyError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let generated = match &self.options.random_key {
            Some(generator) => generator(),
            None => {
                let mut bytes = vec![0u8; BOT_CAPABILITY_OPAQUE_KEY_BYTES as usize];
                getrandom::fill(&mut bytes)
                    .map_err(|error| BotCapabilityKeyError::Io(std::io::Error::other(error.to_string())))?;
                bytes
            }
        };
        if generated.len() != BOT_CAPABILITY_OPAQUE_KEY_BYTES as usize {
            return Err(BotCapabilityKeyError::InvalidGenerator);
        }
        let mut handle = match OpenOptions::new().write(true).create_new(true).mode(PRIVATE_FILE_MODE).open(&file) {
            Ok(handle) => handle,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Ok((read_exact_private_key(&file)?, false));
            }
            Err(error) => return Err(BotCapabilityKeyError::Io(error)),
        };
        handle.write_all(&generated)?;
        handle.set_permissions(fs::Permissions::from_mode(PRIVATE_FILE_MODE))?;
        handle.sync_all()?;
        drop(handle);
        File::open(&root)?.sync_all()?;
        Ok((generated, true))
    }

    fn load_cached(&self) -> Result<(Vec<u8>, bool), BotCapabilityKeyError> {
        let mut cached = self.cached.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((key, created)) = cached.as_ref() {
            return Ok((key.clone(), *created));
        }
        let loaded = self.load_uncached()?;
        *cached = Some(loaded.clone());
        Ok(loaded)
    }

    /// Load the key, copying it at the boundary.
    pub fn load(&self) -> Result<Vec<u8>, BotCapabilityKeyError> {
        Ok(self.load_cached()?.0)
    }

    /// Load the key and whether this call created the file.
    pub fn load_with_metadata(&self) -> Result<(Vec<u8>, bool), BotCapabilityKeyError> {
        self.load_cached()
    }
}
