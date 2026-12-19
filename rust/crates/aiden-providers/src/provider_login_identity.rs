//! `main/services/provider-login-identity.ts`: a lazy identity of this installation, used only
//! when a provider's explicit login asks for one.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use aiden_core::{IdSource, RandomIds};

const INVALID: &str = "Invalid provider login identity file.";
const MAX_BYTES: u64 = 128;

/// Whether `text` is a random (version 4) UUID.
pub(crate) fn is_uuid_v4(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            14 => *byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b' | b'A' | b'B'),
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `createProviderLoginDeviceId(filePath)`.
pub struct ProviderLoginDeviceId {
    file_path: Box<dyn Fn() -> PathBuf + Send + Sync>,
    cached: Mutex<Option<String>>,
}

impl std::fmt::Debug for ProviderLoginDeviceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderLoginDeviceId").finish_non_exhaustive()
    }
}

/// Removes the private temporary file when the identity has been published, or could not be.
struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        drop(std::fs::remove_file(&self.0));
    }
}

impl ProviderLoginDeviceId {
    /// The identity kept at `file_path`; nothing is read or written until it is asked for.
    pub fn new(file_path: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self { file_path: Box::new(file_path), cached: Mutex::new(None) }
    }

    /// The identity, created on the first call of this installation.
    ///
    /// # Errors
    /// When the file is redirected, oversized or not an identity (it is never replaced), or when
    /// it cannot be read or written.
    pub fn get(&self) -> Result<String, String> {
        let mut cached = self.cached.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(id) = cached.as_ref() {
            return Ok(id.clone());
        }
        let destination = (self.file_path)();
        let id = match read(&destination)? {
            Some(id) => id,
            None => {
                publish(&destination)?;
                read(&destination)?.ok_or_else(|| INVALID.to_owned())?
            }
        };
        *cached = Some(id.clone());
        Ok(id)
    }
}

/// The stored identity, or `None` when there is no file yet. Never follows a link.
fn read(destination: &std::path::Path) -> Result<Option<String>, String> {
    let described = match std::fs::symlink_metadata(destination) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !described.is_file() || described.len() > MAX_BYTES {
        return Err(INVALID.to_owned());
    }
    let file = File::open(destination).map_err(|error| error.to_string())?;
    // The opened file must be the one just described, not a link put there since.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata().map_err(|error| error.to_string())?;
        if (opened.dev(), opened.ino()) != (described.dev(), described.ino()) {
            return Err(INVALID.to_owned());
        }
    }
    let mut text = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(|_| INVALID.to_owned())?;
    let id = text.trim();
    if text.len() as u64 > MAX_BYTES || !is_uuid_v4(id) {
        return Err(INVALID.to_owned());
    }
    Ok(Some(id.to_owned()))
}

/// Publishes a complete file without replacing a concurrent process's identity.
fn publish(destination: &std::path::Path) -> Result<(), String> {
    let described = |error: std::io::Error| error.to_string();
    let parent = destination.parent().ok_or_else(|| INVALID.to_owned())?;
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        folder.mode(0o700);
        options.mode(0o600);
    }
    folder.create(parent).map_err(described)?;
    let mut name = destination.as_os_str().to_owned();
    name.push(format!(".{}.tmp", RandomIds.uuid()));
    let temporary = PathBuf::from(name);
    let mut file = options.open(&temporary).map_err(described)?;
    let temporary = Temporary(temporary);
    file.write_all(format!("{}\n", RandomIds.uuid()).as_bytes()).map_err(described)?;
    file.sync_all().map_err(described)?;
    drop(file);
    match std::fs::hard_link(&temporary.0, destination) {
        Ok(()) => {
            #[cfg(unix)]
            File::open(parent).and_then(|folder| folder.sync_all()).map_err(described)?;
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(described(error)),
    }
}
