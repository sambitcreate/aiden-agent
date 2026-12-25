//! The Rust-to-Rust profile lease: an exclusive `flock` on `<userData>/aiden-rust.lock`
//! (storage.md 3.7 step 3, the pattern of opencode-rune's `opencode-storage` lease).
//!
//! The kernel drops the lock when the process exits, however it exits, so a crash never
//! leaves a stale lease. Electron does not take this lock; [`crate::singleton`] excludes it.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, flock};

/// The lease file name in userData.
pub const LEASE_FILE: &str = "aiden-rust.lock";

/// Why the lease was not taken.
#[derive(Debug, thiserror::Error)]
pub enum LeaseError {
    /// Another Rust process holds it.
    #[error("another Aiden process is using this profile")]
    Held,
    /// The lock file could not be opened or locked.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A held lease; dropping it releases the lock.
#[derive(Debug)]
pub struct ProfileLease {
    file: File,
    path: PathBuf,
}

impl ProfileLease {
    /// Take the lease without waiting.
    pub fn acquire(user_data: &Path) -> Result<Self, LeaseError> {
        let path = user_data.join(LEASE_FILE);
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(&path)?;
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Self { file, path }),
            Err(rustix::io::Errno::WOULDBLOCK) => Err(LeaseError::Held),
            Err(e) => Err(LeaseError::Io(e.into())),
        }
    }

    /// The lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Release now (the same as dropping).
    pub fn release(self) -> io::Result<()> {
        flock(&self.file, FlockOperation::Unlock).map_err(io::Error::from)
    }
}

impl Drop for ProfileLease {
    /// Closing the file is not enough: a program being started holds a copy of it until it runs.
    fn drop(&mut self) {
        let _ignored = flock(&self.file, FlockOperation::Unlock);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_lease_on_one_profile_is_refused_until_the_first_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let first = ProfileLease::acquire(dir.path()).unwrap();
        assert!(matches!(ProfileLease::acquire(dir.path()), Err(LeaseError::Held)));
        first.release().unwrap();
        let again = ProfileLease::acquire(dir.path()).unwrap();
        drop(again);
        ProfileLease::acquire(dir.path()).unwrap();
    }

    #[test]
    fn dropping_a_lease_releases_it_while_a_program_being_started_still_has_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let lease = ProfileLease::acquire(dir.path()).unwrap();
        // As a child process does between fork and exec.
        let inherited = lease.file.try_clone().unwrap();
        drop(lease);
        ProfileLease::acquire(dir.path()).unwrap();
        drop(inherited);
    }
}
