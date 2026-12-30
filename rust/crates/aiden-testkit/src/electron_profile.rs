//! What Electron leaves in a profile, recorded with the Electron that Aiden ships and made-up
//! words (`rust/tools/ts-fixtures/storage/local-storage.mjs`).

use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::Value;

/// Where the recording is.
const RECORDING: &str = include_str!("../fixtures/electron-local-storage.json");

/// The recorded profile.
#[derive(Debug, Clone)]
pub struct ElectronProfile {
    /// The window's `localStorage` as Electron read it back: a string for each key.
    pub local_storage: serde_json::Map<String, Value>,
    files: Vec<(PathBuf, Vec<u8>)>,
}

impl ElectronProfile {
    /// Reads the recording.
    ///
    /// # Panics
    /// When the recording is not what the script writes.
    #[must_use]
    pub fn recorded() -> Self {
        let recording: Value = done("the recording", serde_json::from_str(RECORDING));
        let map = |key: &str| recording[key].as_object().cloned().unwrap_or_else(|| panic!("no {key} was recorded"));
        let bytes = |value: &Value| {
            let encoded = value.as_str().unwrap_or_default();
            done("a recorded file", base64::engine::general_purpose::STANDARD.decode(encoded))
        };
        Self {
            local_storage: map("localStorage"),
            files: map("files").iter().map(|(name, value)| (PathBuf::from(name), bytes(value))).collect(),
        }
    }

    /// Puts the files in `user_data`, as the last quit of Electron left them.
    ///
    /// # Panics
    /// When a file can't be written.
    pub fn write_to(&self, user_data: &Path) {
        for (name, bytes) in &self.files {
            let path = user_data.join(name);
            done(name.display(), std::fs::create_dir_all(path.parent().unwrap_or(user_data)));
            done(name.display(), std::fs::write(&path, bytes));
        }
    }

    /// Checks that nothing in `user_data` was changed, removed or added beside Electron's files.
    ///
    /// # Panics
    /// When something was.
    pub fn assert_untouched(&self, user_data: &Path) {
        for (name, bytes) in &self.files {
            assert!(done(name.display(), std::fs::read(user_data.join(name))) == *bytes, "{} changed", name.display());
        }
        let leveldb = Path::new("Local Storage").join("leveldb");
        let found = done(leveldb.display(), std::fs::read_dir(user_data.join(&leveldb))).count();
        assert_eq!(found, self.files.iter().filter(|(name, _)| name.starts_with(&leveldb)).count(), "files were added");
    }
}

fn done<T, E: std::fmt::Display>(what: impl std::fmt::Display, result: Result<T, E>) -> T {
    result.unwrap_or_else(|error| panic!("{what}: {error}"))
}
