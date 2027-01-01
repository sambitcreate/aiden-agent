//! Model-authored workspace artifact file-source credential policy & confined descriptor-traversal reader
//! (`main/services/workspace-artifacts/file-policy.ts` + `linux-file-read.ts`).

use std::fs::File;
use std::io::Read;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use aiden_agent_core::CancelSignal;
use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use rustix::fs::{Mode, OFlags, fstat, openat};
use thiserror::Error;

/// `ARTIFACT_FILE_DENIED`.
pub const ARTIFACT_FILE_DENIED: &str = "Credential files are unavailable to workspace artifacts.";

/// Max bytes the confined reader will read (`1_500_000`).
pub const CONFINED_MAX_BYTES: usize = 1_500_000;

/// Max editor lines (`MAX_EDITOR_LINES`).
pub const MAX_EDITOR_LINES: usize = 50_000;

/// Root directory identity (`ManagedWorktreeRootIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootIdentity {
    pub path: String,
    pub device: u64,
    pub inode: u64,
}

/// File identity (`device`, `inode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileIdentity {
    pub device: u64,
    pub inode: u64,
}

/// Confined file identity (`ConfinedWorkspaceFileIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedFileIdentity {
    pub root: RootIdentity,
    pub file: FileIdentity,
}

/// Errors produced by artifact file policy & confined reading.
#[derive(Debug, Error)]
pub enum ArtifactFileError {
    /// Policy denial: drops cached data (`policyDenied: true`).
    #[error("{0}")]
    Denied(String),
    /// File or ancestor changed between admission and read.
    #[error(
        "{0} changed while Aiden was reading it, so the page keeps the data it read before. The next refresh reads it again."
    )]
    Changed(String),
    /// Confined descriptor-traversal mismatch (`LinuxArtifactFileChangedError`).
    #[error("The artifact file could not be read safely.")]
    ConfinedChanged,
    /// Workspace folder or ancestor is unsafe (symlink, non-directory, or unreadable).
    #[error(
        "Aiden could not safely read {0}: the workspace folder, or a folder on the way to the file, is a link or not a folder, or Aiden may not open it. Nothing was read."
    )]
    Unsafe(String),
    /// Workspace folder itself is gone.
    #[error("The workspace folder is gone, so Aiden could not read {0}.")]
    FolderGone(String),
    /// File does not exist (`ENOENT`).
    #[error("There is no file at {0}.")]
    NotFound(String),
    /// System refused read (e.g. `EACCES`/`EPERM`).
    #[error("{0} cannot be read.")]
    Unreadable(String),
    /// Too large to read.
    #[error("The artifact file is too large to read.")]
    TooLarge,
    /// Binary or invalid UTF-8.
    #[error("{0} is not a text file.")]
    NotText(String),
    /// Cancelled via `CancelSignal`.
    #[error("Cancelled.")]
    Aborted,
}

impl ArtifactFileError {
    /// True when this is a policy denial (`WorkspaceArtifactFileDeniedError`).
    pub fn is_policy_denied(&self) -> bool {
        matches!(self, Self::Denied(_))
    }
}

/// `assertArtifactFilePath(file)`.
pub fn assert_artifact_file_path(file: &str) -> Result<(), ArtifactFileError> {
    if is_protected_credential_path(file, ProtectedPathFinalKind::File) {
        return Err(ArtifactFileError::Denied(ARTIFACT_FILE_DENIED.to_owned()));
    }
    Ok(())
}

fn missing_or_outside(file: &str) -> String {
    format!("{file} is missing or leads outside the workspace folder.")
}

/// Captures the canonical root directory's device/inode identity, refusing symlinks or non-directories.
pub fn capture_root_identity(root: &Path) -> Result<RootIdentity, ArtifactFileError> {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ArtifactFileError::FolderGone(root.display().to_string()));
        }
        Err(_) => return Err(ArtifactFileError::Unsafe(root.display().to_string())),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(ArtifactFileError::Unsafe(root.display().to_string()));
    }
    let canonical = std::fs::canonicalize(root).map_err(|_| ArtifactFileError::Unsafe(root.display().to_string()))?;
    let cmeta =
        std::fs::symlink_metadata(&canonical).map_err(|_| ArtifactFileError::Unsafe(root.display().to_string()))?;
    if cmeta.file_type().is_symlink() || !cmeta.is_dir() {
        return Err(ArtifactFileError::Unsafe(root.display().to_string()));
    }
    Ok(RootIdentity { path: canonical.to_string_lossy().into_owned(), device: cmeta.dev(), inode: cmeta.ino() })
}

fn link_on_path(root: &Path, file: &str) -> bool {
    let mut at = root.to_path_buf();
    for part in file.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".") {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return true;
                }
            }
            Err(_) => return false,
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    size: u64,
    ctime_sec: i64,
    ctime_nsec: i64,
    mtime_sec: i64,
    mtime_nsec: i64,
}

fn stamp_of(meta: &std::fs::Metadata) -> FileStamp {
    FileStamp {
        device: meta.dev(),
        inode: meta.ino(),
        size: meta.size(),
        ctime_sec: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
        mtime_sec: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
    }
}

fn root_unchanged(root: &RootIdentity) -> bool {
    let path = Path::new(&root.path);
    let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
    if !meta.is_dir() || meta.dev() != root.device || meta.ino() != root.inode {
        return false;
    }
    std::fs::canonicalize(path).ok().is_some_and(|c| c.to_string_lossy() == root.path)
}

fn is_refusal(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied
}

fn read_refused(root: &RootIdentity, relative: &str, stamp: &FileStamp) -> bool {
    let at = Path::new(&root.path).join(relative);
    let check = || -> u8 {
        if !root_unchanged(root) || link_on_path(Path::new(&root.path), relative) {
            return 2; // changed
        }
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_file() && stamp_of(&meta) == *stamp => 0, // same
            Ok(_) => 2,
            Err(e) if is_refusal(&e) => 1, // refused
            Err(_) => 2,
        }
    };
    let first = check();
    if first != 0 {
        return first == 1 && root_unchanged(root);
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    match openat(rustix::fs::CWD, &at, flags, Mode::empty()) {
        Ok(_) => false,
        Err(errno) => {
            let io_err = std::io::Error::from_raw_os_error(errno.raw_os_error());
            is_refusal(&io_err) && check() != 2
        }
    }
}

struct AdmittedFile {
    identity: RootIdentity,
    relative: String,
    file: FileIdentity,
    stamp: FileStamp,
}

fn admit_file(root: &Path, file: &str) -> Result<AdmittedFile, ArtifactFileError> {
    assert_artifact_file_path(file)?;
    if file.is_empty() || Path::new(file).is_absolute() || file.split(['/', '\\']).any(|s| s == "..") {
        let label = if file.is_empty() { "The file" } else { file };
        return Err(ArtifactFileError::Denied(format!("{label} is not a path inside the workspace folder.")));
    }
    let identity = capture_root_identity(root).map_err(|e| match e {
        ArtifactFileError::FolderGone(_) => ArtifactFileError::FolderGone(file.to_owned()),
        ArtifactFileError::Unsafe(_) => ArtifactFileError::Unsafe(file.to_owned()),
        other => other,
    })?;
    let root_path = Path::new(&identity.path);
    let candidate = root_path.join(file);
    let canonical = match std::fs::canonicalize(&candidate) {
        Ok(c) => c,
        Err(e) => {
            if link_on_path(root_path, file) {
                return Err(ArtifactFileError::Denied(missing_or_outside(file)));
            }
            if e.kind() == std::io::ErrorKind::NotFound {
                return Err(ArtifactFileError::NotFound(file.to_owned()));
            }
            return Err(ArtifactFileError::Unreadable(file.to_owned()));
        }
    };
    let Ok(rel_path) = canonical.strip_prefix(root_path) else {
        return Err(ArtifactFileError::Denied(missing_or_outside(file)));
    };
    let relative = rel_path.to_string_lossy().replace('\\', "/");
    if relative.is_empty() || relative == ".." || relative.starts_with("../") {
        return Err(ArtifactFileError::Denied(missing_or_outside(file)));
    }
    assert_artifact_file_path(&relative)?;
    let info = std::fs::symlink_metadata(&canonical).map_err(|_| ArtifactFileError::Unreadable(file.to_owned()))?;
    if !info.is_file() || info.file_type().is_symlink() {
        return Err(ArtifactFileError::Denied(format!("{file} is not a file.")));
    }
    if info.nlink() != 1 {
        return Err(ArtifactFileError::Denied(format!(
            "{file} has more than one hard link, so an artifact cannot read it."
        )));
    }
    Ok(AdmittedFile {
        identity,
        relative,
        file: FileIdentity { device: info.dev(), inode: info.ino() },
        stamp: stamp_of(&info),
    })
}

/// Metadata-only check (`artifactFileAllowed`).
pub fn artifact_file_allowed(root: &Path, file: &str) -> Result<bool, ArtifactFileError> {
    match admit_file(root, file) {
        Ok(_) => Ok(true),
        Err(ArtifactFileError::Denied(_)) => Ok(false),
        Err(other) => Err(other),
    }
}

/// Optional deterministic race hooks for confined descriptor-traversal tests.
#[derive(Default)]
pub struct ConfinedReadHooks<'a> {
    /// Fired immediately after each directory component inside root is opened via `openat`.
    pub after_directory_open: Option<&'a dyn Fn(&str)>,
    /// Fired immediately after bytes are read from the opened leaf fd, before the post-read `fstat`.
    pub after_read: Option<&'a dyn Fn()>,
}

fn validate_segments(value: &str) -> Result<Vec<&str>, ArtifactFileError> {
    let parts: Vec<&str> = value.split('/').collect();
    if parts.is_empty() || parts.iter().any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains('\0')) {
        return Err(ArtifactFileError::ConfinedChanged);
    }
    Ok(parts)
}

/// Descriptor-anchored traversal via `openat(..., O_DIRECTORY | O_NOFOLLOW)` from `/`, matching
/// `readLinuxArtifactFile` (and working identically on both Linux and macOS via `rustix::fs::openat`).
pub fn read_confined_artifact_file(
    identity: &ConfinedFileIdentity,
    relative_path: &str,
    signal: Option<&CancelSignal>,
    hooks: ConfinedReadHooks<'_>,
) -> Result<Vec<u8>, ArtifactFileError> {
    if !identity.root.path.starts_with('/') {
        return Err(ArtifactFileError::ConfinedChanged);
    }
    let root_parts = if identity.root.path == "/" { Vec::new() } else { validate_segments(&identity.root.path[1..])? };
    let mut parts = validate_segments(relative_path)?;
    let leaf = parts.pop().ok_or(ArtifactFileError::ConfinedChanged)?;
    if signal.is_some_and(CancelSignal::is_cancelled) {
        return Err(ArtifactFileError::Aborted);
    }
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW;
    let file_flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW;

    let map_open_err = |errno: rustix::io::Errno| -> ArtifactFileError {
        if errno == rustix::io::Errno::LOOP || errno == rustix::io::Errno::NOTDIR || errno == rustix::io::Errno::NOENT {
            ArtifactFileError::ConfinedChanged
        } else if errno == rustix::io::Errno::ACCESS || errno == rustix::io::Errno::PERM {
            ArtifactFileError::Unreadable(relative_path.to_owned())
        } else {
            ArtifactFileError::ConfinedChanged
        }
    };

    let mut dir_fd = openat(rustix::fs::CWD, "/", dir_flags, Mode::empty()).map_err(map_open_err)?;
    for part in root_parts {
        if signal.is_some_and(CancelSignal::is_cancelled) {
            return Err(ArtifactFileError::Aborted);
        }
        dir_fd = openat(dir_fd.as_fd(), part, dir_flags, Mode::empty()).map_err(map_open_err)?;
    }
    let root_stat = fstat(dir_fd.as_fd()).map_err(|_| ArtifactFileError::ConfinedChanged)?;
    let root_is_dir = (root_stat.st_mode as u32 & 0o170_000) == 0o040_000;
    if !root_is_dir || root_stat.st_dev as u64 != identity.root.device || root_stat.st_ino as u64 != identity.root.inode
    {
        return Err(ArtifactFileError::ConfinedChanged);
    }
    let mut rel_dir = String::new();
    for part in parts {
        if signal.is_some_and(CancelSignal::is_cancelled) {
            return Err(ArtifactFileError::Aborted);
        }
        dir_fd = openat(dir_fd.as_fd(), part, dir_flags, Mode::empty()).map_err(map_open_err)?;
        if !rel_dir.is_empty() {
            rel_dir.push('/');
        }
        rel_dir.push_str(part);
        if let Some(cb) = hooks.after_directory_open {
            cb(&rel_dir);
        }
    }
    if signal.is_some_and(CancelSignal::is_cancelled) {
        return Err(ArtifactFileError::Aborted);
    }
    let leaf_fd = openat(dir_fd.as_fd(), leaf, file_flags, Mode::empty()).map_err(map_open_err)?;
    let before = fstat(leaf_fd.as_fd()).map_err(|_| ArtifactFileError::ConfinedChanged)?;
    let is_reg = (before.st_mode as u32 & 0o170_000) == 0o100_000;
    if !is_reg
        || before.st_nlink as u64 != 1
        || before.st_dev as u64 != identity.file.device
        || before.st_ino as u64 != identity.file.inode
    {
        return Err(ArtifactFileError::ConfinedChanged);
    }
    if before.st_size < 0 || before.st_size as usize > CONFINED_MAX_BYTES {
        return Err(ArtifactFileError::TooLarge);
    }
    let mut file = File::from(leaf_fd);
    let mut out = Vec::with_capacity(before.st_size as usize);
    let mut buf = [0u8; 64 * 1024];
    loop {
        if signal.is_some_and(CancelSignal::is_cancelled) {
            return Err(ArtifactFileError::Aborted);
        }
        let n = file.read(&mut buf).map_err(|_| ArtifactFileError::ConfinedChanged)?;
        if n == 0 {
            break;
        }
        if out.len() + n > CONFINED_MAX_BYTES {
            return Err(ArtifactFileError::TooLarge);
        }
        out.extend_from_slice(&buf[..n]);
    }
    if let Some(cb) = hooks.after_read {
        cb();
    }
    let after = fstat(file.as_fd()).map_err(|_| ArtifactFileError::ConfinedChanged)?;
    let after_is_reg = (after.st_mode as u32 & 0o170_000) == 0o100_000;
    if !after_is_reg
        || after.st_nlink as u64 != 1
        || after.st_dev as u64 != identity.file.device
        || after.st_ino as u64 != identity.file.inode
        || after.st_size != before.st_size
        || after.st_mtime != before.st_mtime
        || after.st_mtime_nsec != before.st_mtime_nsec
        || after.st_ctime != before.st_ctime
        || after.st_ctime_nsec != before.st_ctime_nsec
        || out.len() as i64 != before.st_size
    {
        return Err(ArtifactFileError::ConfinedChanged);
    }
    if signal.is_some_and(CancelSignal::is_cancelled) {
        return Err(ArtifactFileError::Aborted);
    }
    Ok(out)
}

/// `readWorkspaceArtifactFile(root, file, signal, hooks)`.
pub fn read_workspace_artifact_file(
    root: &Path,
    file: &str,
    signal: Option<&CancelSignal>,
    before_read: Option<&dyn Fn()>,
) -> Result<String, ArtifactFileError> {
    let admitted = admit_file(root, file)?;
    if signal.is_some_and(CancelSignal::is_cancelled) {
        return Err(ArtifactFileError::Aborted);
    }
    if let Some(cb) = before_read {
        cb();
    }
    let identity = ConfinedFileIdentity { root: admitted.identity.clone(), file: admitted.file.clone() };
    let bytes = match read_confined_artifact_file(&identity, &admitted.relative, signal, ConfinedReadHooks::default()) {
        Ok(b) => b,
        Err(ArtifactFileError::ConfinedChanged | ArtifactFileError::Unreadable(_)) => {
            if read_refused(&admitted.identity, &admitted.relative, &admitted.stamp) {
                return Err(ArtifactFileError::Unreadable(file.to_owned()));
            }
            return Err(ArtifactFileError::Changed(file.to_owned()));
        }
        Err(other) => return Err(other),
    };
    if signal.is_some_and(CancelSignal::is_cancelled) {
        return Err(ArtifactFileError::Aborted);
    }
    if bytes.contains(&0) {
        return Err(ArtifactFileError::NotText(file.to_owned()));
    }
    let text = String::from_utf8(bytes).map_err(|_| ArtifactFileError::NotText(file.to_owned()))?;
    if text.matches('\n').count() >= MAX_EDITOR_LINES {
        return Err(ArtifactFileError::Unreadable(format!(
            "{file} has more than 50,000 lines, more than an artifact can read."
        )));
    }
    Ok(text)
}

/// Reads a regular file safely without blocking on FIFOs/devices (`readRegularFile` /
/// `readWorkspaceArtifactPageFile`), failing with `EFBIG` semantics if larger than `max_bytes`.
pub fn read_regular_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, RegularFileError> {
    let canonical = std::fs::canonicalize(path).map_err(|_| RegularFileError::Unreadable)?;
    let fd = openat(rustix::fs::CWD, &canonical, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW, Mode::empty())
        .map_err(|_| RegularFileError::Unreadable)?;
    let st = fstat(fd.as_fd()).map_err(|_| RegularFileError::Unreadable)?;
    let is_reg = (st.st_mode as u32 & 0o170_000) == 0o100_000;
    if !is_reg {
        return Err(RegularFileError::Unreadable);
    }
    if st.st_size < 0 || st.st_size as usize > max_bytes {
        return Err(RegularFileError::TooLarge);
    }
    let mut file = File::from(fd);
    let mut out = Vec::with_capacity((st.st_size as usize).min(max_bytes));
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|_| RegularFileError::Unreadable)?;
        if n == 0 {
            break;
        }
        if out.len() + n > max_bytes {
            return Err(RegularFileError::TooLarge);
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// Error from [`read_regular_file`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RegularFileError {
    /// File exceeds `max_bytes` (`EFBIG`).
    #[error("File is too large.")]
    TooLarge,
    /// Non-regular file or I/O failure.
    #[error("File could not be read.")]
    Unreadable,
}

/// Helper for tests/callers needing a normalized `PathBuf`.
pub fn workspace_path(root: &Path) -> PathBuf {
    root.to_path_buf()
}
