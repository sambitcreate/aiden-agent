//! When a file last changed, for watches that hear of a save late or were not open yet.

use std::fs::Metadata;
use std::path::Path;

use aiden_core::{Clock, SystemClock};

/// The file system's time now, in ms since 1970.
pub(crate) fn now_ms() -> i64 {
    SystemClock::new().now_ms()
}

/// When the file or folder at `path` last changed, in ms since 1970; `None` for one that is gone.
pub(crate) fn changed_at_ms(path: &Path) -> Option<i64> {
    std::fs::symlink_metadata(path).ok().and_then(|meta| inode_changed_at_ms(&meta))
}

/// How long ago the file at `path` last changed; 0 for one that is gone.
pub(crate) fn age_ms(path: &Path) -> i64 {
    changed_at_ms(path).map_or(0, |at| now_ms().saturating_sub(at).max(0))
}

/// The inode's own time: a copy or an editor may set the modification time to an old one.
#[cfg(unix)]
fn inode_changed_at_ms(meta: &Metadata) -> Option<i64> {
    use std::os::unix::fs::MetadataExt;
    meta.ctime().checked_mul(1_000)?.checked_add(meta.ctime_nsec() / 1_000_000)
}

#[cfg(not(unix))]
fn inode_changed_at_ms(meta: &Metadata) -> Option<i64> {
    let since_epoch = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(since_epoch.as_millis()).ok()
}
