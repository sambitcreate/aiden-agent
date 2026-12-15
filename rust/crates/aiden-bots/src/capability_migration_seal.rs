//! Sealed migration checkpoint for Bot capabilities:
//! `main/services/bot-capability-migration-seal.ts`.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::error::io_code;
use aiden_fs::private::{RealStorageIo, StorageIo};

const VERSION: i64 = 1;
/// `FILE`.
pub const BOT_CAPABILITY_MIGRATION_SEAL_FILE: &str = "bot-capability-migration-seal.json";
const MAX_BYTES: u64 = 512;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// A migration seal failure with the TS error message.
#[derive(Debug, thiserror::Error)]
pub enum BotCapabilitySealError {
    /// Root is not private/absolute.
    #[error("Bot capability migration seal requires a private absolute root.")]
    RootNotPrivate,
    /// Root is not a private directory.
    #[error("Bot capability migration seal root is not a private directory.")]
    RootNotDirectory,
    /// Root has the wrong owner.
    #[error("Bot capability migration seal root has the wrong owner.")]
    RootOwner,
    /// File is not a private regular file (symlink, hard link, directory).
    #[error("Bot capability migration seal is not a private regular file.")]
    NotRegular,
    /// File has the wrong owner.
    #[error("Bot capability migration seal has the wrong owner.")]
    FileOwner,
    /// Seal shape is invalid.
    #[error("Bot capability migration seal is invalid.")]
    Invalid,
    /// Clock returned an invalid timestamp.
    #[error("Invalid Bot migration seal clock.")]
    InvalidClock,
    /// I/O failure.
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// Options for [`BotCapabilityMigrationSeal`].
#[derive(Clone)]
pub struct BotCapabilityMigrationSealOptions {
    /// Private absolute root directory.
    pub root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Time source; defaults to the system clock.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

impl BotCapabilityMigrationSealOptions {
    /// Options rooted at one directory.
    pub fn new(root: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self { root: Arc::new(root), now: None }
    }

    /// Use a fixed clock.
    pub fn with_now(mut self, now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.now = Some(Arc::new(now));
        self
    }
}

/// The sealed migration checkpoint store.
pub struct BotCapabilityMigrationSeal {
    root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ids: RandomIds,
}

fn valid_timestamp(value: i64) -> bool {
    (0..=MAX_SAFE_INTEGER).contains(&value)
}

fn assert_owned(info: &fs::Metadata, label: &str, error: BotCapabilitySealError) -> Result<(), BotCapabilitySealError> {
    if info.uid() != RealStorageIo.uid() {
        let _ = label;
        return Err(error);
    }
    Ok(())
}

fn private_root(candidate: &Path) -> Result<PathBuf, BotCapabilitySealError> {
    if !candidate.is_absolute() {
        return Err(BotCapabilitySealError::RootNotPrivate);
    }
    let requested = aiden_fs::private::resolve_lexically(candidate, Path::new("/"));
    if requested == Path::new("/") {
        return Err(BotCapabilitySealError::RootNotPrivate);
    }
    // An existing folder is checked before it is changed, so a link's target keeps its permissions.
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&requested)?;
    let info = fs::symlink_metadata(&requested)?;
    if info.file_type().is_symlink() || !info.is_dir() {
        return Err(BotCapabilitySealError::RootNotDirectory);
    }
    assert_owned(&info, "Bot capability migration seal root", BotCapabilitySealError::RootOwner)?;
    fs::set_permissions(&requested, fs::Permissions::from_mode(0o700))?;
    Ok(fs::canonicalize(&requested)?)
}

fn read_private_seal(file: &Path) -> Result<Vec<u8>, BotCapabilitySealError> {
    let mut handle = match RealStorageIo.open_file(file) {
        Ok(handle) => handle,
        Err(error) if io_code(&error) == Some("ELOOP") => {
            return Err(BotCapabilitySealError::NotRegular);
        }
        Err(error) => return Err(BotCapabilitySealError::Io(error)),
    };
    let info = handle.metadata()?;
    if !info.is_file() || info.nlink() != 1 {
        return Err(BotCapabilitySealError::NotRegular);
    }
    assert_owned(&info, "Bot capability migration seal", BotCapabilitySealError::FileOwner)?;
    if info.len() == 0 || info.len() > MAX_BYTES {
        return Err(BotCapabilitySealError::Invalid);
    }
    if info.mode() & 0o777 != 0o600 {
        handle.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    let mut bytes = Vec::new();
    handle.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn parse_seal(bytes: &[u8]) -> Result<(), BotCapabilitySealError> {
    if bytes.is_empty() || bytes.len() as u64 > MAX_BYTES {
        return Err(BotCapabilitySealError::Invalid);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| BotCapabilitySealError::Invalid)?;
    let value = aiden_json::parse(text).map_err(|_| BotCapabilitySealError::Invalid)?;
    let Some(object) = value.as_object() else { return Err(BotCapabilitySealError::Invalid) };
    if object.len() != 2
        || object.get("version").and_then(aiden_json::Value::as_i64) != Some(VERSION)
        || !object.get("sealedAt").and_then(aiden_json::Value::as_i64).is_some_and(valid_timestamp)
    {
        return Err(BotCapabilitySealError::Invalid);
    }
    Ok(())
}

impl BotCapabilityMigrationSeal {
    /// Create the seal store.
    pub fn new(options: BotCapabilityMigrationSealOptions) -> Self {
        let now: Arc<dyn Fn() -> i64 + Send + Sync> =
            options.now.unwrap_or_else(|| Arc::new(|| SystemClock::new().now_ms()));
        Self { root: options.root, now, ids: RandomIds }
    }

    /// A seal store rooted at one directory.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self::new(BotCapabilityMigrationSealOptions::new(move || root.clone()))
    }

    /// Whether a valid seal file exists.
    pub fn is_sealed(&self) -> Result<bool, BotCapabilitySealError> {
        let root = private_root(&(self.root)())?;
        let file = root.join(BOT_CAPABILITY_MIGRATION_SEAL_FILE);
        match read_private_seal(&file) {
            Ok(bytes) => {
                parse_seal(&bytes)?;
                Ok(true)
            }
            Err(BotCapabilitySealError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Write the seal once; idempotent when already sealed.
    pub fn seal(&self) -> Result<(), BotCapabilitySealError> {
        if self.is_sealed()? {
            return Ok(());
        }
        let root = private_root(&(self.root)())?;
        let sealed_at = (self.now)();
        if !(0..=MAX_SAFE_INTEGER).contains(&sealed_at) {
            return Err(BotCapabilitySealError::InvalidClock);
        }
        let staged = root.join(format!(".{BOT_CAPABILITY_MIGRATION_SEAL_FILE}.{}.tmp", self.ids.uuid()));
        let bytes = format!("{{\"version\":{VERSION},\"sealedAt\":{sealed_at}}}");
        let outcome = (|| -> Result<(), BotCapabilitySealError> {
            let mut handle = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&staged)?;
            handle.write_all(bytes.as_bytes())?;
            handle.sync_all()?;
            drop(handle);
            let destination = root.join(BOT_CAPABILITY_MIGRATION_SEAL_FILE);
            fs::rename(&staged, &destination)?;
            parse_seal(&read_private_seal(&destination)?)?;
            let directory = File::open(&root)?;
            directory.sync_all()?;
            Ok(())
        })();
        if outcome.is_err() {
            let _removed = fs::remove_file(&staged);
        }
        outcome
    }
}
