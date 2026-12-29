//! When a file last changed, for watches that hear of a save late or were not open yet.

use std::fs::Metadata;
use std::path::Path;
#[cfg(unix)]
use std::time::Duration;
use std::time::SystemTime;

/// When the file or folder at `path` last changed; `None` for one that is gone.
pub(crate) fn changed_at(path: &Path) -> Option<SystemTime> {
    std::fs::symlink_metadata(path).ok().and_then(|meta| inode_changed_at(&meta))
}

/// How long ago the file at `path` last changed; 0 for one that is gone.
pub(crate) fn age_ms(path: &Path) -> i64 {
    let age = changed_at(path).and_then(|at| SystemTime::now().duration_since(at).ok()).unwrap_or_default();
    i64::try_from(age.as_millis()).unwrap_or(i64::MAX)
}

/// The inode's own time: a copy or an editor may set the modification time to an old one.
#[cfg(unix)]
fn inode_changed_at(meta: &Metadata) -> Option<SystemTime> {
    use std::os::unix::fs::MetadataExt;
    let since_epoch = Duration::new(u64::try_from(meta.ctime()).ok()?, u32::try_from(meta.ctime_nsec()).ok()?);
    SystemTime::UNIX_EPOCH.checked_add(since_epoch)
}

#[cfg(not(unix))]
fn inode_changed_at(meta: &Metadata) -> Option<SystemTime> {
    meta.modified().ok()
}
