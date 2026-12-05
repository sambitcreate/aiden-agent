//! The two file primitives the stores need, matching `regular-file-read.ts` and
//! `durable-fs.ts` (`writeFileAtomic`): read only a regular file through `O_NOFOLLOW`, and
//! publish through a staged `.<name>.<uuid>.tmp` sibling, fsync, rename and a directory fsync.
//! The read and the staging name come from `aiden-fs`; the atomic write stays local for its
//! `beforePublish`/`afterPublish` hooks.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use aiden_core::IdSource;

use crate::SecretsError;

/// `readRegularUtf8File`: refuses symlinks, FIFOs and other non-regular files, and invalid UTF-8.
/// Goes through [`aiden_fs::read_regular_utf8_file`], whose open uses the platform's own
/// `O_NOFOLLOW` (the value differs between Linux architectures).
pub(crate) fn read_regular_utf8(path: &Path) -> Result<String, SecretsError> {
    aiden_fs::read_regular_utf8_file(path).map_err(|error| match error {
        aiden_fs::ReadError::Io(io) => SecretsError::Io(io),
        other => SecretsError::msg(other.to_string()),
    })
}

/// `stagedPathFor` (keeps `STAGED_NAME_HINT_BYTES` of the target name).
pub(crate) fn staged_path_for(target: &Path, ids: &dyn IdSource) -> PathBuf {
    aiden_fs::staged_path_for(target, ids)
}

/// `syncDirectory`.
pub(crate) fn sync_directory(directory: &Path) -> std::io::Result<()> {
    File::open(directory)?.sync_all()
}

/// Options for [`write_file_atomic`].
pub(crate) struct AtomicWrite<'a> {
    pub mode: u32,
    /// Runs after the staged file is durable and before the rename; an error aborts publication
    /// and removes the staged file.
    pub before_publish: &'a mut dyn FnMut() -> Result<(), SecretsError>,
    /// Runs right after the rename.
    pub after_publish: &'a mut dyn FnMut(),
}

/// `writeFileAtomic` with `mode` and `beforePublish`. Returns the directory fsync result
/// separately: the write is committed once the rename succeeds.
pub(crate) fn write_file_atomic(
    target: &Path,
    data: &[u8],
    ids: &dyn IdSource,
    options: AtomicWrite<'_>,
) -> Result<std::io::Result<()>, SecretsError> {
    let staged = staged_path_for(target, ids);
    let result = (|| -> Result<(), SecretsError> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(options.mode).open(&staged)?;
        file.write_all(data)?;
        file.set_permissions(fs::Permissions::from_mode(options.mode))?;
        file.sync_all()?;
        drop(file);
        (options.before_publish)()?;
        fs::rename(&staged, target)?;
        Ok(())
    })();
    if let Err(e) = result {
        fs::remove_file(&staged).ok();
        return Err(e);
    }
    (options.after_publish)();
    let directory = target.parent().unwrap_or_else(|| Path::new("."));
    Ok(sync_directory(directory))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// rust: a symlink to a regular file is refused, not followed (the hand-written
    /// `O_NOFOLLOW` this replaced was `O_LARGEFILE` on Linux arm64).
    #[test]
    fn a_symlink_to_a_regular_file_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real.json");
        fs::write(&real, "{}").expect("write");
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        assert_eq!(read_regular_utf8(&real).expect("regular file reads"), "{}");
        assert!(read_regular_utf8(&link).is_err(), "the symlink was followed");
    }
}
