//! What tells one saved version of a store file from another without reading it.

use std::fmt;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::{ChatStore, Result, is_not_found};

/// A file's identity, size and times. The store publishes every write by renaming a new file
/// into place, so each one gets another stamp; an edit in place moves the times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    inode: u64,
    size: u64,
    modified_ns: i128,
    changed_ns: i128,
}

impl FileStamp {
    /// The stamp of the file at `path`; `None` when there is none.
    pub(super) fn of(path: &Path) -> Result<Option<Self>> {
        match fs::metadata(path) {
            Ok(m) => Ok(Some(Self {
                inode: m.ino(),
                size: m.size(),
                modified_ns: i128::from(m.mtime()) * 1_000_000_000 + i128::from(m.mtime_nsec()),
                changed_ns: i128::from(m.ctime()) * 1_000_000_000 + i128::from(m.ctime_nsec()),
            })),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// The file's length in bytes.
    pub(super) const fn size(self) -> u64 {
        self.size
    }
}

impl fmt::Display for FileStamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}:{}", self.inode, self.size, self.modified_ns, self.changed_ns)
    }
}

impl ChatStore {
    /// The saved chat's stamp: while it holds, what was read of the chat after taking it does
    /// too. It neither reads the chat nor waits for a write to finish. `None` when it isn't saved.
    pub fn chat_stamp(&self, id: &str) -> Result<Option<FileStamp>> {
        FileStamp::of(&self.chat_path(id)?)
    }
}
