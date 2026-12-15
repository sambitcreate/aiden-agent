//! Private JSON files under a profile: the one write path every per-Bot store shares.
//!
//! The TS stores all publish with `writeJsonAtomic(file, value, { mode: 0o600, mkdirMode: 0o700 })`
//! (`main/services/durable-fs.ts`): compact JSON, a staged sibling, `fsync`, then `rename`.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use aiden_fs::{StoreError, WriteAtomic, WriteJson, write_json_atomic};
use serde::Serialize;

/// Publish `value` as compact JSON, `0600` in a `0700` directory.
pub(crate) fn write_private_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    write_private_json_fenced(path, value, None)
}

/// [`write_private_json`] with a `beforePublish` fence that runs just before the rename.
pub(crate) fn write_private_json_fenced(
    path: &Path,
    value: &impl Serialize,
    before_publish: Option<&dyn Fn() -> Result<(), StoreError>>,
) -> Result<(), String> {
    let value = serde_json::to_value(value).map_err(|error| error.to_string())?;
    write_json_atomic(
        path,
        &aiden_json::Value::from(value),
        WriteJson {
            space: None,
            trailing_newline: false,
            write: WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), before_publish, ..WriteAtomic::default() },
        },
    )
    .map_err(|error| error.to_string())
}

/// The file's text; `None` when it doesn't exist. Every other failure is the caller's to handle.
pub(crate) fn read_text(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// `createKeyedSerial`: one action per key at a time, and no entry kept for an idle key.
#[derive(Debug, Default)]
pub(crate) struct KeyedLocks {
    locks: Mutex<HashMap<String, Weak<Mutex<()>>>>,
}

impl KeyedLocks {
    /// Run `action` while holding `key`.
    pub(crate) fn with<T>(&self, key: &str, action: impl FnOnce() -> T) -> T {
        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(|error| error.into_inner());
            match locks.get(key).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    locks.retain(|_, held| held.strong_count() > 0);
                    let lock = Arc::new(Mutex::new(()));
                    locks.insert(key.to_owned(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        let _held = lock.lock().unwrap_or_else(|error| error.into_inner());
        action()
    }
}

/// At most `limit` Unicode scalars (`[...text].length <= limit`).
pub(crate) fn within_chars(text: &str, limit: usize) -> bool {
    text.chars().count() <= limit
}

/// JavaScript's `text.slice(0, units)` for UTF-16 units, never splitting a scalar.
pub(crate) fn slice_utf16(text: &str, units: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|ch| {
            used += ch.len_utf16();
            used <= units
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Rust-only: the file and its directory are private, and the bytes are compact JSON.
    #[cfg(unix)]
    #[test]
    fn writes_are_private_and_compact() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("bots/a/notes.json");
        write_private_json(&file, &json!({ "b": 1, "a": ["x"] })).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"b":1,"a":["x"]}"#);
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(file.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    }

    /// Rust-only: a refused fence leaves the previous file in place.
    #[test]
    fn a_refused_fence_publishes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("log.json");
        write_private_json(&file, &json!([1])).unwrap();
        let refuse = || Err(StoreError::NotCurrent);
        assert!(write_private_json_fenced(&file, &json!([2]), Some(&refuse)).is_err());
        assert_eq!(read_text(&file).unwrap().as_deref(), Some("[1]"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
