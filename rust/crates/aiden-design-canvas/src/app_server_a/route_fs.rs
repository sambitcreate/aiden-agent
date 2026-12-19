//! Confined route-tree filesystem walker (`app-routes.ts` subset needed by `app_page_files`).

use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use aiden_design_core::app_frame::is_app_root;
use aiden_fs::{io_code, open_no_follow};

use crate::app_server_a::app_routes_core::{ROUTE_LIMITS, RouteConvention};
use crate::app_server_a::server_core::{is_path_inside, posix_basename, posix_dirname, relative_posix};

/// What one open handle read, with that handle's device and inode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandleRead<T> {
    /// Read payload.
    pub value: T,
    /// `st_dev`.
    pub dev: u64,
    /// `st_ino`.
    pub ino: u64,
}

/// Directory entry metadata for [`RouteFs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteDirEntry {
    /// Entry file name.
    pub name: String,
    /// True if directory (not symlink).
    pub is_dir: bool,
    /// True if regular file (not symlink).
    pub is_file: bool,
    /// True if symbolic link.
    pub is_symlink: bool,
}

/// Lstat metadata for [`RouteFs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteLstatInfo {
    /// True if directory.
    pub is_dir: bool,
    /// True if regular file.
    pub is_file: bool,
    /// True if symbolic link.
    pub is_symlink: bool,
    /// `st_dev`.
    pub dev: u64,
    /// `st_ino`.
    pub ino: u64,
}

/// Error returned by [`RouteFs`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteFsError {
    /// POSIX error code (e.g. `"ENOENT"`).
    pub code: Option<&'static str>,
}

impl RouteFsError {
    /// Build from an `io::Error`.
    pub fn from_io(err: &std::io::Error) -> Self {
        let code = io_code(err).or_else(|| match err.kind() {
            std::io::ErrorKind::NotFound => Some("ENOENT"),
            std::io::ErrorKind::PermissionDenied => Some("EACCES"),
            _ => None,
        });
        Self { code }
    }
}

/// Injectable filesystem seam for confined route walking.
pub trait RouteFs: Send + Sync {
    /// List a directory by path.
    fn readdir(&self, dir: &Path) -> Result<Vec<RouteDirEntry>, RouteFsError>;
    /// Lstat without following symlinks.
    fn lstat(&self, target: &Path) -> Result<RouteLstatInfo, RouteFsError>;
    /// Canonicalize path.
    fn realpath(&self, target: &Path) -> Result<PathBuf, RouteFsError>;
    /// Read a regular file through one `O_NOFOLLOW | O_NONBLOCK` handle up to `cap` bytes.
    fn read_file(&self, file: &Path, cap: usize) -> Option<HandleRead<String>>;
    /// Optional Linux handle-based directory listing (`/proc/self/fd/N`).
    /// Returns `None` when the host/platform does not support handle-bound directory reads;
    /// returns `Some(None)` when handle-bound reading failed (must fail closed, never fall back
    /// to path-based `readdir`).
    fn list_opened(&self, _dir: &Path) -> Option<Option<HandleRead<Vec<RouteDirEntry>>>> {
        None
    }
}

/// A regular file's text through one no-follow handle, with device & inode; `None` if link/non-regular/oversize.
pub fn read_route_file(file: &Path, cap: usize) -> Option<HandleRead<String>> {
    let mut handle = open_no_follow(file).ok()?;
    let info = handle.metadata().ok()?;
    if !info.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    let limit = (cap as u64).saturating_add(1);
    handle.by_ref().take(limit).read_to_end(&mut buf).ok()?;
    if buf.len() > cap {
        return None;
    }
    Some(HandleRead { value: String::from_utf8_lossy(&buf).into_owned(), dev: info.dev(), ino: info.ino() })
}

/// Real OS implementation of [`RouteFs`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RealRouteFs;

impl RouteFs for RealRouteFs {
    fn readdir(&self, dir: &Path) -> Result<Vec<RouteDirEntry>, RouteFsError> {
        let entries = std::fs::read_dir(dir).map_err(|e| RouteFsError::from_io(&e))?;
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| RouteFsError::from_io(&e))?;
            let ft = entry.file_type().map_err(|e| RouteFsError::from_io(&e))?;
            out.push(RouteDirEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_dir: ft.is_dir(),
                is_file: ft.is_file(),
                is_symlink: ft.is_symlink(),
            });
        }
        Ok(out)
    }

    fn lstat(&self, target: &Path) -> Result<RouteLstatInfo, RouteFsError> {
        let meta = std::fs::symlink_metadata(target).map_err(|e| RouteFsError::from_io(&e))?;
        let is_symlink = meta.file_type().is_symlink();
        Ok(RouteLstatInfo {
            is_dir: !is_symlink && meta.is_dir(),
            is_file: !is_symlink && meta.is_file(),
            is_symlink,
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    fn realpath(&self, target: &Path) -> Result<PathBuf, RouteFsError> {
        std::fs::canonicalize(target).map_err(|e| RouteFsError::from_io(&e))
    }

    fn read_file(&self, file: &Path, cap: usize) -> Option<HandleRead<String>> {
        read_route_file(file, cap)
    }

    #[cfg(target_os = "linux")]
    fn list_opened(&self, dir: &Path) -> Option<Option<HandleRead<Vec<RouteDirEntry>>>> {
        use std::os::fd::AsRawFd;
        let Some(handle) = open_no_follow(dir).ok() else {
            return Some(None);
        };
        let Some(info) = handle.metadata().ok() else {
            return Some(None);
        };
        if !info.is_dir() {
            return Some(None);
        }
        let fd_path = PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()));
        let Some(entries) = self.readdir(&fd_path).ok() else {
            return Some(None);
        };
        Some(Some(HandleRead { value: entries, dev: info.dev(), ino: info.ino() }))
    }
}

fn convention_folders(convention: RouteConvention) -> &'static [&'static str] {
    match convention {
        RouteConvention::NextApp => &["app", "src/app"],
        RouteConvention::NextPages => &["pages", "src/pages"],
        RouteConvention::Tanstack => &["src/routes"],
        RouteConvention::ReactRouterFlat => &["app/routes"],
        RouteConvention::Astro => &["src/pages"],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathKind {
    Dir,
    Missing,
    Other,
}

fn kind_of(fs: &dyn RouteFs, target: &Path) -> PathKind {
    match fs.lstat(target) {
        Ok(info) => {
            if info.is_dir && !info.is_symlink {
                PathKind::Dir
            } else {
                PathKind::Other
            }
        }
        Err(err) => {
            if err.code == Some("ENOENT") {
                PathKind::Missing
            } else {
                PathKind::Other
            }
        }
    }
}

/// The app root's real folder inside the workspace, or `None` when it or a parent is a link, not a folder, or outside.
pub fn confined_root(fs: &dyn RouteFs, workspace_root: &Path, app_root: &str) -> Option<PathBuf> {
    if !is_app_root(app_root) {
        return None;
    }
    let real_workspace = fs.realpath(workspace_root).ok()?;
    let mut current = real_workspace.clone();
    if app_root != "." {
        for segment in app_root.split('/') {
            current.push(segment);
            if kind_of(fs, &current) != PathKind::Dir {
                return None;
            }
        }
    }
    let real = fs.realpath(&current).ok()?;
    is_path_inside(&real_workspace, &real).then_some(real)
}

fn convention_folder(fs: &dyn RouteFs, root: &Path, relative: &str) -> Option<PathBuf> {
    let mut current = root.to_path_buf();
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        current.push(segment);
        if kind_of(fs, &current) != PathKind::Dir {
            return None;
        }
    }
    Some(current)
}

fn confined_read<T>(
    fs: &dyn RouteFs,
    target: &Path,
    want_dir: bool,
    read: impl FnOnce(RouteLstatInfo) -> Option<HandleRead<T>>,
) -> Option<T> {
    let is_kind = |info: RouteLstatInfo| (if want_dir { info.is_dir } else { info.is_file }) && !info.is_symlink;
    let before = fs.lstat(target).ok()?;
    if !is_kind(before) {
        return None;
    }
    let result = read(before)?;
    let after = fs.lstat(target).ok()?;
    if !is_kind(after) || after.dev != before.dev || after.ino != before.ino {
        return None;
    }
    if result.dev != after.dev || result.ino != after.ino {
        return None;
    }
    let real = fs.realpath(target).ok()?;
    (real == target).then_some(result.value)
}

fn read_real_dir(fs: &dyn RouteFs, dir: &Path) -> Option<Vec<RouteDirEntry>> {
    confined_read(fs, dir, true, |before| match fs.list_opened(dir) {
        Some(opened) => opened,
        None => {
            let entries = fs.readdir(dir).ok()?;
            Some(HandleRead { value: entries, dev: before.dev, ino: before.ino })
        }
    })
}

/// Entry-count budget for breadth-first route walks.
#[derive(Debug, Clone, Default)]
pub struct Budget {
    /// Total entries visited so far.
    pub entries: usize,
    /// True if depth or entry cap was hit.
    pub truncated: bool,
}

fn walk(fs: &dyn RouteFs, root: &Path, folder: PathBuf, budget: &mut Budget) -> Vec<String> {
    let mut files = Vec::new();
    let mut level = vec![folder];
    let mut depth = 0usize;
    while !level.is_empty() {
        if depth >= ROUTE_LIMITS.depth {
            budget.truncated = true;
            break;
        }
        let mut next = Vec::new();
        for dir in level {
            let Some(entries) = read_real_dir(fs, &dir) else {
                continue;
            };
            for entry in entries {
                if budget.entries >= ROUTE_LIMITS.entries {
                    budget.truncated = true;
                    return files;
                }
                budget.entries += 1;
                if entry.is_symlink || entry.name.starts_with('.') || entry.name == "node_modules" {
                    continue;
                }
                let full = dir.join(&entry.name);
                if entry.is_dir {
                    next.push(full);
                } else if entry.is_file {
                    files.push(relative_posix(root, &full));
                }
            }
        }
        level = next;
        depth += 1;
    }
    files
}

/// Every file under a convention's folders, as POSIX paths relative to `root`, within `budget`.
pub fn convention_files(
    fs: &dyn RouteFs,
    root: &Path,
    convention: RouteConvention,
    budget: &mut Budget,
) -> Vec<String> {
    let mut files = Vec::new();
    for relative in convention_folders(convention) {
        if let Some(folder) = convention_folder(fs, root, relative) {
            files.extend(walk(fs, root, folder, budget));
        }
    }
    files
}

/// Outcome of [`read_parsed_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedFileRead {
    /// Text read safely.
    Text(String),
    /// File or its parent folder does not exist.
    Missing,
    /// Symlink, non-regular file, oversize, or moved during read.
    Refused,
}

/// Read a parsed config/tree file safely under `root`.
pub fn read_parsed_file(fs: &dyn RouteFs, root: &Path, relative: &str) -> ParsedFileRead {
    let Some(folder) = convention_folder(fs, root, posix_dirname(relative)) else {
        return ParsedFileRead::Missing;
    };
    let file = folder.join(posix_basename(relative));
    if kind_of(fs, &file) == PathKind::Missing {
        return ParsedFileRead::Missing;
    }
    match confined_read(fs, &file, false, |_| fs.read_file(&file, ROUTE_LIMITS.file_bytes)) {
        Some(text) => ParsedFileRead::Text(text),
        None => ParsedFileRead::Refused,
    }
}
