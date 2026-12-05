//! Where the repository and the Rust workspace are.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The repository root and its `rust/` workspace.
#[derive(Debug, Clone)]
pub struct Repo {
    /// Repository root (holds `main/`, `renderer/`, `rust/`).
    pub root: PathBuf,
}

impl Repo {
    /// The repository this binary was built from (`<root>/rust/xtask`).
    pub fn from_build() -> Self {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = manifest.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
        Self { root }
    }

    /// An explicit root (tests use fixture trees).
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `<root>/rust`.
    pub fn rust(&self) -> PathBuf {
        self.root.join("rust")
    }

    /// `<root>/rust/parity`.
    pub fn parity(&self) -> PathBuf {
        self.rust().join("parity")
    }

    /// A repo-relative path, `/`-separated.
    pub fn relative(&self, path: &Path) -> String {
        let rel = path.strip_prefix(&self.root).unwrap_or(path);
        rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
    }

    /// `git ls-files -z` under `pathspecs`, repo-relative.
    pub fn tracked_files(&self, pathspecs: &[&str]) -> Result<Vec<String>, String> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["ls-files", "-z", "--"])
            .args(pathspecs)
            .output()
            .map_err(|e| format!("git ls-files: {e}"))?;
        if !output.status.success() {
            return Err(format!("git ls-files failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        Ok(output
            .stdout
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect())
    }

    /// `git rev-parse --short=9 HEAD`, when available.
    pub fn head_short(&self) -> Option<String> {
        let output =
            Command::new("git").arg("-C").arg(&self.root).args(["rev-parse", "--short=9", "HEAD"]).output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
}

/// Lowercase hex SHA-256 of a file's bytes.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())
}
