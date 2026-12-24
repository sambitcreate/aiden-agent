//! Ports `main/services/schedule-run-ledger.ts` (`assertPrivatePath`, `checkFiles`).
//!
//! Where a private SQLite database lives, and the proof that it is still the same file.
//!
//! SQLite opens a database by path and creates `-wal`/`-shm` beside it, so a file swapped for a
//! symlink or a second hard link could send private rows somewhere else. [`PrivateSqliteFile::claim`]
//! creates or adopts the file without following links; [`PrivateSqliteFile::check`] proves before
//! each use that the folder, the database and its sidecars are still private and unchanged.

use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use crate::error::StoreError;
use crate::read::{FileIdentity, O_NOFOLLOW};

/// `-wal` and `-shm`.
const SIDECARS: [&str; 2] = ["-wal", "-shm"];

/// A private folder and the database file inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateSqliteFile {
    folder: PathBuf,
    path: PathBuf,
    folder_id: (u64, u64),
    file_id: (u64, u64),
}

impl PrivateSqliteFile {
    /// Create `folder` (0700) and `folder/filename` (0600) when missing, or adopt what is there.
    /// Anything that is not a plain, single-link, user-owned file or folder is refused.
    pub fn claim(folder: &Path, filename: &str) -> Result<Self, StoreError> {
        fs::create_dir_all(folder).map_err(|error| StoreError::io(&error, "mkdir", folder))?;
        let folder_id = private_identity(folder, true)?;
        let path = folder.join(filename);
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(O_NOFOLLOW)
            .open(&path)
            .and_then(|file| file.metadata())
            .map_err(|error| StoreError::io(&error, "open", &path))?;
        let file_id = private_identity(&path, false)?;
        if file_id != (opened.dev(), opened.ino()) {
            return Err(StoreError::UnsafeStorage(path.display().to_string()));
        }
        let claimed = Self { folder: folder.to_path_buf(), path, folder_id, file_id };
        claimed.check()?;
        Ok(claimed)
    }

    /// The database file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the folder, database and sidecars are still the claimed, private ones.
    pub fn check(&self) -> Result<(), StoreError> {
        if private_identity(&self.folder, true)? != self.folder_id
            || private_identity(&self.path, false)? != self.file_id
        {
            return Err(StoreError::UnsafeStorage(self.path.display().to_string()));
        }
        for sidecar in sidecars(&self.path) {
            match private_identity(&sidecar, false) {
                Err(error) if !error.is_not_found() => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }
}

/// Check that `path` is a private single-link file of this user, without following links.
pub fn private_file_identity(path: &Path) -> Result<FileIdentity, StoreError> {
    let (device, inode) = private_identity(path, false)?;
    Ok(FileIdentity { device, inode })
}

/// The `-wal` and `-shm` files of a database.
pub fn sidecars(path: &Path) -> [PathBuf; 2] {
    SIDECARS.map(|suffix| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    })
}

/// Check one path without following links, tighten its mode, and return its device and inode.
fn private_identity(path: &Path, folder: bool) -> Result<(u64, u64), StoreError> {
    let info = fs::symlink_metadata(path).map_err(|error| StoreError::io(&error, "lstat", path))?;
    let right_kind = if folder { info.is_dir() } else { info.is_file() && info.nlink() == 1 };
    if !right_kind || info.uid() != rustix::process::getuid().as_raw() {
        return Err(StoreError::UnsafeStorage(path.display().to_string()));
    }
    let mode = if folder { 0o700 } else { 0o600 };
    if info.mode() & 0o7777 != mode {
        match fs::set_permissions(path, fs::Permissions::from_mode(mode)) {
            // SQLite removes its sidecars when the last connection closes.
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(StoreError::io(&error, "chmod", path));
            }
            _ => {}
        }
    }
    Ok((info.dev(), info.ino()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_swapped_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let claimed = PrivateSqliteFile::claim(&root, "db.sqlite").unwrap();
        assert_eq!(fs::metadata(&root).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(claimed.path()).unwrap().mode() & 0o777, 0o600);
        claimed.check().unwrap();

        let outside = dir.path().join("outside");
        fs::write(&outside, "x").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("db.sqlite-wal")).unwrap();
        assert!(matches!(claimed.check(), Err(StoreError::UnsafeStorage(_))));
        fs::remove_file(root.join("db.sqlite-wal")).unwrap();

        fs::hard_link(claimed.path(), dir.path().join("second-name")).unwrap();
        assert!(claimed.check().is_err());
        fs::remove_file(dir.path().join("second-name")).unwrap();
        claimed.check().unwrap();

        fs::rename(&outside, claimed.path()).unwrap();
        assert!(claimed.check().is_err());

        std::os::unix::fs::symlink(dir.path().join("elsewhere"), root.join("linked.sqlite")).unwrap();
        assert!(PrivateSqliteFile::claim(&root, "linked.sqlite").is_err());
        assert!(!dir.path().join("elsewhere").exists());
    }
}
