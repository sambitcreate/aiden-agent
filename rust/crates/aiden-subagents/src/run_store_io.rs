//! Descriptor-bound private run-store storage (`subagent-run-store-io.ts` + native helper).
//!
//! Uses safe `rustix::fs` calls anchored to a held directory file descriptor (`OwnedFd`),
//! enforcing `0o700` directory mode, `0o600` regular-file mode, `O_NOFOLLOW | O_NONBLOCK`,
//! single-hardlink (`nlink == 1`) invariants, 8 MiB ceiling, and platform generation CAS tokens
//! (9 hex fields on macOS, 7 hex fields on Linux) with zero `unsafe` code.

use std::future::Future;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, Stat, fchmod, fstat, fsync, linkat, mkdirat, openat, renameat, statat,
    unlinkat,
};
use uuid::Uuid;

/// Maximum persisted run-store byte size (8 MiB).
pub const MAX_SUBAGENT_RUN_STORE_BYTES: usize = 8 * 1024 * 1024;
/// Canonical run-store filename inside the private directory.
pub const SUBAGENT_RUN_STORE_FILE_NAME: &str = "runs.json";

/// Machine-readable storage failure category (`SubagentRunStoreStorageError.failure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentRunStoreFailure {
    DestinationChanged,
    InvalidMode,
    Oversized,
    InvalidGeneration,
    Closed,
    Io(String),
}

impl std::fmt::Display for SubagentRunStoreFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DestinationChanged => {
                write!(f, "Subagent run-store storage changed and was preserved.")
            }
            Self::InvalidMode => write!(f, "Subagent run-store file has invalid permissions."),
            Self::Oversized => {
                write!(f, "Subagent run-store contains oversized evidence and was preserved.")
            }
            Self::InvalidGeneration => write!(f, "Invalid subagent run-store generation token."),
            Self::Closed => write!(f, "Subagent run-store storage is closed."),
            Self::Io(msg) => write!(f, "{msg}"),
        }
    }
}

/// Typed error returned by `SubagentRunStoreStorage`.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct SubagentRunStoreStorageError {
    pub failure: SubagentRunStoreFailure,
    pub message: String,
}

impl SubagentRunStoreStorageError {
    pub fn new(failure: SubagentRunStoreFailure) -> Self {
        let message = failure.to_string();
        Self { failure, message }
    }

    pub fn with_message(failure: SubagentRunStoreFailure, message: impl Into<String>) -> Self {
        Self { failure, message: message.into() }
    }

    pub fn io(err: impl std::fmt::Display) -> Self {
        let msg = err.to_string();
        Self { failure: SubagentRunStoreFailure::Io(msg.clone()), message: msg }
    }
}

/// Result of `SubagentRunStoreStorage::stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentRunStoreStatResult {
    Missing,
    Data { generation: String },
    Oversized { generation: String },
}

impl SubagentRunStoreStatResult {
    pub fn generation(&self) -> &str {
        match self {
            Self::Missing => "missing",
            Self::Data { generation } | Self::Oversized { generation } => generation,
        }
    }
}

/// Result of `SubagentRunStoreStorage::read`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentRunStoreReadResult {
    Missing,
    Data { contents: Vec<u8>, generation: String },
    Oversized { generation: String },
}

impl SubagentRunStoreReadResult {
    pub fn generation(&self) -> &str {
        match self {
            Self::Missing => "missing",
            Self::Data { generation, .. } | Self::Oversized { generation } => generation,
        }
    }
}

/// Validates a native generation token (`isSubagentRunStoreGeneration`):
/// `"missing"`, or exactly 7 (Linux) or 9 (macOS) lowercase hex fields separated by `-`.
pub fn is_subagent_run_store_generation(value: &str) -> bool {
    if value == "missing" {
        return true;
    }
    let parts: Vec<&str> = value.split('-').collect();
    if parts.len() != 7 && parts.len() != 9 {
        return false;
    }
    parts.iter().all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// Boxed async future alias for storage operations.
pub type BoxStorageFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, SubagentRunStoreStorageError>> + Send + 'a>>;

/// Abstract durable storage interface (`SubagentRunStoreStorage`).
pub trait SubagentRunStoreStorage: Send + Sync {
    /// Removes crash-left staging files owned by the run store. Returns `true` if any cleanup
    /// work ran (or staging files were found).
    fn cleanup(&self) -> BoxStorageFuture<'_, bool>;

    /// Optional lightweight generation stat without reading file bytes. Returns `None` when the
    /// storage implementation does not support `stat` (matches TS optional `stat?()`).
    fn stat(&self) -> Option<BoxStorageFuture<'_, SubagentRunStoreStatResult>> {
        None
    }

    /// Reads the durable run store bytes and generation.
    fn read(&self) -> BoxStorageFuture<'_, SubagentRunStoreReadResult>;

    /// Atomically replaces the durable store if its current generation equals `expected`.
    fn write<'a>(&'a self, expected: &'a str, contents: &'a str) -> BoxStorageFuture<'a, String>;

    /// Flushes directory metadata to durable storage.
    fn sync_directory(&self) -> BoxStorageFuture<'_, ()>;

    /// Releases any held descriptor or handle.
    fn close(&self) -> BoxStorageFuture<'_, ()>;
}

pub type PathResultFn = dyn Fn(&Path) -> Result<(), String> + Send + Sync;
pub type PathResultHook = Arc<PathResultFn>;
pub type NameHook = Arc<dyn Fn(&str) + Send + Sync>;

/// Optional lifecycle hooks for testing barriers and race windows. Production callers use
/// `NativeRunStoreHooks::default()` (all `None`), which ignores all external pause controls.
#[derive(Default, Clone)]
pub struct NativeRunStoreHooks {
    pub sync_file: Option<PathResultHook>,
    pub sync_directory: Option<PathResultHook>,
    pub after_read: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    pub after_read_stat: Option<Arc<dyn Fn() + Send + Sync>>,
    pub after_install: Option<Arc<dyn Fn() + Send + Sync>>,
    pub before_displaced_capture: Option<NameHook>,
    pub before_cleanup_capture: Option<NameHook>,
}

struct OpenDirState {
    dir_fd: Option<OwnedFd>,
    closed: bool,
    pending_cleanup_sync: bool,
}

/// Held-descriptor POSIX storage for a single private run-store directory.
pub struct NativeSubagentRunStoreStorage {
    directory: PathBuf,
    state: Mutex<OpenDirState>,
    hooks: NativeRunStoreHooks,
}

impl NativeSubagentRunStoreStorage {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self::with_hooks(directory, NativeRunStoreHooks::default())
    }

    pub fn with_hooks(directory: impl Into<PathBuf>, hooks: NativeRunStoreHooks) -> Self {
        Self {
            directory: directory.into(),
            state: Mutex::new(OpenDirState { dir_fd: None, closed: false, pending_cleanup_sync: false }),
            hooks,
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    fn ensure_dir_fd<'a>(&self, guard: &'a mut OpenDirState) -> Result<&'a OwnedFd, SubagentRunStoreStorageError> {
        if guard.closed {
            return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::Closed));
        }
        if guard.dir_fd.is_none() {
            let fd = open_or_create_private_dir(&self.directory)?;
            guard.dir_fd = Some(fd);
        }
        guard.dir_fd.as_ref().ok_or_else(|| SubagentRunStoreStorageError::new(SubagentRunStoreFailure::Closed))
    }

    fn stat_sync(&self) -> Result<SubagentRunStoreStatResult, SubagentRunStoreStorageError> {
        let mut guard = self.state.lock().map_err(|_| SubagentRunStoreStorageError::io("storage mutex poisoned"))?;
        let dir_fd = self.ensure_dir_fd(&mut guard)?;
        stat_target(dir_fd)
    }

    fn read_sync(&self) -> Result<SubagentRunStoreReadResult, SubagentRunStoreStorageError> {
        let mut guard = self.state.lock().map_err(|_| SubagentRunStoreStorageError::io("storage mutex poisoned"))?;
        let dir_fd = self.ensure_dir_fd(&mut guard)?;
        let (res, permissive) = read_target(dir_fd, self.hooks.after_read_stat.as_deref())?;
        // Native helper `read_store`: a permissive (non-0600) store is never chmodded in place;
        // its exact bytes are installed as a fresh 0600 inode (CAS on the read generation), so a
        // descriptor someone else retained keeps its own mode.
        let res = match res {
            SubagentRunStoreReadResult::Data { contents, generation } if permissive => {
                let installed = write_target(dir_fd, &self.directory, &generation, &contents, &self.hooks)?;
                SubagentRunStoreReadResult::Data { contents, generation: installed }
            }
            other => other,
        };
        if let Some(ref hook) = self.hooks.after_read {
            hook().map_err(SubagentRunStoreStorageError::io)?;
        }
        Ok(res)
    }

    fn write_sync(&self, expected: &str, contents: &str) -> Result<String, SubagentRunStoreStorageError> {
        if !is_subagent_run_store_generation(expected) {
            return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::InvalidGeneration));
        }
        if contents.len() > MAX_SUBAGENT_RUN_STORE_BYTES {
            return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::Oversized));
        }
        let mut guard = self.state.lock().map_err(|_| SubagentRunStoreStorageError::io("storage mutex poisoned"))?;
        let dir_fd = self.ensure_dir_fd(&mut guard)?;
        write_target(dir_fd, &self.directory, expected, contents.as_bytes(), &self.hooks)
    }

    fn cleanup_sync(&self) -> Result<bool, SubagentRunStoreStorageError> {
        let mut guard = self.state.lock().map_err(|_| SubagentRunStoreStorageError::io("storage mutex poisoned"))?;
        let had_pending = guard.pending_cleanup_sync;
        let dir_fd = self.ensure_dir_fd(&mut guard)?;
        if had_pending {
            sync_dir_fd(dir_fd, &self.directory, self.hooks.sync_directory.as_deref())?;
            guard.pending_cleanup_sync = false;
        }
        let dir_fd = self.ensure_dir_fd(&mut guard)?;
        let cleaned = cleanup_staging(dir_fd, self.hooks.before_cleanup_capture.as_deref())?;
        if cleaned {
            guard.pending_cleanup_sync = true;
            let dir_fd = self.ensure_dir_fd(&mut guard)?;
            sync_dir_fd(dir_fd, &self.directory, self.hooks.sync_directory.as_deref())?;
            guard.pending_cleanup_sync = false;
        }
        Ok(cleaned || had_pending)
    }

    fn sync_directory_sync(&self) -> Result<(), SubagentRunStoreStorageError> {
        let mut guard = self.state.lock().map_err(|_| SubagentRunStoreStorageError::io("storage mutex poisoned"))?;
        let dir_fd = self.ensure_dir_fd(&mut guard)?;
        sync_dir_fd(dir_fd, &self.directory, self.hooks.sync_directory.as_deref())
    }

    fn close_sync(&self) -> Result<(), SubagentRunStoreStorageError> {
        let mut guard = self.state.lock().map_err(|_| SubagentRunStoreStorageError::io("storage mutex poisoned"))?;
        guard.dir_fd = None;
        guard.closed = true;
        Ok(())
    }
}

impl SubagentRunStoreStorage for NativeSubagentRunStoreStorage {
    fn cleanup(&self) -> BoxStorageFuture<'_, bool> {
        Box::pin(async move { self.cleanup_sync() })
    }

    fn stat(&self) -> Option<BoxStorageFuture<'_, SubagentRunStoreStatResult>> {
        Some(Box::pin(async move { self.stat_sync() }))
    }

    fn read(&self) -> BoxStorageFuture<'_, SubagentRunStoreReadResult> {
        Box::pin(async move { self.read_sync() })
    }

    fn write<'a>(&'a self, expected: &'a str, contents: &'a str) -> BoxStorageFuture<'a, String> {
        Box::pin(async move { self.write_sync(expected, contents) })
    }

    fn sync_directory(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async move { self.sync_directory_sync() })
    }

    fn close(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async move { self.close_sync() })
    }
}

fn format_generation(st: &Stat) -> String {
    #[cfg(target_os = "macos")]
    {
        format!(
            "{:x}-{:x}-{:x}-{:x}-{:x}-{:x}-{:x}-{:x}-{:x}",
            st.st_dev as u64,
            { st.st_ino },
            st.st_size as u64,
            st.st_mtime as u64,
            st.st_mtime_nsec as u64,
            st.st_ctime as u64,
            st.st_ctime_nsec as u64,
            st.st_birthtime as u64,
            st.st_birthtime_nsec as u64,
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        format!(
            "{:x}-{:x}-{:x}-{:x}-{:x}-{:x}-{:x}",
            st.st_dev as u64,
            st.st_ino as u64,
            st.st_size as u64,
            st.st_mtime as u64,
            st.st_mtime_nsec as u64,
            st.st_ctime as u64,
            st.st_ctime_nsec as u64,
        )
    }
}

fn same_inode_and_stat(a: &Stat, b: &Stat) -> bool {
    a.st_dev == b.st_dev
        && a.st_ino == b.st_ino
        && a.st_size == b.st_size
        && a.st_mtime == b.st_mtime
        && a.st_mtime_nsec == b.st_mtime_nsec
        && a.st_ctime == b.st_ctime
        && a.st_ctime_nsec == b.st_ctime_nsec
}

fn open_or_create_private_dir(directory: &Path) -> Result<OwnedFd, SubagentRunStoreStorageError> {
    if !directory.is_absolute() {
        return Err(SubagentRunStoreStorageError::io("Subagent run-store requires an absolute directory."));
    }
    if let Some(parent) = directory.parent() {
        std::fs::create_dir_all(parent).map_err(SubagentRunStoreStorageError::io)?;
    }
    let parent_dir = directory.parent().ok_or_else(|| SubagentRunStoreStorageError::io("missing parent directory"))?;
    let leaf = directory.file_name().ok_or_else(|| SubagentRunStoreStorageError::io("missing leaf directory name"))?;
    let parent_fd =
        openat(rustix::fs::CWD, parent_dir, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
            .map_err(SubagentRunStoreStorageError::io)?;
    let mode_700 = Mode::from_raw_mode(0o700);
    match mkdirat(&parent_fd, leaf, mode_700) {
        Ok(()) => {}
        Err(rustix::io::Errno::EXIST) => {}
        Err(err) => return Err(SubagentRunStoreStorageError::io(err)),
    }
    let dir_fd = openat(
        &parent_fd,
        leaf,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| {
        if err == rustix::io::Errno::LOOP || err == rustix::io::Errno::NOTDIR {
            SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged)
        } else {
            SubagentRunStoreStorageError::io(err)
        }
    })?;
    let st = fstat(&dir_fd).map_err(SubagentRunStoreStorageError::io)?;
    if FileType::from_raw_mode(st.st_mode) != FileType::Directory {
        return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
    }
    if (st.st_mode as u32 & 0o777) != 0o700 {
        fchmod(&dir_fd, mode_700).map_err(SubagentRunStoreStorageError::io)?;
    }
    Ok(dir_fd)
}

fn stat_target(dir_fd: &OwnedFd) -> Result<SubagentRunStoreStatResult, SubagentRunStoreStorageError> {
    let st = match statat(dir_fd, SUBAGENT_RUN_STORE_FILE_NAME, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(rustix::io::Errno::NOENT) => return Ok(SubagentRunStoreStatResult::Missing),
        Err(err) => return Err(SubagentRunStoreStorageError::io(err)),
    };
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile || st.st_nlink != 1 {
        return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
    }
    if (st.st_mode as u32 & 0o777) != 0o600 {
        return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::InvalidMode));
    }
    let generation = format_generation(&st);
    if st.st_size as usize > MAX_SUBAGENT_RUN_STORE_BYTES {
        return Ok(SubagentRunStoreStatResult::Oversized { generation });
    }
    Ok(SubagentRunStoreStatResult::Data { generation })
}

fn read_target(
    dir_fd: &OwnedFd,
    after_read_stat: Option<&(dyn Fn() + Send + Sync)>,
) -> Result<(SubagentRunStoreReadResult, bool), SubagentRunStoreStorageError> {
    let fd = match openat(
        dir_fd,
        SUBAGENT_RUN_STORE_FILE_NAME,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok((SubagentRunStoreReadResult::Missing, false)),
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NXIO) => {
            return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
        }
        Err(err) => return Err(SubagentRunStoreStorageError::io(err)),
    };
    let st_before = fstat(&fd).map_err(SubagentRunStoreStorageError::io)?;
    if FileType::from_raw_mode(st_before.st_mode) != FileType::RegularFile || st_before.st_nlink != 1 {
        return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
    }
    if let Some(hook) = after_read_stat {
        hook();
    }
    let st_after = fstat(&fd).map_err(SubagentRunStoreStorageError::io)?;
    if FileType::from_raw_mode(st_after.st_mode) != FileType::RegularFile || st_after.st_nlink != 1 {
        return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
    }
    let st = st_after;
    let permissive = (st.st_mode as u32 & 0o7777) != 0o600;
    let generation = format_generation(&st);
    if st.st_size as usize > MAX_SUBAGENT_RUN_STORE_BYTES {
        return Ok((SubagentRunStoreReadResult::Oversized { generation }, false));
    }
    let mut file = std::fs::File::from(fd);
    let mut buf = Vec::with_capacity((st.st_size as usize).min(MAX_SUBAGENT_RUN_STORE_BYTES + 1));
    let mut limited = (&mut file).take((MAX_SUBAGENT_RUN_STORE_BYTES + 1) as u64);
    limited.read_to_end(&mut buf).map_err(SubagentRunStoreStorageError::io)?;
    if buf.len() > MAX_SUBAGENT_RUN_STORE_BYTES {
        return Ok((SubagentRunStoreReadResult::Oversized { generation }, false));
    }
    let st_end = fstat(&file).map_err(SubagentRunStoreStorageError::io)?;
    if !same_inode_and_stat(&st, &st_end) || st_end.st_nlink != 1 {
        return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
    }
    Ok((SubagentRunStoreReadResult::Data { contents: buf, generation }, permissive))
}

fn sync_dir_fd(
    dir_fd: &OwnedFd,
    directory: &Path,
    hook: Option<&PathResultFn>,
) -> Result<(), SubagentRunStoreStorageError> {
    if let Some(cb) = hook {
        cb(directory).map_err(SubagentRunStoreStorageError::io)?;
    }
    fsync(dir_fd).map_err(SubagentRunStoreStorageError::io)
}

fn write_target(
    dir_fd: &OwnedFd,
    directory: &Path,
    expected: &str,
    contents: &[u8],
    hooks: &NativeRunStoreHooks,
) -> Result<String, SubagentRunStoreStorageError> {
    // 1. Validate current destination against expected generation before staging.
    let current_stat = match statat(dir_fd, SUBAGENT_RUN_STORE_FILE_NAME, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => {
            if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile || st.st_nlink != 1 {
                return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
            }
            Some(st)
        }
        Err(rustix::io::Errno::NOENT) => None,
        Err(err) => return Err(SubagentRunStoreStorageError::io(err)),
    };
    match (&current_stat, expected) {
        (None, "missing") => {}
        (Some(st), exp) if format_generation(st) == exp => {}
        _ => {
            return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
        }
    }

    // 2. Stage new file exclusively with mode 0600.
    let staged_name = format!(".{SUBAGENT_RUN_STORE_FILE_NAME}.{}.tmp", Uuid::new_v4());
    let tmp_fd = openat(
        dir_fd,
        &staged_name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map_err(SubagentRunStoreStorageError::io)?;

    let write_and_sync = || -> Result<Stat, SubagentRunStoreStorageError> {
        let mut file = std::fs::File::from(tmp_fd);
        file.write_all(contents).map_err(SubagentRunStoreStorageError::io)?;
        if let Some(ref cb) = hooks.sync_file {
            cb(&directory.join(&staged_name)).map_err(SubagentRunStoreStorageError::io)?;
        }
        fsync(&file).map_err(SubagentRunStoreStorageError::io)?;
        let st = fstat(&file).map_err(SubagentRunStoreStorageError::io)?;
        Ok(st)
    };

    let staged_stat = match write_and_sync() {
        Ok(st) => st,
        Err(err) => {
            unlinkat(dir_fd, &staged_name, AtFlags::empty()).ok();
            return Err(err);
        }
    };

    // 3. Install atomically with CAS protection.
    if expected == "missing" {
        if let Err(err) = linkat(dir_fd, &staged_name, dir_fd, SUBAGENT_RUN_STORE_FILE_NAME, AtFlags::empty()) {
            unlinkat(dir_fd, &staged_name, AtFlags::empty()).ok();
            if err == rustix::io::Errno::EXIST {
                return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
            }
            return Err(SubagentRunStoreStorageError::io(err));
        }
        unlinkat(dir_fd, &staged_name, AtFlags::empty()).ok();
    } else {
        // Re-check destination generation right before atomic replace/swap.
        let pre_install = statat(dir_fd, SUBAGENT_RUN_STORE_FILE_NAME, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| {
            unlinkat(dir_fd, &staged_name, AtFlags::empty()).ok();
            SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged)
        })?;
        if FileType::from_raw_mode(pre_install.st_mode) != FileType::RegularFile
            || pre_install.st_nlink != 1
            || format_generation(&pre_install) != expected
        {
            unlinkat(dir_fd, &staged_name, AtFlags::empty()).ok();
            return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
        }

        #[cfg(target_os = "macos")]
        {
            use rustix::fs::{RenameFlags, renameat_with};
            if let Err(err) =
                renameat_with(dir_fd, &staged_name, dir_fd, SUBAGENT_RUN_STORE_FILE_NAME, RenameFlags::EXCHANGE)
            {
                unlinkat(dir_fd, &staged_name, AtFlags::empty()).ok();
                return Err(SubagentRunStoreStorageError::io(err));
            }
            // Now `staged_name` holds the displaced old target! Verify its identity across the
            // capture boundary before unlinking so a raced replacement survives untouched.
            if let Some(ref hook) = hooks.before_displaced_capture {
                hook(&staged_name);
            }
            let displaced_fd = openat(
                dir_fd,
                &staged_name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            );
            match displaced_fd {
                Ok(dfd) => {
                    let dst = fstat(&dfd).map_err(SubagentRunStoreStorageError::io)?;
                    if dst.st_dev == pre_install.st_dev && dst.st_ino == pre_install.st_ino {
                        let capture_name = format!(".{SUBAGENT_RUN_STORE_FILE_NAME}.{}.cleanup", Uuid::new_v4());
                        if renameat(dir_fd, &staged_name, dir_fd, &capture_name).is_ok() {
                            let post_cap = statat(dir_fd, &capture_name, AtFlags::SYMLINK_NOFOLLOW).ok();
                            if post_cap
                                .is_some_and(|s| s.st_dev == pre_install.st_dev && s.st_ino == pre_install.st_ino)
                            {
                                unlinkat(dir_fd, &capture_name, AtFlags::empty()).ok();
                            } else {
                                // Raced replacement was moved into capture_name; move it back.
                                renameat(dir_fd, &capture_name, dir_fd, &staged_name).ok();
                                return Err(SubagentRunStoreStorageError::new(
                                    SubagentRunStoreFailure::DestinationChanged,
                                ));
                            }
                        } else {
                            return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
                        }
                    } else {
                        return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
                    }
                }
                Err(_) => {
                    return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Err(err) = renameat(dir_fd, &staged_name, dir_fd, SUBAGENT_RUN_STORE_FILE_NAME) {
                let _ = unlinkat(dir_fd, &staged_name, AtFlags::empty());
                return Err(SubagentRunStoreStorageError::io(err));
            }
        }
    }

    // 4. Snapshot installed inode + ctime immediately after install, then run optional
    //    post-install race barrier and verify nothing changed (including ctime!).
    let installed = statat(dir_fd, SUBAGENT_RUN_STORE_FILE_NAME, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|_| SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged))?;
    if FileType::from_raw_mode(installed.st_mode) != FileType::RegularFile
        || installed.st_nlink != 1
        || installed.st_dev != staged_stat.st_dev
        || installed.st_ino != staged_stat.st_ino
        || installed.st_size != staged_stat.st_size
    {
        return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
    }
    if let Some(ref hook) = hooks.after_install {
        hook();
    }
    let post = statat(dir_fd, SUBAGENT_RUN_STORE_FILE_NAME, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|_| SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged))?;
    if FileType::from_raw_mode(post.st_mode) != FileType::RegularFile
        || post.st_nlink != 1
        || !same_inode_and_stat(&installed, &post)
    {
        return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
    }

    sync_dir_fd(dir_fd, directory, hooks.sync_directory.as_deref())?;
    Ok(format_generation(&post))
}

fn is_owned_staging_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(".runs.json.") else {
        return false;
    };
    let uuid_part = if let Some(u) = rest.strip_suffix(".tmp") {
        u
    } else if let Some(u) = rest.strip_suffix(".cleanup") {
        u
    } else {
        return false;
    };
    Uuid::parse_str(uuid_part).is_ok()
}

fn cleanup_staging(
    dir_fd: &OwnedFd,
    before_cleanup_capture: Option<&(dyn Fn(&str) + Send + Sync)>,
) -> Result<bool, SubagentRunStoreStorageError> {
    let dup_fd = openat(dir_fd, ".", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
        .map_err(SubagentRunStoreStorageError::io)?;
    let dir = Dir::read_from(&dup_fd).map_err(SubagentRunStoreStorageError::io)?;
    let mut candidates = Vec::new();
    for entry_res in dir {
        let entry = entry_res.map_err(SubagentRunStoreStorageError::io)?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if is_owned_staging_name(name) {
            candidates.push(name.to_owned());
        }
    }
    let mut touched = false;
    for name in candidates {
        let st = match statat(dir_fd, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(s) => s,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(err) => return Err(SubagentRunStoreStorageError::io(err)),
        };
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            // Skip symlinks and FIFOs without blocking; report `touched = true` when owned
            // temp entries were inspected (matching TS native helper returning `ok 1`).
            touched = true;
            continue;
        }
        if st.st_nlink != 1 {
            continue;
        }
        if let Some(hook) = before_cleanup_capture {
            hook(&name);
        }
        let capture_name = format!(".{SUBAGENT_RUN_STORE_FILE_NAME}.{}.cleanup", Uuid::new_v4());
        if name.ends_with(".tmp") {
            let opened = openat(
                dir_fd,
                &name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            );
            match opened {
                Ok(fd) => {
                    let cur = fstat(&fd).map_err(SubagentRunStoreStorageError::io)?;
                    if cur.st_dev != st.st_dev || cur.st_ino != st.st_ino || cur.st_nlink != 1 {
                        return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
                    }
                }
                Err(_) => {
                    return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
                }
            }
            renameat(dir_fd, &name, dir_fd, &capture_name)
                .map_err(|_| SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged))?;
            let after_cap = statat(dir_fd, &capture_name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|_| SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged))?;
            if after_cap.st_dev != st.st_dev || after_cap.st_ino != st.st_ino {
                renameat(dir_fd, &capture_name, dir_fd, &name).ok();
                return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
            }
            unlinkat(dir_fd, &capture_name, AtFlags::empty()).map_err(SubagentRunStoreStorageError::io)?;
            touched = true;
        } else {
            let after_stat = statat(dir_fd, &name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|_| SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged))?;
            if after_stat.st_dev != st.st_dev || after_stat.st_ino != st.st_ino {
                return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
            }
            unlinkat(dir_fd, &name, AtFlags::empty()).map_err(SubagentRunStoreStorageError::io)?;
            touched = true;
        }
    }
    Ok(touched)
}
