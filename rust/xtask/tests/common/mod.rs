//! Fixture trees for the xtask tests. Files under `tests/fixtures/` that end in `.fixture` are
//! renamed on copy, so no file under `rust/` is named like a TS test or builds as a crate.

#![allow(dead_code, reason = "each test binary uses a different subset")]
#![allow(clippy::expect_used, clippy::unwrap_used, reason = "fixture helpers fail the test loudly")]

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_xtask::paths::Repo;
use tempfile::TempDir;

/// A copied fixture tree, committed to a fresh git repository.
pub struct Fixture {
    pub dir: TempDir,
}

impl Fixture {
    pub fn new(name: &str) -> Self {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        let dir = tempfile::tempdir().expect("tempdir");
        copy_tree(&source, dir.path());
        let fixture = Self { dir };
        fixture.git(&["init", "-q"]);
        fixture.git(&["add", "-A"]);
        fixture
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    pub fn repo(&self) -> Repo {
        Repo::at(self.root())
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root().join(rel)
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).expect("read fixture file")
    }

    pub fn write(&self, rel: &str, text: &str) {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, text).expect("write fixture file");
    }

    /// Replace `from` with `to` in a file (the text must be present).
    pub fn edit(&self, rel: &str, from: &str, to: &str) {
        let text = self.read(rel);
        assert!(text.contains(from), "{rel} lacks {from:?}");
        self.write(rel, &text.replacen(from, to, 1));
    }

    /// Track a new or removed file.
    pub fn git(&self, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(self.root())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    }
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in walkdir::WalkDir::new(from).into_iter().flatten() {
        let rel = entry.path().strip_prefix(from).expect("prefix");
        let rel = rel.to_string_lossy();
        let rel = rel.strip_suffix(".fixture").unwrap_or(&rel);
        let target = to.join(rel);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target).expect("mkdir");
        } else {
            std::fs::copy(entry.path(), &target).expect("copy");
        }
    }
}
