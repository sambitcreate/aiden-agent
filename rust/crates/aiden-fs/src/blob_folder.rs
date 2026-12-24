//! Ports the blob folders beside `main/services/{tool-output,generative-ui-artifact,display-image-artifact}-store.ts` indexes.
//!
//! `<index stem>-blobs/`: one private file per payload, so a change to the index does not rewrite
//! every payload. Files are 0600 in a 0700 folder, written once and never changed.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::durable::{WriteAtomic, write_file_atomic};
use crate::error::{ReadError, StoreError};
use crate::read::read_regular_file;
use crate::sha256::sha256_hex;

/// The payload files of one index.
#[derive(Debug, Clone)]
pub struct BlobFolder {
    path: PathBuf,
    extension: &'static str,
    is_name: fn(&str) -> bool,
}

impl BlobFolder {
    /// The folder for the index at `index` (`<dir>/<stem>.json`), holding `<name>.<extension>` for
    /// names `is_name` accepts. A symlink or a file in its place is refused; a missing folder is
    /// created by the first write.
    pub fn beside(index: &Path, extension: &'static str, is_name: fn(&str) -> bool) -> Result<Self, StoreError> {
        let mut folder = index.file_stem().unwrap_or_default().to_owned();
        folder.push("-blobs");
        let path = index.with_file_name(folder);
        match fs::symlink_metadata(&path) {
            Ok(info) if !info.is_dir() => return Err(StoreError::UnsafeStorage(path.display().to_string())),
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(StoreError::io(&error, "lstat", &path));
            }
            _ => {}
        }
        Ok(Self { path, extension, is_name })
    }

    fn file(&self, name: &str) -> Result<PathBuf, StoreError> {
        if !(self.is_name)(name) {
            return Err(StoreError::other("Invalid stored payload name."));
        }
        Ok(self.path.join(format!("{name}.{}", self.extension)))
    }

    /// Write a new payload; an existing one is never replaced.
    pub fn create(&self, name: &str, bytes: &[u8]) -> Result<(), StoreError> {
        let options =
            WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), exclusive: true, ..WriteAtomic::default() };
        write_file_atomic(&self.file(name)?, bytes, options)
    }

    /// Write a payload named by its SHA-256. One that is already there must have that hash.
    pub fn create_hashed(&self, hash: &str, bytes: &[u8]) -> Result<(), StoreError> {
        if fs::symlink_metadata(self.file(hash)?).is_err() {
            return self.create(hash, bytes);
        }
        match self.read_hashed(hash, bytes.len() as u64) {
            Some(_) => Ok(()),
            None => Err(StoreError::other("A stored payload does not match its hash.")),
        }
    }

    /// Read a payload of at most `max_bytes`.
    pub fn read(&self, name: &str, max_bytes: u64) -> Result<Vec<u8>, ReadError> {
        let file = self.file(name).map_err(|_| io::Error::from(io::ErrorKind::NotFound))?;
        read_regular_file(&file, Some(max_bytes), None)
    }

    /// The payload with this SHA-256, unless it is missing, changed or larger than `max_bytes`.
    pub fn read_hashed(&self, hash: &str, max_bytes: u64) -> Option<Vec<u8>> {
        self.read(hash, max_bytes).ok().filter(|bytes| sha256_hex(bytes) == hash)
    }

    /// Delete every payload `keep` does not name. Other files are left alone.
    pub fn sweep(&self, keep: impl Fn(&str) -> bool) {
        let Ok(entries) = fs::read_dir(&self.path) else { return };
        for entry in entries.flatten() {
            let file = entry.file_name();
            let name = file.to_str().and_then(|file| file.strip_suffix(self.extension)?.strip_suffix('.'));
            if name.is_some_and(|name| (self.is_name)(name) && !keep(name)) {
                fs::remove_file(entry.path()).ok();
            }
        }
    }
}

/// Whether `name` is a lowercase SHA-256.
pub fn is_sha256_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    #[test]
    fn payloads_are_private_verified_and_swept_without_touching_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let open = || BlobFolder::beside(&dir.path().join("things.json"), "bin", is_sha256_name);
        let blobs = open().unwrap();
        let (kept, gone) = (sha256_hex(b"kept"), sha256_hex(b"gone"));
        blobs.create_hashed(&kept, b"kept").unwrap();
        blobs.create_hashed(&kept, b"kept").unwrap();
        blobs.create_hashed(&gone, b"gone").unwrap();
        let folder = dir.path().join("things-blobs");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&folder), mode(&folder.join(format!("{kept}.bin")))), (0o700, 0o600));

        fs::write(folder.join("notes.bin"), "not ours").unwrap();
        blobs.sweep(|name| name == kept);
        assert_eq!(blobs.read_hashed(&kept, 10).as_deref(), Some(&b"kept"[..]));
        assert!(blobs.read_hashed(&gone, 10).is_none());
        assert!(folder.join("notes.bin").exists());

        fs::write(folder.join(format!("{kept}.bin")), "tampered").unwrap();
        assert!(blobs.read_hashed(&kept, 10).is_none());
        assert!(blobs.create_hashed(&kept, b"kept").is_err(), "a tampered payload is not taken for the real one");
        assert!(blobs.read("../things", 10).is_err());

        fs::rename(&folder, dir.path().join("elsewhere")).unwrap();
        symlink(dir.path().join("elsewhere"), &folder).unwrap();
        assert!(open().is_err());
    }
}
