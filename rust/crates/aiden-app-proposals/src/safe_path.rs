//! `safe-aiden-path.ts`: file paths under `.aiden/` that no symbolic link can move elsewhere.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

fn message(error: std::io::Error) -> String {
    error.to_string()
}

/// The file's own type, never a link's target; `None` when nothing is there.
fn entry_type(path: &Path) -> Result<Option<fs::FileType>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(message(error)),
    }
}

/// `resolveSafeAidenFilePath`: creates the folders of `segments` one at a time inside the real
/// `trusted_base`, and answers where the last segment's regular file goes.
pub fn resolve_safe_aiden_file_path(trusted_base: &Path, segments: &[&str]) -> Result<PathBuf, String> {
    let Some((leaf, folders)) = segments.split_last() else {
        return Err("Target path must contain at least one segment.".to_owned());
    };
    for segment in segments {
        if segment.is_empty() || matches!(*segment, "." | "..") || segment.contains(['/', '\\', '\0']) {
            return Err(format!("Invalid path segment \"{segment}\"."));
        }
    }
    fs::create_dir_all(trusted_base).map_err(message)?;
    let real_base = fs::canonicalize(trusted_base).map_err(message)?;
    let mut current = real_base.clone();
    for folder in folders {
        let next = current.join(folder);
        match entry_type(&next)? {
            None => fs::create_dir(&next).map_err(message)?,
            Some(kind) if kind.is_dir() => {}
            Some(_) => {
                return Err("Refusing to traverse a symbolic link or non-directory inside .aiden.".to_owned());
            }
        }
        let real_next = fs::canonicalize(&next).map_err(message)?;
        if real_next == real_base || !real_next.starts_with(&real_base) {
            return Err("Target path escapes the allowed directory.".to_owned());
        }
        current = real_next;
    }
    let target = current.join(leaf);
    match entry_type(&target)? {
        Some(kind) if kind.is_symlink() => Err("Refusing to overwrite a symbolic link.".to_owned()),
        Some(kind) if !kind.is_file() => Err("Refusing to overwrite a non-regular file.".to_owned()),
        _ => Ok(target),
    }
}
