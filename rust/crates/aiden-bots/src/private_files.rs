//! Checks and writes shared by the two owned Bot-service files under one private root
//! (`main/services/bot-managed-workspace.ts`, `main/services/bot-lifecycle-journal.ts`).
//!
//! Every error is the plain message the TypeScript threw.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use aiden_core::{IdSource, RandomIds};
use aiden_fs::private::{RealStorageIo, StorageIo, resolve_lexically};
use aiden_fs::{decode_utf8, read_regular_file};
use serde::Serialize;
use serde_json::Value;

/// Mode of every directory Aiden owns here.
pub(crate) const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
/// Mode of every file Aiden owns here.
pub(crate) const PRIVATE_FILE_MODE: u32 = 0o600;

/// A custom directory sync, as the TypeScript `syncDirectory` option.
pub(crate) type SyncDirectory = Box<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;
/// The TypeScript `onDurabilityWarning` option.
pub(crate) type DurabilityWarning = Box<dyn Fn(&str) + Send + Sync>;

pub(crate) fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// `lstat`, with `None` for a missing path.
pub(crate) fn lstat_optional(path: &Path) -> Result<Option<Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(info) => Ok(Some(info)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(text(error)),
    }
}

pub(crate) fn assert_owned_by_current_user(info: &Metadata, label: &str) -> Result<(), String> {
    if info.uid() == RealStorageIo.uid() {
        return Ok(());
    }
    Err(format!("{label} is not owned by the current user."))
}

pub(crate) fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(text)
}

pub(crate) fn repair_mode(path: &Path, info: &Metadata, mode: u32) -> Result<(), String> {
    if info.mode() & 0o777 == mode { Ok(()) } else { set_mode(path, mode) }
}

/// A regular file, not a symbolic link, with no second name.
pub(crate) fn is_private_regular_file(info: &Metadata) -> bool {
    info.file_type().is_file() && info.nlink() == 1
}

/// `candidate` resolved, when it is absolute and not a filesystem root.
pub(crate) fn assert_safe_root(candidate: &Path, label: &str) -> Result<PathBuf, String> {
    if !candidate.is_absolute() {
        return Err(format!("{label} requires an absolute private root."));
    }
    let resolved = resolve_lexically(candidate, Path::new("/"));
    if resolved.parent().is_none() {
        return Err(format!("{label} cannot use a filesystem root."));
    }
    Ok(resolved)
}

/// Read strict UTF-8 JSON through a descriptor that follows no link and stops at `max_bytes`.
pub(crate) fn read_json(file: &Path, max_bytes: u64) -> Result<Value, String> {
    let bytes = read_regular_file(file, Some(max_bytes), None).map_err(text)?;
    serde_json::from_str(decode_utf8(&bytes).map_err(text)?).map_err(text)
}

/// Exclusively create `path` holding `value` as one compact JSON line, synced.
pub(crate) fn write_new_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(value).map_err(text)?;
    bytes.push(b'\n');
    let mut file = OpenOptions::new().write(true).create_new(true).mode(PRIVATE_FILE_MODE).open(path).map_err(text)?;
    file.write_all(&bytes).map_err(text)?;
    file.set_permissions(fs::Permissions::from_mode(PRIVATE_FILE_MODE)).map_err(text)?;
    file.sync_all().map_err(text)
}

/// Publish `value` at `<root>/<filename>` through a synced sibling and a rename.
pub(crate) fn replace_json(root: &Path, filename: &str, value: &impl Serialize) -> Result<(), String> {
    let temporary = root.join(format!(".{filename}.{}.tmp", RandomIds.uuid()));
    let published =
        write_new_json(&temporary, value).and_then(|()| fs::rename(&temporary, root.join(filename)).map_err(text));
    if published.is_err() {
        fs::remove_file(&temporary).ok();
    }
    published
}

/// Sync directories after a publication. It already committed, so a failure is only reported.
pub(crate) fn sync_directories(directories: &[&Path], sync: Option<&SyncDirectory>, warn: Option<&DurabilityWarning>) {
    for directory in directories {
        let synced = match sync {
            Some(sync) => sync(directory),
            None => File::open(directory).and_then(|handle| handle.sync_all()).map_err(text),
        };
        if let (Err(error), Some(warn)) = (synced, warn) {
            warn(&error);
        }
    }
}
