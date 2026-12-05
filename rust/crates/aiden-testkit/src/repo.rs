use std::path::{Path, PathBuf};
use std::process::Command;

/// The repository root (the folder holding `rust/`).
pub fn repo_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    // rust/crates/aiden-testkit -> repo root
    match manifest.ancestors().nth(3) {
        Some(root) => root.to_path_buf(),
        None => panic!("aiden-testkit is not inside rust/crates of the Aiden repository"),
    }
}

/// The absolute path of a repo-relative file. Files outside `rust/` (TS sources, shared
/// `protocol/` fixtures) must be tracked by git, so a test never reads a stray local file; files
/// under `rust/` (generated fixtures) must exist.
pub fn repo_path(rel: &str) -> PathBuf {
    let root = repo_root();
    let path = root.join(rel);
    if !path.is_file() {
        panic!("repo file {rel} does not exist");
    }
    if !rel.starts_with("rust/") {
        let tracked = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["ls-files", "--error-unmatch", "--", rel])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !tracked {
            panic!("repo file {rel} is not tracked by git");
        }
    }
    path
}

/// Read a repo-relative file as UTF-8 (see [`repo_path`]).
pub fn repo_file(rel: &str) -> String {
    let path = repo_path(rel);
    match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => panic!("cannot read {rel}: {e}"),
    }
}
