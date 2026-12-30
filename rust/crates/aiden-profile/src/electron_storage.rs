//! What the Electron app keeps in Chromium's Local Storage (`<userData>/Local Storage/leveldb`):
//! unsent messages and view choices. It is only ever read, never locked, repaired or written, so
//! the person can go back to Electron and find everything as it was.

mod leveldb;
mod snappy;

use std::collections::BTreeMap;
use std::path::Path;

use aiden_fs::ReadError;

/// Chromium's key prefix for the window's page: `rendererOrigin()` of a packaged build
/// (`main/windows/window-paths.ts`), then the zero that ends an origin.
const PAGE: &[u8] = b"_file://\0";

/// Why Electron's Local Storage could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ElectronStorageError {
    /// A file could not be read.
    #[error("{0}")]
    Read(#[from] ReadError),
    /// A file is not what Chromium writes.
    #[error("{0} is damaged")]
    Damaged(String),
}

/// The entries of the Electron window's `localStorage`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ElectronLocalStorage(BTreeMap<String, String>);

impl ElectronLocalStorage {
    /// Reads the storage under `user_data`; `None` when Electron never ran there.
    ///
    /// # Errors
    /// A file that can't be read or is damaged. Nothing is taken then: half a database could bring
    /// back words the person has deleted.
    pub fn read(user_data: &Path) -> Result<Option<Self>, ElectronStorageError> {
        let Some(entries) = leveldb::read(&user_data.join("Local Storage").join("leveldb"))? else { return Ok(None) };
        let text = |(key, value): (Vec<u8>, Vec<u8>)| Some((decode(key.strip_prefix(PAGE)?)?, decode(&value)?));
        Ok(Some(Self(entries.into_iter().filter_map(text).collect())))
    }

    /// `localStorage.getItem`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    /// Every entry whose key starts with `prefix`: the rest of its key, and its value.
    pub fn with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.0.iter().filter_map(move |(key, value)| Some((key.strip_prefix(prefix)?, value.as_str())))
    }
}

/// Chromium's `String16` bytes: 0 before UTF-16, 1 before Latin-1.
fn decode(bytes: &[u8]) -> Option<String> {
    match bytes.split_first()? {
        (0, utf16) => {
            let units: Vec<u16> =
                utf16.chunks_exact(2).filter_map(|pair| Some(u16::from_le_bytes(pair.try_into().ok()?))).collect();
            Some(String::from_utf16_lossy(&units))
        }
        (1, latin1) => Some(latin1.iter().copied().map(char::from).collect()),
        _ => None,
    }
}

/// The secret Electron mixes into the ids its pages see for microphones and speakers
/// (`<userData>/Preferences`).
#[must_use]
pub fn electron_device_id_salt(user_data: &Path) -> Option<String> {
    let preferences =
        aiden_json::parse(&aiden_fs::read_regular_utf8_file(&user_data.join("Preferences")).ok()?).ok()?;
    Some(preferences.get("electron")?.get("media")?.get("device_id_salt")?.as_str()?.to_owned())
}
