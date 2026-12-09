//! Confinement-safe managed-worktree file operations
//! (`main/services/managed-worktree-file-io.ts` and its native helper
//! `native/worktree-file-io/main.c`, exercised by `scripts/worktree-file-io.test.mjs`).
//!
//! The TS app spawned the `aiden-worktree-file-io` helper; this module is that helper, in process,
//! with the same descriptor discipline:
//!
//! - a root is opened from `/` one component at a time with
//!   `openat(dirfd, name, O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC)` and accepted only when
//!   `fstat` of the held descriptor matches the captured device and inode;
//! - every path below the root is walked the same way from the held root descriptor (missing
//!   directories are created with `mkdirat` on the held parent when the operation creates);
//! - leaves are opened with `O_NOFOLLOW` (and `O_NONBLOCK` for reads) on the held parent and
//!   verified with `fstat` on the held file descriptor (regular, single link where the helper
//!   requires it, device/inode, size and modification time unchanged across the read);
//! - all reads, writes, renames, links and unlinks go through the held parent descriptor
//!   (`openat`/`renameat`/`renameat_with(NOREPLACE)`/`linkat`/`unlinkat`), so a renamed or
//!   symlink-swapped ancestor cannot redirect an operation that already holds its descriptor.
//!
//! The helper's test checkpoints (a pipe handshake at markers `S`, `D`, `L`, `E`, `R`, `B`, `P`,
//! `W`) are the [`testing::with_checkpoints`] hook: the same markers fire at the same points, so the
//! race tests swap components exactly where the helper paused.
//!
//! Known differences from the helper, all deliberate:
//! - `provision` copies with read/write (no APFS `fclonefileat` fast path), which also never carries
//!   BSD flags or extended attributes to the copy; it computes each file's digest while copying.
//! - The `F_GETPATH` `.git`-segment re-check of an opened directory or file runs on Apple platforms
//!   only (Linux has no descriptor-path query without `/proc`); the lexical `.git` checks run
//!   everywhere.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use rustix::fs::{self as rfs, AtFlags, FileType, FlockOperation, Mode, OFlags, RenameFlags, Stat};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// The failure code (TS `ManagedWorktreeFileIoCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedWorktreeFileIoCode {
    /// Malformed request.
    InvalidInput,
    /// The source root/file is not a plain directory/file.
    UnsafeSource,
    /// The destination root/leaf is not a plain directory/file.
    UnsafeDestination,
    /// The destination exists.
    DestinationExists,
    /// The source changed since it was captured.
    SourceChanged,
    /// The byte limit would be exceeded.
    TooManyBytes,
    /// Sixteen recovery copies already exist beside the file.
    RecoveryLimit,
    /// The caller aborted the batch between files.
    Aborted,
    /// Anything else.
    IoFailed,
}

impl ManagedWorktreeFileIoCode {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::UnsafeSource => "unsafe_source",
            Self::UnsafeDestination => "unsafe_destination",
            Self::DestinationExists => "destination_exists",
            Self::SourceChanged => "source_changed",
            Self::TooManyBytes => "too_many_bytes",
            Self::RecoveryLimit => "recovery_limit",
            Self::Aborted => "aborted",
            Self::IoFailed => "io_failed",
        }
    }
}

/// A managed-worktree file operation failed.
#[derive(Debug, Error)]
#[error("Managed worktree file operation failed: {}", code.as_str())]
pub struct ManagedWorktreeFileIoError {
    /// The failure code.
    pub code: ManagedWorktreeFileIoCode,
    /// The underlying reason, when any.
    pub cause: Option<String>,
}

impl ManagedWorktreeFileIoError {
    /// A failure with no cause.
    pub fn new(code: ManagedWorktreeFileIoCode) -> Self {
        Self { code, cause: None }
    }

    /// A failure with a cause.
    pub fn with_cause(code: ManagedWorktreeFileIoCode, cause: impl ToString) -> Self {
        Self { code, cause: Some(cause.to_string()) }
    }
}

use ManagedWorktreeFileIoCode as Code;

fn fail<T>(code: Code) -> Result<T, ManagedWorktreeFileIoError> {
    Err(ManagedWorktreeFileIoError::new(code))
}

/// A captured directory identity (TS `ManagedWorktreeRootIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWorktreeRootIdentity {
    /// The canonical path.
    pub path: PathBuf,
    /// Device id as a string.
    pub device: String,
    /// Inode as a string.
    pub inode: String,
}

/// The operation a transfer performs. Only `Copy` remains (restore was removed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedWorktreeFileIoOperation {
    /// Copy a file into a destination that must not exist.
    Copy,
}

const MAX_RELATIVE_PATH: usize = 512;
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_EDITOR_BYTES: u64 = 1_500_000;
const BUFFER_BYTES: usize = 64 * 1024;
const MAX_CREATE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PRIVATE_CREATE_BYTES: usize = 128 * 1024;
const MAX_SAVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_PROVISION_PATHS: usize = 4096;
const MAX_PROVISION_SYNC_DIRS: usize = 64;
const MAX_LIST_SCANNED: usize = 8000;
const MAX_LIST_EMITTED: usize = 4000;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// Test seam for the helper's checkpoint handshake (`AIDEN_WORKTREE_FILE_IO_HANDSHAKE`).
#[doc(hidden)]
pub mod testing {
    use std::cell::RefCell;

    type Hook = Box<dyn FnMut(char)>;

    thread_local! {
        pub(super) static CHECKPOINT: RefCell<Option<Hook>> = RefCell::new(None);
    }

    struct Reset;

    impl Drop for Reset {
        fn drop(&mut self) {
            CHECKPOINT.with(|hook| hook.borrow_mut().take());
        }
    }

    /// Runs `run` with `hook` called at each helper checkpoint marker on this thread, exactly where
    /// the native helper paused for its test pipe.
    pub fn with_checkpoints<R>(hook: impl FnMut(char) + 'static, run: impl FnOnce() -> R) -> R {
        CHECKPOINT.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
        let _reset = Reset;
        run()
    }
}

fn checkpoint(marker: char) {
    let hook = testing::CHECKPOINT.with(|slot| slot.borrow_mut().take());
    if let Some(mut hook) = hook {
        hook(marker);
        testing::CHECKPOINT.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_none() {
                *slot = Some(hook);
            }
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Descriptor helpers.

const DIR_FLAGS: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
const READ_LEAF_FLAGS: OFlags = OFlags::RDONLY.union(OFlags::NONBLOCK).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
const CREATE_FLAGS: OFlags =
    OFlags::WRONLY.union(OFlags::CREATE).union(OFlags::EXCL).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

#[allow(clippy::unnecessary_cast, clippy::cast_sign_loss, reason = "st_dev is i32 on Apple and u64 on Linux")]
pub(crate) fn stat_device(stat: &Stat) -> u64 {
    stat.st_dev as u64
}

#[allow(clippy::unnecessary_cast, reason = "st_ino width differs across platforms")]
pub(crate) fn stat_inode(stat: &Stat) -> u64 {
    stat.st_ino as u64
}

#[allow(clippy::unnecessary_cast, reason = "st_mode is u16 on Apple and u32 on Linux")]
pub(crate) fn stat_mode(stat: &Stat) -> u32 {
    stat.st_mode as u32
}

#[allow(clippy::unnecessary_cast, reason = "st_nlink is u16 on Apple and u64 on Linux")]
pub(crate) fn stat_nlink(stat: &Stat) -> u64 {
    stat.st_nlink as u64
}

#[allow(clippy::unnecessary_cast, reason = "timespec field widths differ across platforms")]
pub(crate) fn stat_mtime(stat: &Stat) -> (i64, i64) {
    (stat.st_mtime as i64, stat.st_mtime_nsec as i64)
}

#[allow(clippy::unnecessary_cast, reason = "timespec field widths differ across platforms")]
pub(crate) fn stat_ctime(stat: &Stat) -> (i64, i64) {
    (stat.st_ctime as i64, stat.st_ctime_nsec as i64)
}

pub(crate) fn file_type(stat: &Stat) -> FileType {
    FileType::from_raw_mode(stat.st_mode)
}

#[allow(clippy::unnecessary_cast, clippy::cast_possible_truncation, reason = "RawMode is u16 on Apple")]
pub(crate) fn mode_bits(bits: u32) -> Mode {
    Mode::from_raw_mode(bits as rfs::RawMode)
}

fn is_dir(stat: &Stat) -> bool {
    file_type(stat) == FileType::Directory
}

fn is_regular(stat: &Stat) -> bool {
    file_type(stat) == FileType::RegularFile
}

fn exclusive_regular(stat: &Stat) -> bool {
    is_regular(stat) && stat_nlink(stat) == 1
}

fn same_source(before: &Stat, after: &Stat) -> bool {
    stat_device(before) == stat_device(after)
        && stat_inode(before) == stat_inode(after)
        && before.st_size == after.st_size
        && stat_mtime(before) == stat_mtime(after)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn same_flags(before: &Stat, after: &Stat) -> bool {
    before.st_flags == after.st_flags
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn same_flags(_before: &Stat, _after: &Stat) -> bool {
    true
}

fn same_provision_source(before: &Stat, after: &Stat) -> bool {
    same_source(before, after)
        && stat_mode(before) == stat_mode(after)
        && same_flags(before, after)
        && stat_ctime(before) == stat_ctime(after)
}

fn size_of(stat: &Stat) -> Option<u64> {
    u64::try_from(stat.st_size).ok()
}

fn name(bytes: &[u8]) -> &OsStr {
    OsStr::from_bytes(bytes)
}

/// The helper's `decimal`: a canonical unsigned decimal.
fn decimal(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn identity_numbers(identity: &ManagedWorktreeRootIdentity) -> Option<(u64, u64)> {
    Some((decimal(&identity.device)?, decimal(&identity.inode)?))
}

fn is_git_segment(part: &[u8]) -> bool {
    part.eq_ignore_ascii_case(b".git")
}

fn path_has_git_segment(value: &[u8]) -> bool {
    value.split(|byte| *byte == b'/' || *byte == b'\\').any(is_git_segment)
}

/// The helper's `valid_relative`: non-empty, at most 512 bytes, relative, no trailing slash, no
/// backslash, no empty, `.` or `..` component.
fn valid_relative(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_RELATIVE_PATH
        && !bytes.contains(&0)
        && !bytes.contains(&b'\\')
        && bytes.split(|byte| *byte == b'/').all(|part| !part.is_empty() && part != b"." && part != b"..")
}

/// The helper's `valid_editor_relative`: as [`valid_relative`] but up to 4096 bytes, components at
/// most 255 bytes, and no `.git` component of any case.
fn valid_editor_relative(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 4096
        && !bytes.contains(&0)
        && !bytes.contains(&b'\\')
        && bytes
            .split(|byte| *byte == b'/')
            .all(|part| !part.is_empty() && part.len() <= 255 && part != b"." && part != b".." && !is_git_segment(part))
}

/// TS `fixedAliasPath`: only the documented macOS system aliases are normalized.
fn fixed_alias_path(path: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        let bytes = path.as_os_str().as_bytes();
        for alias in [&b"/tmp"[..], b"/var", b"/etc"] {
            if let Some(rest) = bytes.strip_prefix(alias)
                && (rest.is_empty() || rest.starts_with(b"/"))
            {
                let mut fixed = b"/private".to_vec();
                fixed.extend_from_slice(bytes);
                return PathBuf::from(OsStr::from_bytes(&fixed));
            }
        }
    }
    path.to_path_buf()
}

/// The helper's `open_root`: walk `path` from `/` with no-follow directory opens and accept the
/// held descriptor only when it is the captured directory.
pub(crate) fn open_root(path: &Path, device: u64, inode: u64) -> Option<OwnedFd> {
    let bytes = path.as_os_str().as_bytes();
    let rest = bytes.strip_prefix(b"/")?;
    let mut fd = rfs::open("/", DIR_FLAGS, Mode::empty()).ok()?;
    if !rest.is_empty() {
        let parts: Vec<&[u8]> = rest.split(|byte| *byte == b'/').collect();
        for (index, part) in parts.iter().enumerate() {
            if part.is_empty() && index + 1 == parts.len() {
                break;
            }
            if part.is_empty() || *part == b"." || *part == b".." {
                return None;
            }
            fd = rfs::openat(&fd, name(part), DIR_FLAGS, Mode::empty()).ok()?;
        }
    }
    let stat = rfs::fstat(&fd).ok()?;
    (is_dir(&stat) && stat_device(&stat) == device && stat_inode(&stat) == inode).then_some(fd)
}

/// The helper's `parent_at`: every component is opened beneath the preceding descriptor; missing
/// directories are created with `mkdirat` on the held parent when `create` is set.
fn parent_at(root: &OwnedFd, relative: &str, create: bool) -> Result<(OwnedFd, Vec<u8>), Errno> {
    let mut current = rfs::openat(root, ".", DIR_FLAGS, Mode::empty())?;
    let mut parts: Vec<&[u8]> = relative.as_bytes().split(|byte| *byte == b'/').collect();
    let leaf = parts.pop().unwrap_or_default().to_vec();
    for part in parts {
        if create {
            match rfs::mkdirat(&current, name(part), mode_bits(0o755)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(error) => return Err(error),
            }
        }
        current = rfs::openat(&current, name(part), DIR_FLAGS, Mode::empty())?;
    }
    Ok((current, leaf))
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn resolved_has_git_segment<Fd: AsFd>(fd: Fd) -> bool {
    rfs::getpath(fd).is_ok_and(|path| path_has_git_segment(path.as_bytes()))
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn resolved_has_git_segment<Fd: AsFd>(_fd: Fd) -> bool {
    false
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn nonce() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Hashes exactly `length` bytes of `file` with positioned reads (the helper's `file_digest`).
fn file_digest(file: &File, length: u64) -> Option<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; BUFFER_BYTES];
    let mut offset = 0_u64;
    while offset < length {
        let amount = usize::try_from((length - offset).min(BUFFER_BYTES as u64)).ok()?;
        let count = file.read_at(&mut buffer[..amount], offset).ok()?;
        if count != amount {
            return None;
        }
        hasher.update(&buffer[..amount]);
        offset += amount as u64;
    }
    Some(hex(&hasher.finalize()))
}

fn write_fully(file: &mut File, bytes: &[u8]) -> bool {
    file.write_all(bytes).is_ok()
}

/// `captureManagedWorktreeRootIdentity(root)`.
pub fn capture_managed_worktree_root_identity(
    root: &Path,
) -> Result<ManagedWorktreeRootIdentity, ManagedWorktreeFileIoError> {
    let canonical = std::fs::canonicalize(root)
        .map_err(|error| ManagedWorktreeFileIoError::with_cause(Code::UnsafeSource, error))?;
    let stat =
        rfs::lstat(&canonical).map_err(|error| ManagedWorktreeFileIoError::with_cause(Code::UnsafeSource, error))?;
    if !is_dir(&stat) {
        return fail(Code::UnsafeSource);
    }
    Ok(ManagedWorktreeRootIdentity {
        path: canonical,
        device: stat_device(&stat).to_string(),
        inode: stat_inode(&stat).to_string(),
    })
}

/// A normalized worktree-relative path, or the reason it was refused. Empty, absolute, `.`/`..`,
/// empty-component and backslash paths are invalid input; a `.git` component of any case is an
/// unsafe source.
pub fn normalize_relative_path(candidate: &str) -> Result<PathBuf, ManagedWorktreeFileIoError> {
    if candidate.ends_with('/') || !valid_relative(candidate) {
        return fail(Code::InvalidInput);
    }
    if candidate.split('/').any(|part| is_git_segment(part.as_bytes())) {
        return fail(Code::UnsafeSource);
    }
    Ok(PathBuf::from(candidate))
}

/// One captured provisioned file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionedFile {
    /// The relative path.
    pub relative_path: PathBuf,
    /// Source bytes.
    pub size: u64,
    /// The installed mode.
    pub mode: u32,
    /// sha256 hex.
    pub digest: String,
    /// The source's permission bits (`mode & 0o777`), TS `sourceMode`.
    pub source_mode: u32,
}

/// Opens a source leaf beneath the held parent and returns it with its `fstat`.
fn open_source_leaf(parent: &OwnedFd, leaf: &[u8]) -> Option<(File, Stat)> {
    let fd = rfs::openat(parent, name(leaf), READ_LEAF_FLAGS, Mode::empty()).ok()?;
    let stat = rfs::fstat(&fd).ok()?;
    if !is_regular(&stat) || stat.st_size < 0 {
        return None;
    }
    Some((File::from(fd), stat))
}

/// `transferManagedWorktreeFile({ operation: "copy" })` (the helper's `copy`).
///
/// Copies one regular file from `source_root` to a destination that must not exist, hashing while
/// it writes. `mode` is the installed permission set (`None` keeps the source's `rwx` bits).
pub fn transfer_copy(
    source_root: &ManagedWorktreeRootIdentity,
    source_relative: &str,
    destination_root: &ManagedWorktreeRootIdentity,
    destination_relative: &str,
    byte_limit: u64,
    mode: Option<u32>,
) -> Result<ProvisionedFile, ManagedWorktreeFileIoError> {
    if !valid_relative(source_relative) || !valid_relative(destination_relative) {
        return fail(Code::InvalidInput);
    }
    let (Some((source_device, source_inode)), Some((target_device, target_inode))) =
        (identity_numbers(source_root), identity_numbers(destination_root))
    else {
        return fail(Code::InvalidInput);
    };
    if byte_limit > MAX_FILE_BYTES || mode.is_some_and(|mode| mode > 0o777) {
        return fail(Code::InvalidInput);
    }

    let Some(source_root_fd) = open_root(&fixed_alias_path(&source_root.path), source_device, source_inode) else {
        return fail(Code::UnsafeSource);
    };
    let Ok((source_parent, source_leaf)) = parent_at(&source_root_fd, source_relative, false) else {
        return fail(Code::UnsafeSource);
    };
    drop(source_root_fd);
    checkpoint('S');
    let source = open_source_leaf(&source_parent, &source_leaf);
    drop(source_parent);
    let Some((mut source, before)) = source else {
        return fail(Code::UnsafeSource);
    };
    let size = size_of(&before).unwrap_or_default();
    if size > byte_limit {
        return fail(Code::TooManyBytes);
    }

    let Some(target_root_fd) = open_root(&fixed_alias_path(&destination_root.path), target_device, target_inode) else {
        return fail(Code::UnsafeDestination);
    };
    let Ok((target_parent, target_leaf)) = parent_at(&target_root_fd, destination_relative, true) else {
        return fail(Code::UnsafeDestination);
    };
    drop(target_root_fd);
    checkpoint('D');

    let source_mode = stat_mode(&before) & 0o777;
    let installed_mode = mode.unwrap_or(source_mode);
    let mut target = match rfs::openat(&target_parent, name(&target_leaf), CREATE_FLAGS, mode_bits(0o600)) {
        Ok(fd) => File::from(fd),
        Err(Errno::EXIST) => return fail(Code::DestinationExists),
        Err(_) => return fail(Code::UnsafeDestination),
    };
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; BUFFER_BYTES];
    let mut copied = 0_u64;
    let mut good = true;
    while copied < size {
        let amount = usize::try_from((size - copied).min(BUFFER_BYTES as u64)).unwrap_or(BUFFER_BYTES);
        match source.read(&mut buffer[..amount]) {
            Ok(0) | Err(_) => {
                good = false;
                break;
            }
            Ok(received) => {
                hasher.update(&buffer[..received]);
                if !write_fully(&mut target, &buffer[..received]) {
                    good = false;
                    break;
                }
                copied += received as u64;
            }
        }
    }
    let digest = hex(&hasher.finalize());
    if !rfs::fstat(&source).is_ok_and(|after| same_source(&before, &after)) || copied != size {
        good = false;
    }
    if good && (rfs::fchmod(&target, mode_bits(installed_mode)).is_err() || rfs::fsync(&target).is_err()) {
        good = false;
    }
    drop(target);
    drop(source);
    if !good {
        let _unlinked = rfs::unlinkat(&target_parent, name(&target_leaf), AtFlags::empty());
        return fail(Code::SourceChanged);
    }
    if rfs::fsync(&target_parent).is_err() {
        let _unlinked = rfs::unlinkat(&target_parent, name(&target_leaf), AtFlags::empty());
        return fail(Code::IoFailed);
    }
    Ok(ProvisionedFile {
        relative_path: PathBuf::from(destination_relative),
        size: copied,
        mode: installed_mode,
        digest,
        source_mode,
    })
}

/// `provisionManagedWorktreeFilesBatch`: batch-copy `.worktreeinclude`-selected files into a
/// freshly created worktree (the helper's `provision`).
///
/// `on_provisioned` is called for every installed file, in order, before the next file starts, so
/// the caller's rollback set matches the files on disk even when a later file fails.
pub fn provision_files(
    source_root: &ManagedWorktreeRootIdentity,
    destination_root: &ManagedWorktreeRootIdentity,
    relative_paths: &[String],
    total_byte_limit: u64,
    on_provisioned: impl FnMut(&str, u64),
) -> Result<Vec<ProvisionedFile>, ManagedWorktreeFileIoError> {
    provision_files_until(
        source_root,
        destination_root,
        relative_paths,
        total_byte_limit,
        &mut || false,
        on_provisioned,
    )
}

/// [`provision_files`] with an abort check between files: everything reported to `on_provisioned`
/// is already on disk and the batch stops before the next file starts.
pub fn provision_files_until(
    source_root: &ManagedWorktreeRootIdentity,
    destination_root: &ManagedWorktreeRootIdentity,
    relative_paths: &[String],
    total_byte_limit: u64,
    is_aborted: &mut dyn FnMut() -> bool,
    mut on_provisioned: impl FnMut(&str, u64),
) -> Result<Vec<ProvisionedFile>, ManagedWorktreeFileIoError> {
    if relative_paths.is_empty() {
        return Ok(Vec::new());
    }
    if total_byte_limit > MAX_SAFE_INTEGER
        || relative_paths.iter().any(|entry| entry.is_empty() || entry.contains('\u{0}'))
    {
        return fail(Code::InvalidInput);
    }
    let (Some((source_device, source_inode)), Some((target_device, target_inode))) =
        (identity_numbers(source_root), identity_numbers(destination_root))
    else {
        return fail(Code::InvalidInput);
    };
    if total_byte_limit > MAX_FILE_BYTES {
        return fail(Code::InvalidInput);
    }
    if source_device == target_device && source_inode == target_inode {
        return fail(Code::UnsafeSource);
    }
    if relative_paths.len() > MAX_PROVISION_PATHS || !relative_paths.iter().all(|entry| valid_relative(entry)) {
        return fail(Code::InvalidInput);
    }
    let Some(source_root_fd) = open_root(&fixed_alias_path(&source_root.path), source_device, source_inode) else {
        return fail(Code::UnsafeSource);
    };
    let Some(target_root_fd) = open_root(&fixed_alias_path(&destination_root.path), target_device, target_inode) else {
        return fail(Code::UnsafeDestination);
    };

    let mut sync_dirs: Vec<OwnedFd> = Vec::new();
    let mut synced: HashSet<(u64, u64)> = HashSet::new();
    let mut provisioned = Vec::new();
    let mut total_bytes = 0_u64;
    let mut buffer = vec![0_u8; BUFFER_BYTES];
    let mut outcome: Result<(), Code> = Ok(());

    for relative in relative_paths {
        if is_aborted() {
            outcome = Err(Code::Aborted);
            break;
        }
        let Ok((source_parent, source_leaf)) = parent_at(&source_root_fd, relative, false) else {
            outcome = Err(Code::UnsafeSource);
            break;
        };
        checkpoint('S');
        let source = open_source_leaf(&source_parent, &source_leaf);
        drop(source_parent);
        let Some((mut source, before)) = source else {
            outcome = Err(Code::UnsafeSource);
            break;
        };
        let size = size_of(&before).unwrap_or_default();
        if size > total_byte_limit - total_bytes {
            outcome = Err(Code::TooManyBytes);
            break;
        }
        let Ok((target_parent, target_leaf)) = parent_at(&target_root_fd, relative, true) else {
            outcome = Err(Code::UnsafeDestination);
            break;
        };
        checkpoint('D');
        let Ok(parent_stat) = rfs::fstat(&target_parent) else {
            outcome = Err(Code::UnsafeDestination);
            break;
        };
        if !is_dir(&parent_stat) {
            outcome = Err(Code::UnsafeDestination);
            break;
        }
        match rfs::statat(&target_parent, name(&target_leaf), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => {
                outcome = Err(Code::DestinationExists);
                break;
            }
            Err(Errno::NOENT) => {}
            Err(_) => {
                outcome = Err(Code::UnsafeDestination);
                break;
            }
        }
        let mode = stat_mode(&before) & 0o777;
        let mut target = match rfs::openat(&target_parent, name(&target_leaf), CREATE_FLAGS, mode_bits(0o600)) {
            Ok(fd) => File::from(fd),
            Err(Errno::EXIST) => {
                outcome = Err(Code::DestinationExists);
                break;
            }
            Err(_) => {
                outcome = Err(Code::UnsafeDestination);
                break;
            }
        };
        let mut hasher = Sha256::new();
        let mut copied = 0_u64;
        let mut io_error = false;
        let mut source_error = false;
        while copied < size {
            let amount = usize::try_from((size - copied).min(BUFFER_BYTES as u64)).unwrap_or(BUFFER_BYTES);
            match source.read(&mut buffer[..amount]) {
                Ok(0) | Err(_) => {
                    source_error = true;
                    break;
                }
                Ok(received) => {
                    hasher.update(&buffer[..received]);
                    if !write_fully(&mut target, &buffer[..received]) {
                        io_error = true;
                        break;
                    }
                    copied += received as u64;
                }
            }
        }
        if !io_error
            && !source_error
            && (!rfs::fstat(&source).is_ok_and(|after| same_provision_source(&before, &after)) || copied != size)
        {
            source_error = true;
        }
        if !io_error
            && !source_error
            && (rfs::fchmod(&target, mode_bits(mode)).is_err() || rfs::fsync(&target).is_err())
        {
            io_error = true;
        }
        drop(target);
        drop(source);
        if io_error || source_error {
            let _unlinked = rfs::unlinkat(&target_parent, name(&target_leaf), AtFlags::empty());
            outcome = Err(if io_error { Code::IoFailed } else { Code::SourceChanged });
            break;
        }
        total_bytes += copied;
        on_provisioned(relative, copied);
        provisioned.push(ProvisionedFile {
            relative_path: PathBuf::from(relative),
            size: copied,
            mode,
            digest: hex(&hasher.finalize()),
            source_mode: mode,
        });
        // Sync each unique destination parent once, bounding the descriptors held for it.
        let key = (stat_device(&parent_stat), stat_inode(&parent_stat));
        if synced.contains(&key) {
            drop(target_parent);
        } else if sync_dirs.len() < MAX_PROVISION_SYNC_DIRS {
            synced.insert(key);
            sync_dirs.push(target_parent);
        } else if rfs::fsync(&target_parent).is_err() {
            outcome = Err(Code::IoFailed);
            break;
        }
    }
    for directory in &sync_dirs {
        if rfs::fsync(directory).is_err() && outcome.is_ok() {
            outcome = Err(Code::IoFailed);
        }
    }
    match outcome {
        Ok(()) => Ok(provisioned),
        Err(code) => fail(code),
    }
}

/// A directory entry from [`list_confined_directory`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedEntry {
    /// The file name.
    pub name: String,
    /// File or directory.
    pub directory: bool,
    /// Device id.
    pub device: String,
    /// Inode.
    pub inode: String,
}

fn skip_directory(entry: &[u8]) -> bool {
    [
        &b".git"[..],
        b".cache",
        b".build",
        b".next",
        b".turbo",
        b"build",
        b"coverage",
        b"dist",
        b"node_modules",
        b"release",
    ]
    .contains(&entry)
}

/// `listConfinedWorkspaceDirectory` without a captured directory identity.
pub fn list_confined_directory(
    root: &ManagedWorktreeRootIdentity,
    relative: &str,
) -> Result<(Vec<ConfinedEntry>, bool), ManagedWorktreeFileIoError> {
    list_confined_directory_bound(root, relative, None)
}

/// `listConfinedWorkspaceDirectory(root, relativePath, signal, identities)` (the helper's `list`):
/// enumerate only through the root-bound directory descriptor. Symlinks, hard-linked files,
/// special files, `.git` of any case and build-output directories are omitted; more than 8000
/// scanned or 4000 listed entries, an unreadable entry or a non-UTF-8 name sets `truncated`.
pub fn list_confined_directory_bound(
    root: &ManagedWorktreeRootIdentity,
    relative: &str,
    directory_identity: Option<(&str, &str)>,
) -> Result<(Vec<ConfinedEntry>, bool), ManagedWorktreeFileIoError> {
    let Some((root_device, root_inode)) = identity_numbers(root) else {
        return fail(Code::InvalidInput);
    };
    let expected_directory = match directory_identity {
        Some((device, inode)) => match (decimal(device), decimal(inode)) {
            (Some(device), Some(inode)) => Some((device, inode)),
            _ => return fail(Code::InvalidInput),
        },
        None => None,
    };
    if relative.len() > 4096 || relative.contains('\u{0}') {
        return fail(Code::InvalidInput);
    }
    if path_has_git_segment(root.path.as_os_str().as_bytes()) {
        return fail(Code::UnsafeSource);
    }
    let Some(mut current) = open_root(&root.path, root_device, root_inode) else {
        return fail(Code::UnsafeSource);
    };
    if !relative.is_empty() {
        let parts: Vec<&str> = relative.split('/').collect();
        for (index, part) in parts.iter().enumerate() {
            let trailing = index + 2 == parts.len() && parts[index + 1].is_empty();
            if part.is_empty()
                || *part == "."
                || *part == ".."
                || is_git_segment(part.as_bytes())
                || part.contains('\\')
                || trailing
            {
                return fail(Code::InvalidInput);
            }
            current = match rfs::openat(&current, *part, DIR_FLAGS, Mode::empty()) {
                Ok(next) => next,
                Err(_) => return fail(Code::UnsafeSource),
            };
        }
    }
    let Ok(stat) = rfs::fstat(&current) else {
        return fail(Code::SourceChanged);
    };
    if !is_dir(&stat) || expected_directory.is_some_and(|expected| expected != (stat_device(&stat), stat_inode(&stat)))
    {
        return fail(Code::SourceChanged);
    }
    if resolved_has_git_segment(&current) {
        return fail(Code::UnsafeSource);
    }
    checkpoint('L');
    let Ok(mut directory) = rfs::Dir::read_from(&current) else {
        return fail(Code::IoFailed);
    };
    let mut scanned = 0_usize;
    let mut entries = Vec::new();
    let mut truncated = false;
    while let Some(entry) = directory.read() {
        let Ok(entry) = entry else {
            return fail(Code::IoFailed);
        };
        let entry_name = entry.file_name().to_bytes();
        if entry_name == b"." || entry_name == b".." {
            continue;
        }
        scanned += 1;
        if scanned > MAX_LIST_SCANNED || entries.len() >= MAX_LIST_EMITTED {
            truncated = true;
            break;
        }
        if is_git_segment(entry_name) {
            continue;
        }
        let Ok(child) = rfs::statat(&current, name(entry_name), AtFlags::SYMLINK_NOFOLLOW) else {
            truncated = true;
            continue;
        };
        if !is_dir(&child) && !exclusive_regular(&child) {
            continue;
        }
        if is_dir(&child) && skip_directory(entry_name) {
            continue;
        }
        if entry_name.is_empty() || entry_name.len() > 255 {
            truncated = true;
            continue;
        }
        let Ok(text) = std::str::from_utf8(entry_name) else {
            truncated = true;
            continue;
        };
        entries.push(ConfinedEntry {
            name: text.to_owned(),
            directory: is_dir(&child),
            device: stat_device(&child).to_string(),
            inode: stat_inode(&child).to_string(),
        });
    }
    drop(directory);
    checkpoint('E');
    Ok((entries, truncated))
}

/// A read file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedRead {
    /// The bytes.
    pub content: Vec<u8>,
    /// sha256 hex.
    pub digest: String,
    /// Permission bits (`mode & 0o7777`).
    pub mode: u32,
    /// Modification time, seconds.
    pub modified_seconds: i64,
    /// Modification time, nanoseconds.
    pub modified_nanoseconds: i64,
}

fn expected_file_identity(
    device: Option<&str>,
    inode: Option<&str>,
) -> Result<Option<(u64, u64)>, ManagedWorktreeFileIoError> {
    match (device, inode) {
        (Some(device), Some(inode)) => match (decimal(device), decimal(inode)) {
            (Some(device), Some(inode)) => Ok(Some((device, inode))),
            _ => fail(Code::InvalidInput),
        },
        _ => Ok(None),
    }
}

/// Opens the editor parent and leaf: the leaf must be an exclusive regular file with the expected
/// identity, not reached through a `.git` path. Returns the held parent, leaf name, file and stat.
fn open_editor_leaf(
    root: &ManagedWorktreeRootIdentity,
    relative: &str,
    expected: Option<(u64, u64)>,
    edit: bool,
) -> Result<(OwnedFd, Vec<u8>, File, Stat), ManagedWorktreeFileIoError> {
    let Some((root_device, root_inode)) = identity_numbers(root) else {
        return fail(Code::InvalidInput);
    };
    if path_has_git_segment(root.path.as_os_str().as_bytes()) {
        return fail(Code::UnsafeSource);
    }
    let Some(root_fd) = open_root(&root.path, root_device, root_inode) else {
        return fail(Code::UnsafeSource);
    };
    let Ok((parent, leaf)) = parent_at(&root_fd, relative, false) else {
        return fail(Code::UnsafeSource);
    };
    drop(root_fd);
    checkpoint(if edit { 'E' } else { 'R' });
    let Ok(fd) = rfs::openat(&parent, name(&leaf), READ_LEAF_FLAGS, Mode::empty()) else {
        return fail(Code::SourceChanged);
    };
    let Ok(before) = rfs::fstat(&fd) else {
        return fail(Code::SourceChanged);
    };
    if !exclusive_regular(&before)
        || before.st_size < 0
        || expected.is_some_and(|expected| expected != (stat_device(&before), stat_inode(&before)))
    {
        return fail(Code::SourceChanged);
    }
    if resolved_has_git_segment(&fd) {
        return fail(Code::UnsafeSource);
    }
    if size_of(&before).unwrap_or_default() > MAX_EDITOR_BYTES {
        return fail(Code::TooManyBytes);
    }
    Ok((parent, leaf, File::from(fd), before))
}

/// Reads the whole leaf with positioned reads and re-verifies it is unchanged afterwards.
fn read_editor_content(file: &File, before: &Stat) -> Result<Vec<u8>, ManagedWorktreeFileIoError> {
    let size = usize::try_from(before.st_size).unwrap_or_default();
    let mut content = vec![0_u8; size];
    let mut total = 0_usize;
    while total < size {
        match file.read_at(&mut content[total..], total as u64) {
            Ok(0) | Err(_) => return fail(Code::SourceChanged),
            Ok(count) => total += count,
        }
    }
    checkpoint('B');
    if !rfs::fstat(file).is_ok_and(|after| exclusive_regular(&after) && same_source(before, &after)) {
        return fail(Code::SourceChanged);
    }
    Ok(content)
}

/// `readConfinedWorkspaceFile` (the helper's `read`): the file must still be the captured identity
/// (when given), a single-link regular file of at most 1.5 MB, never under `.git`.
pub fn read_confined_file(
    root: &ManagedWorktreeRootIdentity,
    relative: &str,
    expected_device: Option<&str>,
    expected_inode: Option<&str>,
) -> Result<ConfinedRead, ManagedWorktreeFileIoError> {
    if !valid_editor_relative(relative) {
        return fail(Code::InvalidInput);
    }
    let expected = expected_file_identity(expected_device, expected_inode)?;
    let (_parent, _leaf, file, before) = open_editor_leaf(root, relative, expected, false)?;
    let content = read_editor_content(&file, &before)?;
    let (modified_seconds, modified_nanoseconds) = stat_mtime(&before);
    Ok(ConfinedRead {
        digest: sha256_hex(&content),
        content,
        mode: stat_mode(&before) & 0o7777,
        modified_seconds,
        modified_nanoseconds,
    })
}

/// An edit result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedEdit {
    /// The installed device.
    pub device: String,
    /// The installed inode.
    pub inode: String,
    /// The retained original's name beside the file.
    pub recovery_name: String,
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// App-created recovery copies are retained: refuse when sixteen exist or a bounded scan of the
/// held parent cannot establish that room remains (the helper's `recovery_room`).
fn recovery_room(parent: &OwnedFd) -> bool {
    let Ok(mut directory) = rfs::Dir::read_from(parent) else {
        return false;
    };
    let mut scanned = 0_usize;
    let mut retained = 0_usize;
    while let Some(entry) = directory.read() {
        let Ok(entry) = entry else {
            return false;
        };
        let entry_name = entry.file_name().to_bytes();
        if entry_name == b"." || entry_name == b".." {
            continue;
        }
        scanned += 1;
        if scanned > MAX_LIST_SCANNED {
            return false;
        }
        if entry_name.starts_with(b".aiden-recovery-") {
            retained += 1;
            if retained >= 16 {
                return false;
            }
        }
    }
    true
}

/// `editConfinedWorkspaceFile` (the helper's `edit`): version-checked replace through the held
/// parent that retains the original as `.aiden-recovery-<hex>` (at most sixteen per directory).
pub fn edit_confined_file(
    root: &ManagedWorktreeRootIdentity,
    relative: &str,
    content: &[u8],
    expected_version: &str,
    expected_device: Option<&str>,
    expected_inode: Option<&str>,
) -> Result<ConfinedEdit, ManagedWorktreeFileIoError> {
    if content.len() as u64 > MAX_EDITOR_BYTES || !is_sha256(expected_version) || !valid_editor_relative(relative) {
        return fail(Code::InvalidInput);
    }
    let expected = expected_file_identity(expected_device, expected_inode)?;
    let (parent, leaf, source, before) = open_editor_leaf(root, relative, expected, true)?;
    let original = read_editor_content(&source, &before)?;
    let old_hash = sha256_hex(&original);
    drop(original);
    if old_hash != expected_version {
        return fail(Code::SourceChanged);
    }
    if rfs::flock(&parent, FlockOperation::LockExclusive).is_err() || !recovery_room(&parent) {
        return fail(Code::RecoveryLimit);
    }
    let new_hash = sha256_hex(content);
    let suffix = nonce();
    let temporary = format!(".aiden-{suffix}.tmp");
    let recovery = format!(".aiden-recovery-{suffix}");
    let unlink_temporary = || {
        let _unlinked = rfs::unlinkat(&parent, temporary.as_str(), AtFlags::empty());
    };
    let flags = OFlags::RDWR.union(OFlags::CREATE).union(OFlags::EXCL).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
    let mut target = match rfs::openat(&parent, temporary.as_str(), flags, mode_bits(0o600)) {
        Ok(fd) => File::from(fd),
        Err(_) => return fail(Code::IoFailed),
    };
    let mut good = write_fully(&mut target, content);
    if good && (rfs::fchmod(&target, mode_bits(stat_mode(&before) & 0o7777)).is_err() || rfs::fsync(&target).is_err()) {
        good = false;
    }
    if good {
        checkpoint('D');
    }
    if good && resolved_has_git_segment(&source) {
        good = false;
    }
    if good {
        let source_unchanged =
            rfs::fstat(&source).is_ok_and(|after| exclusive_regular(&after) && same_source(&before, &after));
        let leaf_unchanged = rfs::statat(&parent, name(&leaf), AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|current| exclusive_regular(&current) && same_source(&before, &current));
        good = source_unchanged && leaf_unchanged;
    }
    if !good {
        drop(target);
        unlink_temporary();
        return fail(Code::SourceChanged);
    }
    if rfs::renameat_with(&parent, name(&leaf), &parent, recovery.as_str(), RenameFlags::NOREPLACE).is_err() {
        drop(target);
        unlink_temporary();
        return fail(Code::DestinationExists);
    }
    let restore_leaf = || {
        let _linked = rfs::linkat(&parent, recovery.as_str(), &parent, name(&leaf), AtFlags::empty());
    };
    let displaced_ok = rfs::openat(&parent, recovery.as_str(), READ_LEAF_FLAGS, Mode::empty())
        .ok()
        .map(File::from)
        .is_some_and(|moved| {
            let check = |moved: &File| {
                rfs::fstat(moved)
                    .is_ok_and(|displaced| exclusive_regular(&displaced) && same_source(&before, &displaced))
            };
            check(&moved)
                && file_digest(&moved, size_of(&before).unwrap_or_default()).as_deref() == Some(old_hash.as_str())
                && check(&moved)
        });
    if !displaced_ok {
        restore_leaf();
        drop(target);
        unlink_temporary();
        return fail(Code::SourceChanged);
    }
    if rfs::linkat(&parent, temporary.as_str(), &parent, name(&leaf), AtFlags::empty()).is_err() {
        restore_leaf();
        drop(target);
        unlink_temporary();
        return fail(Code::DestinationExists);
    }
    let saved_ok = rfs::fstat(&target).is_ok_and(|saved| {
        is_regular(&saved)
            && stat_nlink(&saved) == 2
            && size_of(&saved) == Some(content.len() as u64)
            && file_digest(&target, content.len() as u64).as_deref() == Some(new_hash.as_str())
            && rfs::statat(&parent, name(&leaf), AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|installed| {
                stat_device(&saved) == stat_device(&installed) && stat_inode(&saved) == stat_inode(&installed)
            })
    }) && rfs::fsync(&parent).is_ok();
    let saved = if saved_ok && rfs::unlinkat(&parent, temporary.as_str(), AtFlags::empty()).is_ok() {
        rfs::fstat(&target).ok().filter(exclusive_regular)
    } else {
        None
    };
    let Some(saved) = saved else {
        return fail(Code::IoFailed);
    };
    Ok(ConfinedEdit {
        device: stat_device(&saved).to_string(),
        inode: stat_inode(&saved).to_string(),
        recovery_name: recovery,
    })
}

/// Writes exactly `content` into a fresh descriptor, then `fsync`s and `fstat`s it.
fn write_and_sync(mut file: File, content: &[u8]) -> Option<Stat> {
    if !write_fully(&mut file, content) || rfs::fsync(&file).is_err() {
        return None;
    }
    rfs::fstat(&file).ok().filter(is_regular)
}

fn open_creating_parent(
    root: &ManagedWorktreeRootIdentity,
    relative: &str,
) -> Result<(OwnedFd, Vec<u8>), ManagedWorktreeFileIoError> {
    let Some((device, inode)) = identity_numbers(root) else {
        return fail(Code::InvalidInput);
    };
    if !valid_relative(relative) {
        return fail(Code::InvalidInput);
    }
    let Some(root_fd) = open_root(&root.path, device, inode) else {
        return fail(Code::UnsafeDestination);
    };
    match parent_at(&root_fd, relative, true) {
        Ok(parent) => Ok(parent),
        Err(_) => fail(Code::UnsafeDestination),
    }
}

/// `saveConfinedWorkspaceFile` (the helper's `save`): create or replace a regular file beneath
/// `root`. The bytes go to a fresh `O_EXCL` temporary in the held parent, which then replaces the
/// leaf with `renameat` on that same descriptor, so an existing leaf is replaced as a directory
/// entry (a hard link elsewhere keeps its contents) and a non-regular leaf is refused.
pub fn save_confined_file(
    root: &ManagedWorktreeRootIdentity,
    relative: &str,
    content: &[u8],
) -> Result<(String, String), ManagedWorktreeFileIoError> {
    if content.len() > MAX_SAVE_BYTES {
        return fail(Code::InvalidInput);
    }
    let (parent, leaf) = open_creating_parent(root, relative)?;
    checkpoint('P');
    match rfs::statat(&parent, name(&leaf), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(existing) if !is_regular(&existing) => return fail(Code::UnsafeDestination),
        Ok(_) | Err(Errno::NOENT) => {}
        Err(_) => return fail(Code::UnsafeDestination),
    }
    let temporary = format!(".aiden-save-{}.tmp", nonce());
    let Ok(fd) = rfs::openat(&parent, temporary.as_str(), CREATE_FLAGS, mode_bits(0o644)) else {
        return fail(Code::IoFailed);
    };
    let mut written = write_and_sync(File::from(fd), content);
    if written.is_some() {
        checkpoint('W');
    }
    let Some(metadata) = written.take() else {
        let _unlinked = rfs::unlinkat(&parent, temporary.as_str(), AtFlags::empty());
        return fail(Code::IoFailed);
    };
    // A directory or link that appeared at the leaf meanwhile is refused. One that appears after
    // this check is harmless: renameat replaces a link itself and cannot replace a directory.
    let leaf_unsafe =
        rfs::statat(&parent, name(&leaf), AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|existing| !is_regular(&existing));
    if leaf_unsafe || rfs::renameat(&parent, temporary.as_str(), &parent, name(&leaf)).is_err() {
        let _unlinked = rfs::unlinkat(&parent, temporary.as_str(), AtFlags::empty());
        return fail(Code::UnsafeDestination);
    }
    let _synced = rfs::fsync(&parent);
    Ok((stat_device(&metadata).to_string(), stat_inode(&metadata).to_string()))
}

fn create_exclusive(
    root: &ManagedWorktreeRootIdentity,
    relative: &str,
    content: &[u8],
    mode: u32,
) -> Result<(String, String), ManagedWorktreeFileIoError> {
    let (parent, leaf) = open_creating_parent(root, relative)?;
    let fd = match rfs::openat(&parent, name(&leaf), CREATE_FLAGS, mode_bits(mode)) {
        Ok(fd) => fd,
        Err(Errno::EXIST) => return fail(Code::DestinationExists),
        Err(_) => return fail(Code::UnsafeDestination),
    };
    let Some(metadata) = write_and_sync(File::from(fd), content) else {
        // Remove only the file this call created, through the held parent.
        let _unlinked = rfs::unlinkat(&parent, name(&leaf), AtFlags::empty());
        return fail(Code::IoFailed);
    };
    Ok((stat_device(&metadata).to_string(), stat_inode(&metadata).to_string()))
}

/// `createConfinedWorkspaceFile` (the helper's `create`): create a new file (never replace),
/// walking every component with descriptor-relative no-follow opens.
pub fn create_confined_file(
    root: &ManagedWorktreeRootIdentity,
    relative: &str,
    content: &[u8],
) -> Result<(String, String), ManagedWorktreeFileIoError> {
    if content.len() > MAX_CREATE_BYTES {
        return fail(Code::InvalidInput);
    }
    create_exclusive(root, relative, content, 0o644)
}

/// `createPrivateConfinedWorkspaceFile` (the helper's `create-private`): exclusive, mode `0600`.
pub fn create_private_confined_file(
    root: &ManagedWorktreeRootIdentity,
    relative: &str,
    content: &[u8],
) -> Result<(), ManagedWorktreeFileIoError> {
    if content.len() > MAX_PRIVATE_CREATE_BYTES {
        return fail(Code::InvalidInput);
    }
    create_exclusive(root, relative, content, 0o600).map(|_| ())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            Self { dir: tempfile::TempDir::new().expect("tempdir") }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn mkdir(&self, name: &str) -> PathBuf {
            let path = self.path(name);
            std::fs::create_dir_all(&path).expect("mkdir");
            path
        }

        fn write(&self, name: &str, bytes: &str) {
            let path = self.path(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("mkdir");
            }
            std::fs::write(path, bytes).expect("write");
        }
    }

    fn identity(path: &Path) -> ManagedWorktreeRootIdentity {
        capture_managed_worktree_root_identity(path).expect("identity")
    }

    fn unix_identity(path: &Path) -> (String, String) {
        let metadata = std::fs::symlink_metadata(path).expect("metadata");
        (metadata.dev().to_string(), metadata.ino().to_string())
    }

    #[test]
    fn copy_captures_size_mode_strips_setuid_and_hashes_the_bytes() {
        let f = Fixture::new();
        f.mkdir("source");
        f.mkdir("destination");
        f.write("source/run.sh", "#!/bin/sh\necho ok\n");
        std::fs::set_permissions(f.path("source/run.sh"), std::fs::Permissions::from_mode(0o4755)).expect("mode");
        let copied = transfer_copy(
            &identity(&f.path("source")),
            "run.sh",
            &identity(&f.path("destination")),
            "copied.sh",
            4096,
            None,
        )
        .expect("copy");
        assert_eq!(copied.size, 18);
        assert_eq!(copied.mode, 0o755);
        assert_eq!(copied.source_mode, 0o755);
        assert_eq!(std::fs::read_to_string(f.path("destination/copied.sh")).unwrap(), "#!/bin/sh\necho ok\n");
        assert_eq!(copied.digest, sha256_hex(b"#!/bin/sh\necho ok\n"));
    }

    #[test]
    fn copy_refuses_an_existing_destination_a_symlink_a_mode_above_0777_and_a_self_provision() {
        let f = Fixture::new();
        f.mkdir("source");
        f.mkdir("destination");
        f.write("source/a.txt", "aaa");
        f.write("destination/a.txt", "existing");
        let source = identity(&f.path("source"));
        let destination = identity(&f.path("destination"));
        let error = transfer_copy(&source, "a.txt", &destination, "a.txt", 4096, None).expect_err("exists");
        assert_eq!(error.code, ManagedWorktreeFileIoCode::DestinationExists);
        assert_eq!(std::fs::read_to_string(f.path("destination/a.txt")).unwrap(), "existing");

        symlink(f.path("source/a.txt"), f.path("source/link.txt")).expect("symlink");
        let error = transfer_copy(&source, "link.txt", &destination, "link.txt", 4096, None).expect_err("symlink");
        assert_eq!(error.code, ManagedWorktreeFileIoCode::UnsafeSource);

        let error = transfer_copy(&source, "a.txt", &destination, "b.txt", 4096, Some(0o4755)).expect_err("mode");
        assert_eq!(error.code, ManagedWorktreeFileIoCode::InvalidInput);
        let error =
            transfer_copy(&source, "a.txt", &destination, "b.txt", MAX_FILE_BYTES + 1, None).expect_err("limit");
        assert_eq!(error.code, ManagedWorktreeFileIoCode::InvalidInput);

        let provision_error =
            provision_files(&source, &source, &["a.txt".to_owned()], 4096, |_, _| {}).expect_err("self");
        assert_eq!(provision_error.code, ManagedWorktreeFileIoCode::UnsafeSource);
    }

    #[test]
    fn a_path_escape_and_a_git_segment_are_refused() {
        let f = Fixture::new();
        f.mkdir("source");
        f.mkdir("destination");
        f.write("source/a.txt", "aa");
        let source = identity(&f.path("source"));
        let destination = identity(&f.path("destination"));
        for bad in ["../a.txt", "/etc/passwd", "a\\b", ".git", ".GIT/config", "", "a/./b", "a//b", "a/"] {
            let error = transfer_copy(&source, bad, &destination, "out.txt", 4096, None).expect_err(bad);
            assert!(
                matches!(error.code, ManagedWorktreeFileIoCode::InvalidInput | ManagedWorktreeFileIoCode::UnsafeSource),
                "{bad}: {:?}",
                error.code
            );
        }
        for bad in ["a/./b", "a//b", "a/", "./a", ".git/config"] {
            assert!(normalize_relative_path(bad).is_err(), "{bad}");
        }
        assert_eq!(normalize_relative_path("a/b").unwrap(), PathBuf::from("a/b"));
    }

    #[test]
    fn a_root_identity_with_malformed_numbers_is_invalid_input() {
        let f = Fixture::new();
        f.mkdir("source");
        f.write("source/a.txt", "aa");
        let mut root = identity(&f.path("source"));
        for device in ["+1", " 1", "18446744073709551616", ""] {
            root.device = device.to_owned();
            let error = read_confined_file(&root, "a.txt", None, None).expect_err(device);
            assert_eq!(error.code, ManagedWorktreeFileIoCode::InvalidInput, "{device}");
        }
    }

    #[test]
    fn listing_omits_build_output_directories_and_hard_linked_files() {
        let f = Fixture::new();
        f.mkdir("source/node_modules");
        f.mkdir("source/dist");
        f.mkdir("source/src");
        f.write("source/file.txt", "x");
        f.write("outside", "x");
        std::fs::hard_link(f.path("outside"), f.path("source/hard.txt")).expect("link");
        let (entries, truncated) = list_confined_directory(&identity(&f.path("source")), "").expect("list");
        assert!(!truncated);
        let mut names: Vec<_> = entries.iter().map(|entry| entry.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["file.txt", "src"]);
    }

    #[test]
    fn read_binds_identity_and_edit_retains_the_original_as_recovery() {
        let f = Fixture::new();
        f.mkdir("source");
        f.write("source/file.txt", "before\n");
        let root = identity(&f.path("source"));
        let (device, inode) = unix_identity(&f.path("source/file.txt"));
        let read = read_confined_file(&root, "file.txt", Some(&device), Some(&inode)).expect("read");
        assert_eq!(read.content, b"before\n");
        assert_eq!(read.digest, sha256_hex(b"before\n"));

        let edit =
            edit_confined_file(&root, "file.txt", b"after\n", &read.digest, Some(&device), Some(&inode)).expect("edit");
        assert_eq!(std::fs::read_to_string(f.path("source/file.txt")).unwrap(), "after\n");
        assert_eq!(std::fs::read_to_string(f.path("source").join(&edit.recovery_name)).unwrap(), "before\n");
        assert_eq!(unix_identity(&f.path("source/file.txt")), (edit.device.clone(), edit.inode.clone()));
        assert!(!std::fs::read_dir(f.path("source")).unwrap().flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.ends_with(".tmp")
        }));

        let stale = edit_confined_file(&root, "file.txt", b"bad\n", &"0".repeat(64), None, None).expect_err("stale");
        assert_eq!(stale.code, ManagedWorktreeFileIoCode::SourceChanged);
        assert_eq!(std::fs::read_to_string(f.path("source/file.txt")).unwrap(), "after\n");
    }

    #[test]
    fn read_refuses_a_file_larger_than_the_editor_limit() {
        let f = Fixture::new();
        f.mkdir("source");
        f.write("source/big.txt", &"x".repeat(1_500_001));
        let error = read_confined_file(&identity(&f.path("source")), "big.txt", None, None).expect_err("big");
        assert_eq!(error.code, ManagedWorktreeFileIoCode::TooManyBytes);
    }

    #[test]
    fn create_and_save_create_missing_parents_and_create_never_replaces() {
        let f = Fixture::new();
        f.mkdir("root");
        let root = identity(&f.path("root"));
        let (device, inode) = create_confined_file(&root, "a/b/new.txt", b"one").expect("create");
        assert_eq!(unix_identity(&f.path("root/a/b/new.txt")), (device, inode));
        let error = create_confined_file(&root, "a/b/new.txt", b"two").expect_err("exists");
        assert_eq!(error.code, ManagedWorktreeFileIoCode::DestinationExists);
        assert_eq!(std::fs::read_to_string(f.path("root/a/b/new.txt")).unwrap(), "one");
        std::fs::create_dir(f.path("root/a/dir")).expect("dir");
        let error = save_confined_file(&root, "a/dir", b"x").expect_err("dir leaf");
        assert_eq!(error.code, ManagedWorktreeFileIoCode::UnsafeDestination);
    }
}
