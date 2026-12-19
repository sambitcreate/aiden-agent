//! Shared fixture and workspace helpers for `design_md` parity tests.

use std::path::{Path, PathBuf};

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("repo root above rust/crates/aiden-design-canvas")
        .to_path_buf()
}

pub fn fixture_path(name: &str) -> PathBuf {
    repo_root().join("main/services/design-canvas/design-md/fixtures").join(name)
}

pub fn fixture(name: &str) -> String {
    std::fs::read_to_string(fixture_path(name)).expect("read design-md fixture")
}

pub fn write_rel(base: &Path, rel: &str, content: &str) {
    let target = base.join(rel);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(target, content).expect("write fixture file");
}
