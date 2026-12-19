//! Disk side of "which file owns a page" (`app-page-files.ts`, design mode v2 Phase 3c & 5c, S95, S333, S341, S342).

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use aiden_design_core::design_app::FrameworkId;
use aiden_fs::{io_code, open_no_follow};

use crate::app_server_a::app_page_files_core::{OwnerFile, OwnerWalkView};
use crate::app_server_a::app_routes_core::{
    ReactRouterConfig, RouteApp, RouteConvention, parse_react_router_config, route_conventions_of, route_file_entries,
};
use crate::app_server_a::route_fs::{
    Budget, ParsedFileRead, RouteFs, confined_root, convention_files, read_parsed_file,
};
use crate::app_server_a::server_core::{is_path_inside, normalize_path, posix_basename, posix_dirname};

/// macOS `O_NOFOLLOW_ANY` (`sys/fcntl.h`, macOS 11+): fails with `ELOOP` when any path component is a symlink.
pub const O_NOFOLLOW_ANY: i32 = 0x2000_0000;

#[cfg(target_os = "macos")]
const O_NONBLOCK_FLAG: i32 = 0x0004;
#[cfg(target_os = "macos")]
const O_NOFOLLOW_FLAG: i32 = 0x0100;
#[cfg(target_os = "macos")]
const O_DIRECTORY_FLAG: i32 = 0x0010_0000;

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const O_NONBLOCK_FLAG: i32 = 0x0800;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const O_NOFOLLOW_FLAG: i32 = 0x8000;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const O_DIRECTORY_FLAG: i32 = 0x4000;

#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
const O_NONBLOCK_FLAG: i32 = 0x0800;
#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
const O_NOFOLLOW_FLAG: i32 = 0x20000;
#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
const O_DIRECTORY_FLAG: i32 = 0x10000;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
const O_NONBLOCK_FLAG: i32 = 0;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
const O_NOFOLLOW_FLAG: i32 = 0;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
const O_DIRECTORY_FLAG: i32 = 0;

/// Result of [`route_files`].
#[derive(Debug, Clone)]
pub struct RouteFileWalk {
    /// Each page pattern to the files that serve it; layouts are never here.
    pub files: HashMap<String, Vec<OwnerFile>>,
    /// Patterns of flat files that are their children's layout.
    pub layouts: HashSet<String>,
    /// All walked paths (used to answer `siblings` with no further disk reads).
    walked: Vec<String>,
    /// True if the walk hit a cap.
    pub truncated: bool,
    /// True for React Router with literal/unreadable `app/routes.ts` or frameworks with no file convention.
    pub config_router: bool,
}

impl RouteFileWalk {
    /// Build a walk directly (for tests and pure callers).
    pub fn new(
        files: HashMap<String, Vec<OwnerFile>>,
        layouts: HashSet<String>,
        walked: Vec<String>,
        truncated: bool,
        config_router: bool,
    ) -> Self {
        Self { files, layouts, walked, truncated, config_router }
    }

    /// View over `files` and `layouts` for [`crate::app_server_a::app_page_files_core::owner_of`].
    pub fn view(&self) -> OwnerWalkView<'_> {
        OwnerWalkView { files: &self.files, layouts: &self.layouts }
    }

    /// Names of the walked files in `app_rel_path`'s own folder (from this walk, no further disk read).
    pub fn siblings(&self, app_rel_path: &str) -> Vec<String> {
        let folder = posix_dirname(app_rel_path);
        self.walked
            .iter()
            .filter(|file| posix_dirname(file) == folder)
            .map(|file| posix_basename(file).to_owned())
            .collect()
    }
}

/// Every page file of an app by pattern (S95's owner walk).
pub fn route_files(
    fs: &dyn RouteFs,
    workspace_root: &Path,
    app_root: &str,
    app: impl Into<RouteApp>,
) -> Option<RouteFileWalk> {
    let resolved: RouteApp = app.into();
    let conventions = route_conventions_of(resolved);
    if conventions.is_empty() {
        return Some(RouteFileWalk::new(HashMap::new(), HashSet::new(), Vec::new(), false, true));
    }
    let root = confined_root(fs, workspace_root, app_root)?;
    let mut budget = Budget::default();
    let mut walked = Vec::new();
    let mut files: HashMap<String, Vec<OwnerFile>> = HashMap::new();
    let mut layouts: HashSet<String> = HashSet::new();

    for &convention in conventions {
        if convention == RouteConvention::ReactRouterFlat && resolved.framework == Some(FrameworkId::ReactRouter) {
            match read_parsed_file(fs, &root, "app/routes.ts") {
                ParsedFileRead::Refused => {
                    return Some(RouteFileWalk::new(HashMap::new(), HashSet::new(), walked, budget.truncated, true));
                }
                ParsedFileRead::Missing => {}
                ParsedFileRead::Text(config) => match parse_react_router_config(&config) {
                    Some(ReactRouterConfig::Flat { mixed: false }) => {}
                    _ => {
                        return Some(RouteFileWalk::new(
                            HashMap::new(),
                            HashSet::new(),
                            walked,
                            budget.truncated,
                            true,
                        ));
                    }
                },
            }
        }
        let rel_paths = convention_files(fs, &root, convention, &mut budget);
        walked.extend(rel_paths.iter().cloned());
        for entry in route_file_entries(convention, &rel_paths) {
            if entry.layout {
                layouts.insert(entry.route);
                continue;
            }
            files.entry(entry.route).or_default().push(OwnerFile { app_rel_path: entry.rel_path, convention });
        }
    }
    Some(RouteFileWalk::new(files, layouts, walked, budget.truncated, false))
}

/// Failure reason for [`read_regular_file_bytes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadBytesFailure {
    /// Over `cap` bytes.
    TooLarge,
    /// Symlink, FIFO, directory, hard-linked (when `single_link`), or moved/linked parent.
    NotRegular,
    /// Missing file or non-directory component.
    Missing,
    /// Other I/O error.
    Io,
}

/// Result of [`read_regular_file_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadBytesResult {
    /// Regular file bytes and `0o777` mode bits.
    Ok {
        /// Exact raw bytes.
        bytes: Vec<u8>,
        /// Permission bits (`mode & 0o777`).
        mode: u32,
    },
    /// Refused.
    Err(ReadBytesFailure),
}

fn is_not_regular_code(code: Option<&str>) -> bool {
    matches!(code, Some("ELOOP" | "EMLINK" | "ENXIO" | "EOPNOTSUPP"))
}

/// Read a regular file's exact bytes and permission bits through one `O_NOFOLLOW | O_NONBLOCK` handle.
pub fn read_regular_file_bytes(file: &Path, cap: usize, single_link: bool) -> ReadBytesResult {
    let mut handle = match open_no_follow(file) {
        Ok(f) => f,
        Err(err) => {
            let code = io_code(&err);
            if matches!(code, Some("ENOENT" | "ENOTDIR")) || err.kind() == std::io::ErrorKind::NotFound {
                return ReadBytesResult::Err(ReadBytesFailure::Missing);
            }
            if is_not_regular_code(code) {
                return ReadBytesResult::Err(ReadBytesFailure::NotRegular);
            }
            return ReadBytesResult::Err(ReadBytesFailure::Io);
        }
    };
    let Ok(info) = handle.metadata() else {
        return ReadBytesResult::Err(ReadBytesFailure::Io);
    };
    if !info.is_file() {
        return ReadBytesResult::Err(ReadBytesFailure::NotRegular);
    }
    if single_link && info.nlink() != 1 {
        return ReadBytesResult::Err(ReadBytesFailure::NotRegular);
    }
    if info.len() > cap as u64 {
        return ReadBytesResult::Err(ReadBytesFailure::TooLarge);
    }
    let mut buf = Vec::new();
    let limit = (cap as u64).saturating_add(1);
    if std::io::Read::by_ref(&mut handle).take(limit).read_to_end(&mut buf).is_err() {
        return ReadBytesResult::Err(ReadBytesFailure::Io);
    }
    if buf.len() > cap {
        return ReadBytesResult::Err(ReadBytesFailure::TooLarge);
    }
    let Ok(after) = std::fs::symlink_metadata(file) else {
        return ReadBytesResult::Err(ReadBytesFailure::Io);
    };
    if !after.is_file() || after.file_type().is_symlink() || after.dev() != info.dev() || after.ino() != info.ino() {
        return ReadBytesResult::Err(ReadBytesFailure::NotRegular);
    }
    let Ok(real) = std::fs::canonicalize(file) else {
        return ReadBytesResult::Err(ReadBytesFailure::Io);
    };
    if real != normalize_path(file) {
        return ReadBytesResult::Err(ReadBytesFailure::NotRegular);
    }
    ReadBytesResult::Ok { bytes: buf, mode: info.mode() & 0o777 }
}

/// Error code marker used when a folder moved during file creation.
pub const MOVED_CODE: &str = "EAIDENMOVED";

/// Error returned by [`PageFileFs`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageFsError {
    /// POSIX or synthetic (`EAIDENMOVED`) error code.
    pub code: Option<String>,
    /// True when a file created by this call was emptied through its own handle and left on disk.
    pub aiden_left_empty: bool,
}

impl PageFsError {
    /// Construct from a code.
    pub fn with_code(code: impl Into<String>) -> Self {
        Self { code: Some(code.into()), aiden_left_empty: false }
    }

    /// Construct from an `io::Error`.
    pub fn from_io(err: &std::io::Error) -> Self {
        let code = io_code(err)
            .or_else(|| match err.kind() {
                std::io::ErrorKind::NotFound => Some("ENOENT"),
                std::io::ErrorKind::AlreadyExists => Some("EEXIST"),
                std::io::ErrorKind::PermissionDenied => Some("EACCES"),
                _ => None,
            })
            .map(str::to_owned);
        Self { code, aiden_left_empty: false }
    }

    /// Construct a `MOVED` error.
    pub fn moved() -> Self {
        Self::with_code(MOVED_CODE)
    }

    /// Mark `aiden_left_empty = true`.
    pub fn left_empty(mut self) -> Self {
        self.aiden_left_empty = true;
        self
    }
}

/// Minimal `lstat` info for [`PageFileFs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageLstatInfo {
    /// True if directory (and not symlink).
    pub is_dir: bool,
    /// True if symlink.
    pub is_symlink: bool,
    /// `st_dev`.
    pub dev: u64,
    /// `st_ino`.
    pub ino: u64,
}

/// Injectable filesystem seam for [`confined_target`], [`write_confined_file`], [`rewrite_confined_file`], and [`check_absent`].
pub trait PageFileFs: Send + Sync {
    /// Lstat without following symlinks.
    fn lstat(&self, target: &Path) -> Result<PageLstatInfo, PageFsError> {
        let meta = std::fs::symlink_metadata(target).map_err(|e| PageFsError::from_io(&e))?;
        let is_symlink = meta.file_type().is_symlink();
        Ok(PageLstatInfo { is_dir: !is_symlink && meta.is_dir(), is_symlink, dev: meta.dev(), ino: meta.ino() })
    }

    /// Canonicalize path.
    fn realpath(&self, target: &Path) -> Result<PathBuf, PageFsError> {
        std::fs::canonicalize(target).map_err(|e| PageFsError::from_io(&e))
    }

    /// Create one directory (never recursive).
    fn mkdir(&self, dir: &Path) -> Result<(), PageFsError> {
        make_page_folder(dir)
    }

    /// Remove an empty directory.
    fn rmdir(&self, dir: &Path) -> Result<(), PageFsError> {
        std::fs::remove_dir(dir).map_err(|e| PageFsError::from_io(&e))
    }

    /// Create `file` exclusively (`O_EXCL`), never overwriting an existing entry.
    fn write_file(&self, file: &Path, bytes: &[u8], mode: u32) -> Result<(), PageFsError> {
        create_page_file(file, bytes, mode, None)
    }
}

/// Default real-OS implementation of [`PageFileFs`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RealPageFileFs;

impl PageFileFs for RealPageFileFs {}

/// Whether `dir` is still the open folder: same device & inode, at its own real path.
pub fn still_at(handle: &File, dir: &Path) -> bool {
    let (Ok(held), Ok(now), Ok(real)) = (handle.metadata(), std::fs::symlink_metadata(dir), std::fs::canonicalize(dir))
    else {
        return false;
    };
    real == dir && !now.file_type().is_symlink() && now.is_dir() && held.dev() == now.dev() && held.ino() == now.ino()
}

fn open_held_folder(dir: &Path) -> Result<File, PageFsError> {
    let handle = OpenOptions::new()
        .read(true)
        .custom_flags(O_DIRECTORY_FLAG | O_NOFOLLOW_FLAG)
        .open(dir)
        .map_err(|e| PageFsError::from_io(&e))?;
    if !still_at(&handle, dir) {
        return Err(PageFsError::moved());
    }
    Ok(handle)
}

#[cfg(target_os = "linux")]
fn holds(folder: &File, file: &Path, info_dev: u64, info_ino: u64, by_handle: bool) -> bool {
    use std::os::fd::AsRawFd;
    let target = if by_handle {
        let Some(name) = file.file_name() else {
            return false;
        };
        PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd())).join(name)
    } else {
        file.to_path_buf()
    };
    std::fs::symlink_metadata(&target).is_ok_and(|e| e.dev() == info_dev && e.ino() == info_ino)
}

#[cfg(not(target_os = "linux"))]
fn holds(_folder: &File, file: &Path, info_dev: u64, info_ino: u64, _by_handle: bool) -> bool {
    std::fs::symlink_metadata(file).is_ok_and(|e| e.dev() == info_dev && e.ino() == info_ino)
}

fn make_page_folder(dir: &Path) -> Result<(), PageFsError> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let Some(parent_path) = dir.parent() else {
            return Err(PageFsError::with_code("EINVAL"));
        };
        let Some(name) = dir.file_name() else {
            return Err(PageFsError::with_code("EINVAL"));
        };
        let parent = open_held_folder(parent_path)?;
        let at = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd())).join(name);
        std::fs::create_dir(&at).map_err(|e| PageFsError::from_io(&e))
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::fs::create_dir(dir).map_err(|e| PageFsError::from_io(&e))
    }
}

/// Race hooks for [`create_page_file`] tests.
pub struct CreateRace<'a> {
    /// Invoked right before `open(O_CREAT | O_EXCL)`.
    pub before_create: Option<&'a dyn Fn()>,
    /// Invoked right after `open(O_CREAT | O_EXCL)`.
    pub after_create: Option<&'a dyn Fn()>,
}

/// Creates `file` empty with `O_EXCL`, then writes `bytes` through its own handle.
pub fn create_page_file(
    file: &Path,
    bytes: &[u8],
    mode: u32,
    race: Option<&CreateRace<'_>>,
) -> Result<(), PageFsError> {
    let is_darwin = cfg!(target_os = "macos");
    let is_linux = cfg!(target_os = "linux");
    let folder = if is_darwin {
        None
    } else {
        let Some(parent) = file.parent() else {
            return Err(PageFsError::with_code("EINVAL"));
        };
        Some(open_held_folder(parent)?)
    };

    #[cfg(target_os = "linux")]
    let at: PathBuf = match &folder {
        Some(f) if is_linux => {
            use std::os::fd::AsRawFd;
            let Some(name) = file.file_name() else {
                return Err(PageFsError::with_code("EINVAL"));
            };
            PathBuf::from(format!("/proc/self/fd/{}", f.as_raw_fd())).join(name)
        }
        _ => file.to_path_buf(),
    };
    #[cfg(not(target_os = "linux"))]
    let at: PathBuf = file.to_path_buf();

    if let Some(r) = race
        && let Some(before) = r.before_create
    {
        before();
    }

    let extra_flag = if folder.is_some() { O_NOFOLLOW_FLAG } else { O_NOFOLLOW_ANY };
    let mut created =
        OpenOptions::new().write(true).create_new(true).mode(mode).custom_flags(extra_flag).open(&at).map_err(
            |err| {
                let p_err = PageFsError::from_io(&err);
                if folder.is_none() && p_err.code.as_deref() == Some("ELOOP") { PageFsError::moved() } else { p_err }
            },
        )?;

    if let Some(r) = race
        && let Some(after) = r.after_create
    {
        after();
    }

    if let Some(ref held) = folder {
        let info = created.metadata().map_err(|e| PageFsError::from_io(&e).left_empty())?;
        let Some(parent) = file.parent() else {
            return Err(PageFsError::moved().left_empty());
        };
        if !holds(held, file, info.dev(), info.ino(), is_linux) || !still_at(held, parent) {
            return Err(PageFsError::moved().left_empty());
        }
    }

    if let Err(err) = created.write_all(bytes) {
        drop(created.set_len(0));
        return Err(PageFsError::from_io(&err).left_empty());
    }
    Ok(())
}

/// Refusal reason for [`confined_target`] and [`write_confined_file`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetRefusalReason {
    /// Invalid or outside workspace path.
    Outside,
    /// Symlink encountered or folder moved during write.
    Link,
    /// Other I/O error.
    Io,
    /// Target file or folder already exists (including case-insensitive clash).
    Exists,
}

/// Result of [`confined_target`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfinedTarget {
    /// Confined target path (and optional newly created parent folder).
    Ok {
        /// Resolved absolute target path.
        absolute: PathBuf,
        /// Newly created last folder, if `create` made one.
        created_folder: Option<PathBuf>,
    },
    /// Refused.
    Err(TargetRefusalReason),
}

fn case_only_rename(parent: &Path, real: &Path) -> bool {
    let (Some(name), Some(real_name)) = (parent.file_name(), real.file_name()) else {
        return false;
    };
    let name_s = name.to_string_lossy();
    let real_s = real_name.to_string_lossy();
    real.parent() == parent.parent() && real_s != name_s && real_s.to_lowercase() == name_s.to_lowercase()
}

fn is_workspace_rel_path(value: &str) -> bool {
    if value.is_empty() || value.contains('\\') || value.contains('\0') || value.starts_with('/') {
        return false;
    }
    value.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// Where a workspace-relative file may be read, trashed, or written without following a link (S95).
pub fn confined_target(
    workspace_real: &Path,
    workspace_rel_path: &str,
    create: bool,
    fs: &dyn PageFileFs,
) -> ConfinedTarget {
    if !is_workspace_rel_path(workspace_rel_path) || !workspace_real.is_absolute() {
        return ConfinedTarget::Err(TargetRefusalReason::Outside);
    }
    match fs.realpath(workspace_real) {
        Ok(real) if real == workspace_real => {}
        Ok(_) => return ConfinedTarget::Err(TargetRefusalReason::Link),
        Err(_) => return ConfinedTarget::Err(TargetRefusalReason::Io),
    }

    let segments: Vec<&str> = workspace_rel_path.split('/').collect();
    let folders = &segments[..segments.len().saturating_sub(1)];
    let mut current = workspace_real.to_path_buf();
    let mut created_folder: Option<PathBuf> = None;

    for (index, folder_seg) in folders.iter().enumerate() {
        current.push(folder_seg);
        let is_last = index + 1 == folders.len();
        let info = match fs.lstat(&current) {
            Ok(i) => i,
            Err(err) => {
                if err.code.as_deref() != Some("ENOENT") || !create || !is_last {
                    return ConfinedTarget::Err(TargetRefusalReason::Io);
                }
                match fs.mkdir(&current) {
                    Ok(()) => {
                        created_folder = Some(current.clone());
                        continue;
                    }
                    Err(made) => {
                        if made.code.as_deref() != Some("EEXIST") {
                            return ConfinedTarget::Err(TargetRefusalReason::Io);
                        }
                        match fs.lstat(&current) {
                            Ok(i) => i,
                            Err(_) => return ConfinedTarget::Err(TargetRefusalReason::Io),
                        }
                    }
                }
            }
        };
        if info.is_symlink {
            return ConfinedTarget::Err(TargetRefusalReason::Link);
        }
        if !info.is_dir {
            return ConfinedTarget::Err(if create && is_last {
                TargetRefusalReason::Exists
            } else {
                TargetRefusalReason::Io
            });
        }
    }

    let mut absolute = workspace_real.to_path_buf();
    for seg in &segments {
        absolute.push(seg);
    }
    let absolute = normalize_path(&absolute);

    match fs.lstat(&absolute) {
        Ok(info) if info.is_symlink => return ConfinedTarget::Err(TargetRefusalReason::Link),
        Ok(_) => {}
        Err(err) if err.code.as_deref() == Some("ENOENT") => {}
        Err(_) => return ConfinedTarget::Err(TargetRefusalReason::Io),
    }

    let Some(parent) = absolute.parent() else {
        return ConfinedTarget::Err(TargetRefusalReason::Io);
    };
    match fs.realpath(parent) {
        Ok(real) => {
            if create && created_folder.is_none() && !folders.is_empty() && case_only_rename(parent, &real) {
                return ConfinedTarget::Err(TargetRefusalReason::Exists);
            }
            if real != parent || !is_path_inside(workspace_real, &real) {
                return ConfinedTarget::Err(TargetRefusalReason::Link);
            }
        }
        Err(_) => return ConfinedTarget::Err(TargetRefusalReason::Io),
    }

    ConfinedTarget::Ok { absolute, created_folder }
}

/// Result of [`write_confined_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteConfinedResult {
    /// File created exclusively and written.
    Ok {
        /// Absolute target path.
        absolute: PathBuf,
        /// Newly created parent folder, if any.
        created_folder: Option<PathBuf>,
    },
    /// Refused or failed.
    Err {
        /// Failure reason.
        reason: TargetRefusalReason,
        /// Relative path of an empty file left on disk if write failed after create.
        empty: Option<String>,
    },
}

/// Writes a new file exclusively (`wx`) through [`confined_target`].
pub fn write_confined_file(
    workspace_real: &Path,
    workspace_rel_path: &str,
    bytes: &[u8],
    mode: u32,
    create: bool,
    fs: &dyn PageFileFs,
) -> WriteConfinedResult {
    let (absolute, created_folder) = match confined_target(workspace_real, workspace_rel_path, create, fs) {
        ConfinedTarget::Ok { absolute, created_folder } => (absolute, created_folder),
        ConfinedTarget::Err(reason) => return WriteConfinedResult::Err { reason, empty: None },
    };
    match fs.write_file(&absolute, bytes, mode) {
        Ok(()) => WriteConfinedResult::Ok { absolute, created_folder },
        Err(err) => {
            let reason = match err.code.as_deref() {
                Some("EEXIST") => TargetRefusalReason::Exists,
                Some(MOVED_CODE) => TargetRefusalReason::Link,
                _ => TargetRefusalReason::Io,
            };
            WriteConfinedResult::Err { reason, empty: err.aiden_left_empty.then(|| workspace_rel_path.to_owned()) }
        }
    }
}

// ── 5c: In-place rewrite through one held handle (S333) ──

/// Positional write hook signature for testing short writes and failures (`PositionalWrite`).
pub type PositionalWriteFn = Box<dyn FnMut(&File, &[u8], usize, usize, u64) -> std::io::Result<usize> + Send>;

/// Failure reason for [`RewriteHandle::write`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewriteWriteFailure {
    /// Path or folder moved / linked between open and write.
    Link,
    /// File gained a hard link or ceased to be regular.
    NotRegular,
    /// I/O error.
    Io,
}

/// Outcome of [`RewriteHandle::write`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewriteWrite {
    /// Bytes written and truncated cleanly.
    Ok,
    /// Write refused or failed.
    Err {
        /// Failure reason.
        reason: RewriteWriteFailure,
        /// Whether any byte may have reached the file.
        touched: bool,
    },
}

/// Refusal reason when opening a file for [`rewrite_confined_file`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewriteOpenRefusal {
    /// Outside workspace or invalid relative path.
    Outside,
    /// Symlink encountered or folder moved.
    Link,
    /// Directory, FIFO, hard-linked (`nlink != 1`), or non-regular file.
    NotRegular,
    /// File exceeds `cap`.
    TooLarge,
    /// File missing.
    Missing,
    /// Other I/O error.
    Io,
    /// Platform other than macOS/Linux.
    Unavailable,
}

/// Race hooks for [`rewrite_confined_file`].
pub struct RewriteRace {
    /// Invoked right after opening the descriptor.
    pub after_open: Option<Box<dyn Fn() + Send + Sync>>,
    /// Invoked right before each `write` call.
    pub before_write: Option<Box<dyn Fn() + Send + Sync>>,
}

/// Options for [`rewrite_confined_file`].
#[derive(Default)]
pub struct RewriteConfinedOptions<'a> {
    /// Optional custom `PageFileFs` for `confined_target`.
    pub fs: Option<&'a dyn PageFileFs>,
    /// Override platform name (`"darwin"`, `"linux"`, `"win32"`, etc.).
    pub platform: Option<&'a str>,
    /// Optional race hooks.
    pub race: Option<RewriteRace>,
    /// Optional custom positional write wrapper (for short-write / failure tests).
    pub handle_write: Option<PositionalWriteFn>,
}

const REWRITE_MAX_WRITES: usize = 2;

fn open_refusal(err: &PageFsError) -> RewriteOpenRefusal {
    match err.code.as_deref() {
        Some("ELOOP" | "EMLINK" | MOVED_CODE) => RewriteOpenRefusal::Link,
        Some("EISDIR" | "ENXIO" | "EOPNOTSUPP") => RewriteOpenRefusal::NotRegular,
        Some("ENOENT" | "ENOTDIR") => RewriteOpenRefusal::Missing,
        _ => RewriteOpenRefusal::Io,
    }
}

fn current_platform() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "darwin"
    }
    #[cfg(target_os = "linux")]
    {
        "linux"
    }
    #[cfg(target_os = "windows")]
    {
        "win32"
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        std::env::consts::OS
    }
}

/// Open, verified page file whose bytes may be replaced in place through one inode-bound handle.
pub struct RewriteHandle {
    /// The file's bytes read from the descriptor before any write.
    pub before: Vec<u8>,
    /// File permission bits (`mode & 0o777`).
    pub mode: u32,
    file: Option<File>,
    held: Option<File>,
    absolute: PathBuf,
    dir: PathBuf,
    by_handle: bool,
    writes: usize,
    closed: bool,
    before_write: Option<Box<dyn Fn() + Send + Sync>>,
    positional: Option<PositionalWriteFn>,
}

impl RewriteHandle {
    fn intact(&self) -> Result<(), RewriteWriteFailure> {
        let Some(ref handle) = self.file else {
            return Err(RewriteWriteFailure::Io);
        };
        let Ok(info) = handle.metadata() else {
            return Err(RewriteWriteFailure::Io);
        };
        if !info.is_file() || info.nlink() != 1 {
            return Err(RewriteWriteFailure::NotRegular);
        }
        if let Some(ref held) = self.held {
            if !holds(held, &self.absolute, info.dev(), info.ino(), self.by_handle) || !still_at(held, &self.dir) {
                return Err(RewriteWriteFailure::Link);
            }
        } else {
            let entry = match std::fs::symlink_metadata(&self.absolute) {
                Ok(m) => m,
                Err(err) => {
                    let code = io_code(&err);
                    return Err(if matches!(code, Some("ENOENT" | "ENOTDIR")) {
                        RewriteWriteFailure::Link
                    } else {
                        RewriteWriteFailure::Io
                    });
                }
            };
            let real = match std::fs::canonicalize(&self.dir) {
                Ok(p) => p,
                Err(err) => {
                    let code = io_code(&err);
                    return Err(if matches!(code, Some("ENOENT" | "ENOTDIR")) {
                        RewriteWriteFailure::Link
                    } else {
                        RewriteWriteFailure::Io
                    });
                }
            };
            if real != self.dir || entry.dev() != info.dev() || entry.ino() != info.ino() {
                return Err(RewriteWriteFailure::Link);
            }
        }
        Ok(())
    }

    /// Replace the file's bytes in place through its held descriptor.
    /// Returns `Err` if called after `close()` or more than twice.
    pub fn write(&mut self, bytes: &[u8]) -> Result<RewriteWrite, String> {
        if self.closed {
            return Err("The page file was already closed.".to_owned());
        }
        if self.writes >= REWRITE_MAX_WRITES {
            return Err("The page file was already written twice.".to_owned());
        }
        self.writes += 1;
        if let Some(ref hook) = self.before_write {
            hook();
        }
        if let Err(reason) = self.intact() {
            return Ok(RewriteWrite::Err { reason, touched: false });
        }
        let Some(ref handle) = self.file else {
            return Ok(RewriteWrite::Err { reason: RewriteWriteFailure::Io, touched: false });
        };
        let mut written = 0usize;
        while written < bytes.len() {
            let remaining = bytes.len() - written;
            let res = match self.positional.as_mut() {
                Some(custom) => custom(handle, bytes, written, remaining, written as u64),
                None => handle.write_at(&bytes[written..], written as u64),
            };
            match res {
                Ok(n) if n > 0 => written += n,
                _ => return Ok(RewriteWrite::Err { reason: RewriteWriteFailure::Io, touched: true }),
            }
        }
        if handle.set_len(bytes.len() as u64).is_err() {
            return Ok(RewriteWrite::Err { reason: RewriteWriteFailure::Io, touched: true });
        }
        Ok(RewriteWrite::Ok)
    }

    /// Close the file and any held folder; safe to call more than once.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.file = None;
        self.held = None;
    }
}

/// Opens a workspace file to replace its bytes in place through one inode-bound handle (S333).
pub fn rewrite_confined_file(
    workspace_real: &Path,
    workspace_rel_path: &str,
    cap: usize,
    options: RewriteConfinedOptions<'_>,
) -> Result<RewriteHandle, RewriteOpenRefusal> {
    let platform = options.platform.unwrap_or(current_platform());
    if platform != "darwin" && platform != "linux" {
        return Err(RewriteOpenRefusal::Unavailable);
    }
    let by_handle = platform == "linux";
    let real_fs = RealPageFileFs;
    let fs: &dyn PageFileFs = options.fs.unwrap_or(&real_fs);
    let absolute = match confined_target(workspace_real, workspace_rel_path, false, fs) {
        ConfinedTarget::Ok { absolute, .. } => absolute,
        ConfinedTarget::Err(TargetRefusalReason::Outside) => return Err(RewriteOpenRefusal::Outside),
        ConfinedTarget::Err(TargetRefusalReason::Link) => return Err(RewriteOpenRefusal::Link),
        ConfinedTarget::Err(TargetRefusalReason::Exists | TargetRefusalReason::Io) => {
            return Err(RewriteOpenRefusal::Io);
        }
    };
    let Some(dir) = absolute.parent().map(Path::to_path_buf) else {
        return Err(RewriteOpenRefusal::Io);
    };

    let (held, file) = if by_handle {
        let folder = open_held_folder(&dir).map_err(|e| open_refusal(&e))?;
        #[cfg(target_os = "linux")]
        let target_path = {
            use std::os::fd::AsRawFd;
            let Some(name) = absolute.file_name() else {
                return Err(RewriteOpenRefusal::Io);
            };
            PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd())).join(name)
        };
        #[cfg(not(target_os = "linux"))]
        let target_path = absolute.clone();
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_NONBLOCK_FLAG | O_NOFOLLOW_FLAG)
            .open(&target_path)
            .map_err(|e| open_refusal(&PageFsError::from_io(&e)))?;
        (Some(folder), f)
    } else {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_NONBLOCK_FLAG | O_NOFOLLOW_ANY)
            .open(&absolute)
            .map_err(|e| open_refusal(&PageFsError::from_io(&e)))?;
        (None, f)
    };

    let (after_open, before_write) = match options.race {
        Some(r) => (r.after_open, r.before_write),
        None => (None, None),
    };
    if let Some(hook) = after_open {
        hook();
    }

    let info = file.metadata().map_err(|_| RewriteOpenRefusal::Io)?;
    if !info.is_file() || info.nlink() != 1 {
        return Err(RewriteOpenRefusal::NotRegular);
    }
    if info.len() > cap as u64 {
        return Err(RewriteOpenRefusal::TooLarge);
    }

    let mut handle = RewriteHandle {
        before: Vec::new(),
        mode: info.mode() & 0o777,
        file: Some(file),
        held,
        absolute,
        dir,
        by_handle,
        writes: 0,
        closed: false,
        before_write,
        positional: options.handle_write,
    };

    if let Err(reason) = handle.intact() {
        return Err(match reason {
            RewriteWriteFailure::Link => RewriteOpenRefusal::Link,
            RewriteWriteFailure::NotRegular => RewriteOpenRefusal::NotRegular,
            RewriteWriteFailure::Io => RewriteOpenRefusal::Io,
        });
    }

    let mut buf = Vec::new();
    let mut offset = 0u64;
    let mut chunk = [0u8; 8192];
    if let Some(ref f) = handle.file {
        loop {
            let n = f.read_at(&mut chunk, offset).map_err(|_| RewriteOpenRefusal::Io)?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            offset += n as u64;
            if buf.len() > cap {
                return Err(RewriteOpenRefusal::TooLarge);
            }
        }
    }
    handle.before = buf;
    Ok(handle)
}

/// Outcome of [`check_absent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbsentCheck {
    /// Path (or its last folder) is absent under a confined real parent.
    Absent,
    /// Target or its last folder already exists (including case-insensitive clash).
    Exists,
    /// Link, invalid path, missing ancestor, or I/O error.
    Io,
}

/// Whether nothing is at a workspace file's path, so an undo may write it back with `wx` (S342).
pub fn check_absent(workspace_real: &Path, workspace_rel_path: &str, fs: &dyn PageFileFs) -> AbsentCheck {
    if !is_workspace_rel_path(workspace_rel_path) || !workspace_real.is_absolute() {
        return AbsentCheck::Io;
    }
    match fs.realpath(workspace_real) {
        Ok(real) if real == workspace_real => {}
        _ => return AbsentCheck::Io,
    }
    let confined = |dir: &Path, last_folder: bool| -> AbsentCheck {
        match fs.realpath(dir) {
            Ok(real) => {
                if last_folder && case_only_rename(dir, &real) {
                    return AbsentCheck::Exists;
                }
                if real == dir && is_path_inside(workspace_real, &real) { AbsentCheck::Absent } else { AbsentCheck::Io }
            }
            Err(_) => AbsentCheck::Io,
        }
    };

    let segments: Vec<&str> = workspace_rel_path.split('/').collect();
    let folders = &segments[..segments.len().saturating_sub(1)];
    let mut current = workspace_real.to_path_buf();
    for (index, seg) in folders.iter().enumerate() {
        let parent = current.clone();
        current.push(seg);
        let is_last = index + 1 == folders.len();
        let info = match fs.lstat(&current) {
            Ok(i) => i,
            Err(err) => {
                if err.code.as_deref() != Some("ENOENT") || !is_last {
                    return AbsentCheck::Io;
                }
                return match confined(&parent, false) {
                    AbsentCheck::Absent => AbsentCheck::Absent,
                    _ => AbsentCheck::Io,
                };
            }
        };
        if info.is_symlink {
            return AbsentCheck::Io;
        }
        if !info.is_dir {
            return if is_last { AbsentCheck::Exists } else { AbsentCheck::Io };
        }
    }

    let at = confined(&current, !folders.is_empty());
    if at != AbsentCheck::Absent {
        return at;
    }

    let mut target = workspace_real.to_path_buf();
    for seg in &segments {
        target.push(seg);
    }
    let target = normalize_path(&target);
    match fs.lstat(&target) {
        Ok(info) => {
            if info.is_symlink {
                AbsentCheck::Io
            } else {
                AbsentCheck::Exists
            }
        }
        Err(err) => {
            if err.code.as_deref() == Some("ENOENT") {
                AbsentCheck::Absent
            } else {
                AbsentCheck::Io
            }
        }
    }
}
