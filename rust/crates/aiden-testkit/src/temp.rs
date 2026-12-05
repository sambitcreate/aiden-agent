use std::fs;
use std::path::{Path, PathBuf};

/// An isolated temporary tree, removed on drop (`mkdtemp(tmpdir())` in TS tests).
#[derive(Debug)]
pub struct TempRoot {
    dir: tempfile::TempDir,
}

impl TempRoot {
    /// A new empty root.
    pub fn new() -> Self {
        let dir = match tempfile::Builder::new().prefix("aiden-test-").tempdir() {
            Ok(dir) => dir,
            Err(e) => panic!("cannot create a temp dir: {e}"),
        };
        Self { dir }
    }

    /// The root folder.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// `<root>/<rel>`, with its parent folders created.
    pub fn join(&self, rel: impl AsRef<Path>) -> PathBuf {
        let path = self.dir.path().join(rel);
        if let Some(parent) = path.parent() {
            ensure_dir(parent);
        }
        path
    }

    /// A created subfolder `<root>/<name>`.
    pub fn dir(&self, name: impl AsRef<Path>) -> PathBuf {
        let path = self.dir.path().join(name);
        ensure_dir(&path);
        path
    }

    /// Electron's userData folder for this test.
    pub fn user_data(&self) -> PathBuf {
        self.dir("user-data")
    }

    /// The `AIDEN_CONFIG_DIR` (`~/.aiden`) for this test.
    pub fn config_dir(&self) -> PathBuf {
        self.dir("aiden-config")
    }

    /// A home folder for this test.
    pub fn home(&self) -> PathBuf {
        self.dir("home")
    }

    /// A workspace folder for this test.
    pub fn workspace(&self) -> PathBuf {
        self.dir("workspace")
    }

    /// Write `contents` to `<root>/<rel>`, creating parents.
    pub fn write(&self, rel: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.join(rel);
        if let Err(e) = fs::write(&path, contents) {
            panic!("cannot write {}: {e}", path.display());
        }
        path
    }

    /// Read `<root>/<rel>` as UTF-8.
    pub fn read(&self, rel: impl AsRef<Path>) -> String {
        let path = self.dir.path().join(rel);
        match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => panic!("cannot read {}: {e}", path.display()),
        }
    }
}

impl Default for TempRoot {
    fn default() -> Self {
        Self::new()
    }
}

fn ensure_dir(path: &Path) {
    if let Err(e) = fs::create_dir_all(path) {
        panic!("cannot create {}: {e}", path.display());
    }
}
