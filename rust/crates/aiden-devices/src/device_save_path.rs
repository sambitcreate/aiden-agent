//! Confined screenshot save path resolution and symlink-safe atomic writing.
//! Port of `main/services/devices/device-save-path.ts`.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{Mode, OFlags, fstat, openat, renameat, unlinkat};
use rustix::io::Errno;

pub const DEVICE_SAVE_PATH_HINT: &str =
    "Save screenshots inside this chat's workspace or the Downloads folder, as a .png file.";
const MAX_SAVE_PATH_LENGTH: usize = 1024;

#[derive(Debug, Clone, Default)]
pub struct DeviceSaveRoots {
    pub workspace: Option<PathBuf>,
    pub downloads: Option<PathBuf>,
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

fn inside(root: &Path, candidate: &Path) -> bool {
    let root_norm = normalize_lexical(root);
    let cand_norm = normalize_lexical(candidate);
    cand_norm.starts_with(&root_norm)
}

/// Node's `path.extname(s) !== ""`: the last dot of the final name counts unless it is the first
/// character or the name is exactly `..`, so `shot.` has the extension `.` and `..foo` has `.foo`,
/// while `.hidden` and `..` have none.
fn has_extension(s: &str) -> bool {
    let name = s.rsplit(['/', '\\']).next().unwrap_or(s);
    name.rfind('.').is_some_and(|dot| dot > 0 && name != "..")
}

/// Resolves a requested save path lexically.
pub fn resolve_device_save_path(
    requested: Option<&str>,
    roots: &DeviceSaveRoots,
    default_name: &str,
) -> Result<PathBuf, String> {
    let Some(requested) = requested else {
        return Err(format!("A save path is required. {DEVICE_SAVE_PATH_HINT}"));
    };
    if requested.trim().is_empty() || requested.chars().count() > MAX_SAVE_PATH_LENGTH {
        return Err(format!("A save path is required. {DEVICE_SAVE_PATH_HINT}"));
    }
    if requested.contains('\0') || requested.contains('\r') || requested.contains('\n') {
        return Err(format!("That save path is not allowed. {DEVICE_SAVE_PATH_HINT}"));
    }
    let allowed: Vec<&PathBuf> = [roots.workspace.as_ref(), roots.downloads.as_ref()]
        .into_iter()
        .flatten()
        .filter(|r| r.is_absolute())
        .collect();
    if allowed.is_empty() {
        return Err("Screenshots cannot be saved to a file in this chat.".to_string());
    }
    let req_path = Path::new(requested);
    let base = if req_path.is_absolute() {
        req_path.to_path_buf()
    } else if let Some(ws) = roots.workspace.as_ref().filter(|p| p.is_absolute()) {
        ws.join(req_path)
    } else {
        return Err(format!("Use an absolute path. {DEVICE_SAVE_PATH_HINT}"));
    };
    let folder_like = requested.ends_with('/') || requested.ends_with('\\') || !has_extension(requested);
    let resolved = normalize_lexical(&if folder_like { base.join(default_name) } else { base });
    let ext = resolved.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if ext.as_deref() != Some("png") {
        return Err(format!("Screenshots are PNG files. {DEVICE_SAVE_PATH_HINT}"));
    }
    let in_allowed = allowed.iter().any(|root| {
        let root_norm = normalize_lexical(root);
        inside(&root_norm, &resolved) && resolved != root_norm
    });
    if !in_allowed {
        return Err(format!("That save path is outside the allowed folders. {DEVICE_SAVE_PATH_HINT}"));
    }
    Ok(resolved)
}

/// Optional test hooks so parity tests can simulate TOCTOU symlink swaps during mkdir or open.
#[derive(Default)]
pub struct DeviceSaveHooks<'a> {
    pub before_mkdir: Option<&'a mut dyn FnMut(&Path)>,
    pub before_confined_open: Option<&'a mut dyn FnMut(&Path)>,
}

/// Writes the PNG at a path `resolve_device_save_path` accepted, walking and opening
/// every directory component with `O_NOFOLLOW | O_DIRECTORY` and replacing the target
/// via `renameat` on the held directory fd.
pub fn write_device_save_file(file: &Path, roots: &DeviceSaveRoots, bytes: &[u8]) -> Result<PathBuf, String> {
    write_device_save_file_with_hooks(file, roots, bytes, &mut DeviceSaveHooks::default())
}

pub fn write_device_save_file_with_hooks(
    file: &Path,
    roots: &DeviceSaveRoots,
    bytes: &[u8],
    hooks: &mut DeviceSaveHooks<'_>,
) -> Result<PathBuf, String> {
    let allowed: Vec<&PathBuf> = [roots.workspace.as_ref(), roots.downloads.as_ref()]
        .into_iter()
        .flatten()
        .filter(|r| r.is_absolute())
        .collect();
    let root = allowed
        .iter()
        .find(|cand| inside(cand, file))
        .ok_or_else(|| format!("That save path is outside the allowed folders. {DEVICE_SAVE_PATH_HINT}"))?;

    let real_root = fs::canonicalize(root).map_err(|e| format!("Could not resolve save root: {e}"))?;
    let root_fd =
        openat(rustix::fs::CWD, &real_root, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
            .map_err(|e| format!("Could not open save root: {e}"))?;
    let root_stat = fstat(&root_fd).map_err(|e| format!("Could not stat save root: {e}"))?;

    let escapes = || format!("That save path leads outside the allowed folders. {DEVICE_SAVE_PATH_HINT}");

    let parent = file.parent().ok_or_else(escapes)?;
    let root_norm = normalize_lexical(root);
    let relative_dir = parent.strip_prefix(&root_norm).map_err(|_| escapes())?;

    let mut current = real_root.clone();
    for comp in relative_dir.components() {
        let Component::Normal(name) = comp else {
            return Err(escapes());
        };
        let next = current.join(name);
        let meta = match fs::symlink_metadata(&next) {
            Ok(m) => m,
            Err(_) => {
                if let Some(cb) = hooks.before_mkdir.as_deref_mut() {
                    cb(&next);
                }
                match fs::create_dir(&next) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(format!("Could not create save directory: {e}")),
                }
                fs::symlink_metadata(&next).map_err(|e| format!("Could not stat save directory: {e}"))?
            }
        };
        if meta.file_type().is_symlink() {
            let resolved = fs::canonicalize(&next).ok();
            if resolved.as_ref().is_none_or(|r| !inside(&real_root, r)) {
                return Err(escapes());
            }
            return Err(format!("That save path goes through a link, which is not allowed. {DEVICE_SAVE_PATH_HINT}"));
        }
        if !meta.is_dir() {
            return Err(format!("That save path names a file as a folder. {DEVICE_SAVE_PATH_HINT}"));
        }
        let real = fs::canonicalize(&next).map_err(|_| escapes())?;
        if !inside(&real_root, &real) {
            return Err(escapes());
        }
        current = real;
    }

    let file_name = file.file_name().and_then(|n| n.to_str()).ok_or_else(escapes)?;
    let target = current.join(file_name);
    if let Ok(existing) = fs::symlink_metadata(&target) {
        if existing.file_type().is_symlink() {
            return Err(format!("That save path is a link, which is not allowed. {DEVICE_SAVE_PATH_HINT}"));
        }
        if !existing.is_file() {
            return Err(format!("That save path names a folder or special file. {DEVICE_SAVE_PATH_HINT}"));
        }
    }

    let confined = target.strip_prefix(&real_root).map_err(|_| escapes())?;
    if confined.as_os_str().is_empty() {
        return Err(escapes());
    }

    if let Some(cb) = hooks.before_confined_open.as_deref_mut() {
        cb(&target);
    }

    // Reopen the root and verify device+inode identity, then walk every component with O_NOFOLLOW.
    let verified_root = openat(
        rustix::fs::CWD,
        &real_root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| {
        format!(
            "That save path changed while the screenshot was being saved, so it was not written. {DEVICE_SAVE_PATH_HINT}"
        )
    })?;
    let cur_stat = fstat(&verified_root).map_err(|_| escapes())?;
    if cur_stat.st_dev != root_stat.st_dev || cur_stat.st_ino != root_stat.st_ino {
        return Err(format!(
            "That save path changed while the screenshot was being saved, so it was not written. {DEVICE_SAVE_PATH_HINT}"
        ));
    }

    let mut dir_fd = verified_root;
    let confined_parent = confined.parent().unwrap_or_else(|| Path::new(""));
    for comp in confined_parent.components() {
        let Component::Normal(seg) = comp else {
            return Err(escapes());
        };
        dir_fd = openat(
            &dir_fd,
            seg,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| {
            if e == Errno::LOOP || e == Errno::NOTDIR || e == Errno::NOENT {
                format!(
                    "That save path changed while the screenshot was being saved, so it was not written. {DEVICE_SAVE_PATH_HINT}"
                )
            } else {
                format!("Could not open save directory: {e}")
            }
        })?;
    }

    // Create an O_EXCL temporary file in the held parent fd and renameat over the target.
    let tmp_name = format!(".aiden-shot-{}-{}.tmp", std::process::id(), uuid::Uuid::new_v4());
    let tmp_fd = openat(
        &dir_fd,
        &tmp_name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH,
    )
    .map_err(|e| format!("Could not create temp screenshot file: {e}"))?;

    let mut tmp_file = fs::File::from(tmp_fd);
    if let Err(e) = tmp_file.write_all(bytes).and_then(|()| tmp_file.flush()) {
        drop(tmp_file);
        let _unlink = unlinkat(&dir_fd, &tmp_name, rustix::fs::AtFlags::empty());
        return Err(format!("Could not write screenshot: {e}"));
    }
    drop(tmp_file);

    if let Err(e) = renameat(&dir_fd, &tmp_name, &dir_fd, file_name) {
        let _unlink = unlinkat(&dir_fd, &tmp_name, rustix::fs::AtFlags::empty());
        return Err(format!("Could not save screenshot: {e}"));
    }

    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trailing_dot_is_an_extension_like_node_path_extname() {
        let roots = DeviceSaveRoots { workspace: Some(PathBuf::from("/ws")), downloads: None };
        // `path.extname("shot.")` is "." in Node, so the path is a file, and not a PNG.
        let err = resolve_device_save_path(Some("shot."), &roots, "screen.png").unwrap_err();
        assert!(err.starts_with("Screenshots are PNG files."), "{err}");
        // A leading-dot name has no extension, so it names a folder.
        assert_eq!(
            resolve_device_save_path(Some(".hidden"), &roots, "screen.png").unwrap(),
            PathBuf::from("/ws/.hidden/screen.png")
        );
        // `path.extname("..foo")` is ".foo": a file name, and not a PNG.
        let err = resolve_device_save_path(Some("..foo"), &roots, "screen.png").unwrap_err();
        assert!(err.starts_with("Screenshots are PNG files."), "{err}");
        assert_eq!(
            resolve_device_save_path(Some("shots/a.PNG"), &roots, "screen.png").unwrap(),
            PathBuf::from("/ws/shots/a.PNG")
        );
    }
}
