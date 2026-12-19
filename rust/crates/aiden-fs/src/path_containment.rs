//! `main/shared/path-containment.ts`: one path-containment check.
//!
//! Comparing components is the only reliable test: prefix checks accept siblings such as
//! `/root-evil`, and `Path::strip_prefix` alone accepts `/root/a/../../etc`. The lexical checks do
//! not follow symlinks; use [`resolve_real_path_inside`] when the candidate may traverse a link.

use std::io;
use std::path::{Path, PathBuf};

/// The path rules to compare with (`PathContainmentOptions.pathApi`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathFlavor {
    /// `/`-separated, case-sensitive.
    Posix,
    /// `\`- or `/`-separated, with drives and UNC shares, case-insensitive.
    Windows,
}

impl PathFlavor {
    /// This build's rules.
    #[must_use]
    pub const fn host() -> Self {
        if cfg!(windows) { Self::Windows } else { Self::Posix }
    }
}

/// `PathContainmentOptions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathContainmentOptions {
    /// Whether the root itself counts as inside.
    pub allow_root: bool,
    /// The path rules.
    pub flavor: PathFlavor,
}

impl Default for PathContainmentOptions {
    fn default() -> Self {
        Self { allow_root: true, flavor: PathFlavor::host() }
    }
}

/// A path's root (`/`, `c:/`, `//server/share/`, or empty when relative) and its components with
/// `.` and `..` resolved. A `..` above a relative path's start is kept.
fn normalized(path: &str, flavor: PathFlavor) -> (String, Vec<String>) {
    let text = match flavor {
        PathFlavor::Posix => path.to_owned(),
        PathFlavor::Windows => path.replace('\\', "/").to_lowercase(),
    };
    let (root, rest) = split_root(&text, flavor);
    let mut components: Vec<String> = Vec::new();
    for component in rest.split('/') {
        match component {
            "" | "." => {}
            ".." => match components.last() {
                Some(last) if last != ".." => {
                    components.pop();
                }
                _ if root.is_empty() => components.push("..".to_owned()),
                _ => {}
            },
            name => components.push(name.to_owned()),
        }
    }
    (root, components)
}

fn split_root(text: &str, flavor: PathFlavor) -> (String, &str) {
    if flavor == PathFlavor::Windows {
        if let Some(rest) = text.strip_prefix("//") {
            let mut parts = rest.splitn(3, '/');
            let (server, share) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
            return (format!("//{server}/{share}/"), parts.next().unwrap_or_default());
        }
        if matches!(text.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic()) {
            let (drive, rest) = text.split_at(2);
            return (format!("{drive}/"), rest);
        }
    }
    text.strip_prefix('/').map_or_else(|| (String::new(), text), |rest| ("/".to_owned(), rest))
}

/// `isPathInside`: whether `candidate` is `root` or a descendant of it, decided lexically.
#[must_use]
pub fn is_path_inside_with(root: &str, candidate: &str, options: PathContainmentOptions) -> bool {
    let (root_prefix, root) = normalized(root, options.flavor);
    let (prefix, candidate) = normalized(candidate, options.flavor);
    prefix == root_prefix && is_below(&root, &candidate, options.allow_root)
}

fn is_below<T: PartialEq<&'static str> + PartialEq>(root: &[T], candidate: &[T], allow_root: bool) -> bool {
    candidate.strip_prefix(root).is_some_and(|rest| if rest.is_empty() { allow_root } else { rest[0] != ".." })
}

/// [`is_path_inside_with`] for this computer's paths, the root itself included.
#[must_use]
pub fn is_path_inside(root: &Path, candidate: &Path) -> bool {
    // Compared as text only when both are text: a lossy conversion could make two names equal.
    match (root.to_str(), candidate.to_str()) {
        (Some(root), Some(candidate)) => is_path_inside_with(root, candidate, PathContainmentOptions::default()),
        _ => {
            let climbs = |path: &Path| path.components().any(|c| c == std::path::Component::ParentDir);
            !climbs(root) && !climbs(candidate) && candidate.starts_with(root)
        }
    }
}

/// `assertPathInside`: `message` unless `candidate` is lexically inside `root`.
pub fn assert_path_inside(root: &Path, candidate: &Path, message: &str) -> Result<(), String> {
    if is_path_inside(root, candidate) { Ok(()) } else { Err(message.to_owned()) }
}

/// `resolveRealPathInside`: both paths canonicalized (following symlinks), then the candidate's real
/// path when it stays inside the real root, or `None` when it escapes. Filesystem errors propagate.
pub fn resolve_real_path_inside(root: &Path, candidate: &Path) -> io::Result<Option<PathBuf>> {
    let real_root = std::fs::canonicalize(root)?;
    let real_candidate = std::fs::canonicalize(candidate)?;
    Ok(is_path_inside(&real_root, &real_candidate).then_some(real_candidate))
}
