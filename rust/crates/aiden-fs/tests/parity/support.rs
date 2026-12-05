//! Shared helpers for the ported storage tests (TS `temp-dir-test-support.ts`, `deferred`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

/// A temporary directory removed on drop (`temporaryDirectory(t, prefix)`); permissions are
/// restored first so a test that locked a folder still cleans up.
pub struct Scratch {
    dir: tempfile::TempDir,
}

impl Scratch {
    pub fn new(prefix: &str) -> Self {
        Self { dir: tempfile::Builder::new().prefix(prefix).tempdir().unwrap() }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// `(await fs.readdir(dir)).sort()`.
    pub fn names(&self) -> Vec<String> {
        names(self.dir.path())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(self.dir.path(), std::fs::Permissions::from_mode(0o700)).ok();
    }
}

/// Sorted directory entry names.
pub fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    out.sort();
    out
}

/// Whether this process runs as root (TS skips permission tests then).
pub fn is_root() -> bool {
    rustix::process::getuid().is_root()
}

/// A one-shot gate (`deferred<void>()`): `wait` blocks until `open`.
#[derive(Clone, Default)]
pub struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&self) {
        let (lock, cv) = &*self.0;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    pub fn wait(&self) {
        let (lock, cv) = &*self.0;
        let mut open = lock.lock().unwrap();
        while !*open {
            open = cv.wait(open).unwrap();
        }
    }
}

/// `mkfifo(path)` through the system tool, as the TS tests do.
pub fn mkfifo(path: &Path) {
    let status = std::process::Command::new("mkfifo").arg(path).status().unwrap();
    assert!(status.success());
}
