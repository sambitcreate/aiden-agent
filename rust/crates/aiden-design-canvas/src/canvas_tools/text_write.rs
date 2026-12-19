//! Atomic text replacement for in-place design page word edits
//! (`main/services/design-canvas/text-write.ts`).

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_fs::durable::{DurableIo, RealIo, WriteAtomic, write_file_atomic};
use aiden_fs::error::StoreError;

/// Outcome of [`replace_workspace_text`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceTextOutcome {
    /// New bytes were published in place (even if a post-rename directory flush failed).
    Written,
    /// Another writer modified the file before publication; the other write was preserved.
    Changed,
    /// Publication failed before reaching the destination; the original file is untouched.
    Failed,
}

struct TrackingIo<'a> {
    inner: &'a dyn DurableIo,
    published: &'a AtomicBool,
}

impl DurableIo for TrackingIo<'_> {
    fn sync_file(&self, target: &Path) -> io::Result<()> {
        self.inner.sync_file(target)
    }

    fn sync_directory(&self, directory: &Path) -> io::Result<()> {
        self.inner.sync_directory(directory)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.inner.rename(from, to)?;
        self.published.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn link(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.inner.link(from, to)
    }
}

/// Replaces `file` atomically with `text`, preserving its permission bits and checking that its
/// contents still match `expected` immediately before publication.
pub fn replace_workspace_text(
    file: &Path,
    text: &str,
    expected: &str,
    io: Option<&dyn DurableIo>,
) -> ReplaceTextOutcome {
    let published = AtomicBool::new(false);
    let changed = AtomicBool::new(false);
    let Ok(meta) = fs::metadata(file) else {
        return ReplaceTextOutcome::Failed;
    };
    let mode = meta.permissions().mode() & 0o777;
    let real = RealIo;
    let tracking = TrackingIo { inner: io.unwrap_or(&real), published: &published };
    let fence = || -> Result<(), StoreError> {
        let bytes = fs::read(file).map_err(|e| StoreError::io(&e, "read", file))?;
        let current = String::from_utf8_lossy(&bytes);
        if current == expected {
            return Ok(());
        }
        changed.store(true, Ordering::SeqCst);
        Err(StoreError::io(&io::Error::other("The page changed while it was being saved."), "before_publish", file))
    };
    let result = write_file_atomic(
        file,
        text.as_bytes(),
        WriteAtomic { mode: Some(mode), before_publish: Some(&fence), io: Some(&tracking), ..WriteAtomic::default() },
    );
    match result {
        Ok(()) => ReplaceTextOutcome::Written,
        Err(_) => {
            if published.load(Ordering::SeqCst) {
                ReplaceTextOutcome::Written
            } else if changed.load(Ordering::SeqCst) {
                ReplaceTextOutcome::Changed
            } else {
                ReplaceTextOutcome::Failed
            }
        }
    }
}
