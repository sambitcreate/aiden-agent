//! What a new checkout needs before Git writes anything: free space
//! (`main/services/managed-worktree-capacity.ts`) and folders only this person can open.

use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;

use crate::error::{GitError, GitErrorCode};

/// Always kept free after a checkout.
const RESERVE_BYTES: u64 = 512 * 1024 * 1024;
/// Room for registration, refs and index writes.
const GIT_METADATA_BYTES: u64 = 16 * 1024 * 1024;
/// Inflates the estimate to cover temporary files.
const OVERHEAD_FACTOR: f64 = 1.25;

/// Free bytes on the volume of `directory`, or of its nearest existing parent when it is not there
/// yet (`inspectFilesystemCapacity`).
fn available_bytes(directory: &Path) -> Result<u64, GitError> {
    let unavailable = || {
        GitError::new(
            GitErrorCode::CommandFailed,
            "Disk capacity could not be verified. Check that the worktree and repository volumes are available.",
        )
    };
    let directory = std::path::absolute(directory).map_err(|_| unavailable())?;
    for candidate in directory.ancestors() {
        match rustix::fs::statvfs(candidate) {
            Ok(stats) => return Ok(stats.f_bavail.saturating_mul(stats.f_frsize)),
            Err(error) if std::io::Error::from(error).kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(unavailable()),
        }
    }
    Err(unavailable())
}

/// `checkWorktreeAllocation`: room for the checkout and Git's share of it. Both volumes must have
/// room for all of it, because two of them can share one pool of space.
pub(crate) fn check_worktree_allocation(
    destination: &Path,
    common_dir: &Path,
    checkout_bytes: u64,
) -> Result<(), GitError> {
    let estimate = checkout_bytes.saturating_add(GIT_METADATA_BYTES);
    let required = ((estimate as f64 * OVERHEAD_FACTOR).ceil() as u64).saturating_add(RESERVE_BYTES);
    for directory in [destination, common_dir] {
        let available = available_bytes(directory)?;
        if available < required {
            return Err(GitError::new(
                GitErrorCode::CommandFailed,
                format!("Not enough free disk space: {available} bytes available, {required} required."),
            ));
        }
    }
    Ok(())
}

/// Creates `path` and its missing parents, open to this person only. Existing folders stay as they
/// are.
pub(crate) fn create_private_directory(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}
