//! Confined page-file wrappers, async file locks, and design-URL path encoding delegating to
//! [`crate::app_server_a::app_page_files`] and [`crate::canvas_store::resolve_core`].

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

pub use crate::app_server_a::app_page_files::{
    AbsentCheck, ConfinedTarget, O_NOFOLLOW_ANY, PageFileFs, ReadBytesFailure, ReadBytesResult, RealPageFileFs,
    RewriteConfinedOptions, RewriteHandle as SyncRewriteHandle, RewriteOpenRefusal, RewriteWrite, RewriteWriteFailure,
    TargetRefusalReason, WriteConfinedResult, check_absent as check_absent_sync,
    confined_target as confined_target_sync, read_regular_file_bytes as read_regular_file_bytes_sync,
    rewrite_confined_file as rewrite_confined_file_sync, write_confined_file as write_confined_file_sync,
};
pub use crate::canvas_store::resolve_core::{DESIGN_MAX_FILE_BYTES, DesignResolveResult, resolve_design_file};

/// Maximum bytes for a route source file (512 KiB).
pub const PAGE_SOURCE_MAX_BYTES: usize = 512 * 1024;

/// Check whether `candidate` is strictly inside `root` (or equal to `root` when `allow_root` is true).
pub fn is_path_inside(root: &Path, candidate: &Path, allow_root: bool) -> bool {
    crate::canvas_store::resolve_core::is_path_inside(root, candidate, allow_root)
}

/// Result of [`read_regular_file_bytes`].
pub type ReadFileResult = ReadBytesResult;
/// Failure reason for [`read_regular_file_bytes`].
pub type ReadFileReason = ReadBytesFailure;
/// Failure reason for [`confined_target`] / [`write_confined_file`].
pub type TargetReason = TargetRefusalReason;
/// Failure reason for [`rewrite_confined_file`].
pub type RewriteRefusalReason = RewriteOpenRefusal;
/// Outcome of [`check_absent`].
pub type AbsentStatus = AbsentCheck;

/// Resolve `path.resolve(root, rel)` lexically (matching Node `path.resolve` for POSIX paths).
pub fn resolve_lexical(root: &Path, rel: &str) -> PathBuf {
    let joined = if Path::new(rel).is_absolute() { PathBuf::from(rel) } else { root.join(rel) };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Result of [`confined_target`] / [`write_confined_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetResult {
    /// Target resolved (and written, for [`write_confined_file`]).
    Ok {
        /// Canonical target path.
        absolute: PathBuf,
        /// Newly created parent folder, if any.
        created_folder: Option<PathBuf>,
    },
    /// Refused or failed.
    Err {
        /// Failure reason.
        reason: TargetReason,
        /// Relative path of an empty file left on disk if write failed after create.
        empty: Option<String>,
    },
}

/// Outcome of [`RewriteHandle::write`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewriteWriteOutcome {
    /// Write succeeded.
    Ok,
    /// Write failed.
    Err {
        /// Failure reason.
        reason: RewriteWriteFailure,
        /// Whether file bytes may have been partially touched.
        touched: bool,
    },
}

/// Async handle for in-place confined file rewrite (`RewriteHandle`), allowing test mocks.
pub trait RewriteHandle: Send + Sync {
    /// Original file bytes read when the handle was opened.
    fn before(&self) -> &[u8];
    /// Original POSIX permission bits (`mode & 0o777`).
    fn mode(&self) -> u32;
    /// Overwrite the file in place with `bytes`.
    fn write<'a>(&'a self, bytes: &'a [u8]) -> Pin<Box<dyn Future<Output = RewriteWriteOutcome> + Send + 'a>>;
    /// Close the held file descriptor.
    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

/// Async adapter wrapping [`SyncRewriteHandle`] from [`crate::app_server_a::app_page_files`].
struct OsRewriteHandle {
    before: Vec<u8>,
    mode: u32,
    inner: Arc<Mutex<SyncRewriteHandle>>,
}

impl RewriteHandle for OsRewriteHandle {
    fn before(&self) -> &[u8] {
        &self.before
    }

    fn mode(&self) -> u32 {
        self.mode
    }

    fn write<'a>(&'a self, bytes: &'a [u8]) -> Pin<Box<dyn Future<Output = RewriteWriteOutcome> + Send + 'a>> {
        let inner = Arc::clone(&self.inner);
        let data = bytes.to_vec();
        Box::pin(async move {
            let res = tokio::task::spawn_blocking(move || {
                let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.write(&data)
            })
            .await;
            match res {
                Ok(Ok(RewriteWrite::Ok)) => RewriteWriteOutcome::Ok,
                Ok(Ok(RewriteWrite::Err { reason, touched })) => RewriteWriteOutcome::Err { reason, touched },
                Ok(Err(_)) | Err(_) => RewriteWriteOutcome::Err { reason: RewriteWriteFailure::Io, touched: false },
            }
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            drop(
                tokio::task::spawn_blocking(move || {
                    let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                    guard.close();
                })
                .await,
            );
        })
    }
}

/// Read a regular file's exact bytes and permission bits via [`crate::app_server_a::app_page_files::read_regular_file_bytes`].
pub fn read_regular_file_bytes(file: &Path, cap: usize, single_link: bool) -> ReadFileResult {
    read_regular_file_bytes_sync(file, cap, single_link)
}

/// Async version of [`read_regular_file_bytes`] running on `tokio::task::spawn_blocking`.
pub async fn read_regular_file_bytes_async(file: PathBuf, cap: usize, single_link: bool) -> ReadFileResult {
    tokio::task::spawn_blocking(move || read_regular_file_bytes_sync(&file, cap, single_link))
        .await
        .unwrap_or(ReadBytesResult::Err(ReadBytesFailure::Io))
}

/// Confined target resolution via [`crate::app_server_a::app_page_files::confined_target`].
pub fn confined_target(workspace_real: &Path, workspace_rel_path: &str, create: bool) -> TargetResult {
    match confined_target_sync(workspace_real, workspace_rel_path, create, &RealPageFileFs) {
        ConfinedTarget::Ok { absolute, created_folder } => TargetResult::Ok { absolute, created_folder },
        ConfinedTarget::Err(reason) => TargetResult::Err { reason, empty: None },
    }
}

/// Async version of [`confined_target`] running on `tokio::task::spawn_blocking`.
pub async fn confined_target_async(workspace_real: PathBuf, workspace_rel_path: String, create: bool) -> TargetResult {
    tokio::task::spawn_blocking(move || confined_target(&workspace_real, &workspace_rel_path, create))
        .await
        .unwrap_or(TargetResult::Err { reason: TargetReason::Io, empty: None })
}

/// Write a new file exclusively (`wx`) via [`crate::app_server_a::app_page_files::write_confined_file`].
pub fn write_confined_file(
    workspace_real: &Path,
    workspace_rel_path: &str,
    bytes: &[u8],
    mode: u32,
    create: bool,
) -> TargetResult {
    match write_confined_file_sync(workspace_real, workspace_rel_path, bytes, mode, create, &RealPageFileFs) {
        WriteConfinedResult::Ok { absolute, created_folder } => TargetResult::Ok { absolute, created_folder },
        WriteConfinedResult::Err { reason, empty } => TargetResult::Err { reason, empty },
    }
}

/// Async version of [`write_confined_file`] running on `tokio::task::spawn_blocking`.
pub async fn write_confined_file_async(
    workspace_real: PathBuf,
    workspace_rel_path: String,
    bytes: Vec<u8>,
    mode: u32,
    create: bool,
) -> TargetResult {
    tokio::task::spawn_blocking(move || write_confined_file(&workspace_real, &workspace_rel_path, &bytes, mode, create))
        .await
        .unwrap_or(TargetResult::Err { reason: TargetReason::Io, empty: None })
}

/// Check that nothing exists at `workspace_rel_path` via [`crate::app_server_a::app_page_files::check_absent`].
pub fn check_absent(workspace_real: &Path, workspace_rel_path: &str) -> AbsentCheck {
    check_absent_sync(workspace_real, workspace_rel_path, &RealPageFileFs)
}

/// Async version of [`check_absent`] running on `tokio::task::spawn_blocking`.
pub async fn check_absent_async(workspace_real: PathBuf, workspace_rel_path: String) -> AbsentCheck {
    tokio::task::spawn_blocking(move || check_absent(&workspace_real, &workspace_rel_path))
        .await
        .unwrap_or(AbsentCheck::Io)
}

/// Open a workspace file for in-place confined rewrite via [`crate::app_server_a::app_page_files::rewrite_confined_file`].
pub fn rewrite_confined_file(
    workspace_real: &Path,
    workspace_rel_path: &str,
    cap: usize,
) -> Result<Arc<dyn RewriteHandle>, RewriteRefusalReason> {
    let handle =
        rewrite_confined_file_sync(workspace_real, workspace_rel_path, cap, RewriteConfinedOptions::default())?;
    let before = handle.before.clone();
    let mode = handle.mode;
    Ok(Arc::new(OsRewriteHandle { before, mode, inner: Arc::new(Mutex::new(handle)) }))
}

/// Async version of [`rewrite_confined_file`] running on `tokio::task::spawn_blocking`.
pub async fn rewrite_confined_file_async(
    workspace_real: PathBuf,
    workspace_rel_path: String,
    cap: usize,
) -> Result<Arc<dyn RewriteHandle>, RewriteRefusalReason> {
    tokio::task::spawn_blocking(move || rewrite_confined_file(&workspace_real, &workspace_rel_path, cap))
        .await
        .unwrap_or(Err(RewriteRefusalReason::Io))
}

/// Async per-file lock table (matching `withFileLock` / `fileLock`).
#[derive(Clone, Default)]
pub struct AsyncFileLocks {
    locks: Arc<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
}

impl AsyncFileLocks {
    /// Create a new lock table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquire the lock for `key`.
    pub async fn acquire(&self, key: &str) -> OwnedMutexGuard<()> {
        let mutex = {
            let mut guard = self.locks.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(guard.entry(key.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))))
        };
        mutex.lock_owned().await
    }

    /// Run `task` while holding the lock for `key`.
    pub async fn with_lock<T, F, Fut>(&self, key: &str, task: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let _guard = self.acquire(key).await;
        task().await
    }
}

/// Percent-encode a relative workspace path's segments for [`resolve_design_file`].
pub fn encode_design_url_path(relative_path: &str) -> String {
    relative_path
        .split('/')
        .map(|seg| {
            let mut out = String::with_capacity(seg.len());
            for byte in seg.as_bytes() {
                if matches!(
                    *byte,
                    b'A'..=b'Z'
                        | b'a'..=b'z'
                        | b'0'..=b'9'
                        | b'-'
                        | b'_'
                        | b'.'
                        | b'!'
                        | b'~'
                        | b'*'
                        | b'\''
                        | b'('
                        | b')'
                ) {
                    out.push(*byte as char);
                } else {
                    const HEX: &[u8; 16] = b"0123456789ABCDEF";
                    out.push('%');
                    out.push(HEX[(byte >> 4) as usize] as char);
                    out.push(HEX[(byte & 0x0f) as usize] as char);
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("/")
}
