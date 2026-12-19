//! port-of: main/services/aiden-remote-files.test.ts
//! source: main/services/workspace-files.ts
//!
//! Bounded, workspace-confined file operations for Remote Files: the breadth-first index, one
//! lazy directory page, a bounded UTF-8 read, and the version-checked install that stages a
//! temporary in the held parent, displaces the original to a recovery name and hard-links the
//! draft in place. Every path resolves against the persisted workspace root and every identity
//! is re-verified at the moment of use, so a replaced folder, symlink or ancestor fails closed.

use std::collections::{HashMap, VecDeque};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

use aiden_worktrees::file_io::{
    ManagedWorktreeRootIdentity, capture_managed_worktree_root_identity, list_confined_directory_bound,
};

use crate::error::HostError;

/// `MAX_INDEX_ENTRIES`.
pub const MAX_INDEX_ENTRIES: usize = 4_000;
/// `MAX_INDEX_DEPTH`.
pub const MAX_INDEX_DEPTH: usize = 20;
/// `MAX_EDITOR_BYTES`.
pub const MAX_EDITOR_BYTES: u64 = 1_500_000;
/// `MAX_EDITOR_LINES`.
pub const MAX_EDITOR_LINES: usize = 50_000;
/// `WORKSPACE_METADATA_CONCURRENCY`: metadata reads allowed at once, across every listing.
pub const METADATA_CONCURRENCY: usize = 4;

static METADATA_ACTIVE: AtomicUsize = AtomicUsize::new(0);
static METADATA_LOCK: LazyLock<(Mutex<usize>, Condvar)> = LazyLock::new(|| (Mutex::new(0), Condvar::new()));

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A slot in the process-wide metadata budget (`mapWorkspaceMetadata`'s four-operation limit).
pub struct MetadataSlot;

impl MetadataSlot {
    /// Waits for one of four slots.
    pub fn acquire() -> Self {
        let (counter, ready) = &*METADATA_LOCK;
        let mut active = lock(counter);
        while *active >= METADATA_CONCURRENCY {
            active = ready.wait(active).unwrap_or_else(PoisonError::into_inner);
        }
        *active += 1;
        METADATA_ACTIVE.store(*active, Ordering::SeqCst);
        Self
    }

    /// Metadata calls currently in flight (diagnostics and tests).
    pub fn active() -> usize {
        METADATA_ACTIVE.load(Ordering::SeqCst)
    }
}

impl Drop for MetadataSlot {
    fn drop(&mut self) {
        let (counter, ready) = &*METADATA_LOCK;
        let mut active = lock(counter);
        *active = active.saturating_sub(1);
        METADATA_ACTIVE.store(*active, Ordering::SeqCst);
        ready.notify_one();
    }
}

/// `MAX_WAITING_BATCHES`: listings that may queue for the metadata budget.
pub const MAX_WAITING_BATCHES: usize = 64;

/// How often a queued listing looks at its own cancellation.
const CANCELLATION_POLL: Duration = Duration::from_millis(10);

#[derive(Default)]
struct BatchAdmission {
    active: bool,
    waiting: VecDeque<u64>,
    next_ticket: u64,
}

/// First come, first served admission to the metadata reads: one batch of at most four at a time.
#[derive(Default)]
pub struct MetadataBudget {
    admission: Mutex<BatchAdmission>,
    changed: Condvar,
}

/// The budget every listing of this process shares.
static SHARED_BUDGET: LazyLock<MetadataBudget> = LazyLock::new(MetadataBudget::default);

/// Whether an operation's authority is gone (`signal.aborted`).
pub type Cancelled<'a> = &'a (dyn Fn() -> bool + Sync);

fn check_cancelled(is_cancelled: Option<Cancelled<'_>>) -> Result<(), WorkspaceFileError> {
    if is_cancelled.is_some_and(|is_cancelled| is_cancelled()) {
        return Err(WorkspaceFileError::new(WorkspaceFileErrorCode::IoError, "The workspace operation was cancelled."));
    }
    Ok(())
}

/// The one running batch; dropping it lets the next queued batch start.
struct BatchGuard<'a>(&'a MetadataBudget);

impl Drop for BatchGuard<'_> {
    fn drop(&mut self) {
        lock(&self.0.admission).active = false;
        self.0.changed.notify_all();
    }
}

impl MetadataBudget {
    /// `acquireBatch(signal)`. A queued batch whose operation is cancelled leaves the queue without
    /// waiting for the file system.
    fn acquire(&self, is_cancelled: Option<Cancelled<'_>>) -> Result<BatchGuard<'_>, WorkspaceFileError> {
        check_cancelled(is_cancelled)?;
        let mut state = lock(&self.admission);
        if !state.active && state.waiting.is_empty() {
            state.active = true;
            return Ok(BatchGuard(self));
        }
        if state.waiting.len() >= MAX_WAITING_BATCHES {
            return Err(WorkspaceFileError::new(
                WorkspaceFileErrorCode::IoError,
                "Too many workspace metadata requests. Try again in a moment.",
            ));
        }
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.waiting.push_back(ticket);
        loop {
            if let Err(cancelled) = check_cancelled(is_cancelled) {
                state.waiting.retain(|waiting| *waiting != ticket);
                self.changed.notify_all();
                return Err(cancelled);
            }
            if !state.active && state.waiting.front() == Some(&ticket) {
                state.waiting.pop_front();
                state.active = true;
                return Ok(BatchGuard(self));
            }
            state = self.changed.wait_timeout(state, CANCELLATION_POLL).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// `mapWorkspaceMetadata(items, inspect, signal)`: ordered batches of at most four. Work a batch
    /// started always settles before the budget is released.
    ///
    /// # Errors
    /// The first failed inspection, a cancelled operation, or a full queue.
    pub fn map<T: Sync, R: Send>(
        &self,
        items: &[T],
        inspect: &(dyn Fn(&T) -> Result<R, WorkspaceFileError> + Sync),
        is_cancelled: Option<Cancelled<'_>>,
    ) -> Result<Vec<R>, WorkspaceFileError> {
        let mut results = Vec::with_capacity(items.len());
        for batch in items.chunks(METADATA_CONCURRENCY) {
            let _batch = self.acquire(is_cancelled)?;
            let settled: Vec<Result<R, WorkspaceFileError>> = if let [only] = batch {
                vec![inspect(only)]
            } else {
                std::thread::scope(|scope| {
                    let workers: Vec<_> = batch.iter().map(|item| scope.spawn(|| inspect(item))).collect();
                    workers
                        .into_iter()
                        .map(|worker| {
                            worker.join().unwrap_or_else(|_| {
                                Err(WorkspaceFileError::new(
                                    WorkspaceFileErrorCode::IoError,
                                    "The workspace's files could not be checked.",
                                ))
                            })
                        })
                        .collect()
                })
            };
            check_cancelled(is_cancelled)?;
            for result in settled {
                results.push(result?);
            }
        }
        Ok(results)
    }
}

/// `WorkspaceFileKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceFileKind {
    /// A regular file.
    File,
    /// A directory.
    Directory,
    /// A symbolic link.
    Symlink,
}

impl WorkspaceFileKind {
    /// The wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
            Self::Symlink => "symlink",
        }
    }
}

/// One entry of a workspace index (`WorkspaceFileEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceFileEntry {
    /// POSIX path from the workspace root.
    pub path: String,
    /// The file name.
    pub name: String,
    /// The parent's POSIX path (`""` at the root).
    pub parent_path: String,
    /// Depth from the root.
    pub depth: usize,
    /// File, directory or symlink.
    pub kind: WorkspaceFileKind,
    /// Whether this entry is a symbolic link.
    pub symbolic: bool,
    /// Size in bytes for files.
    pub size: Option<u64>,
    /// Modification time, epoch milliseconds.
    pub modified_at: Option<f64>,
    /// Identity from the confined directory helper.
    pub filesystem_device: Option<String>,
    /// Identity from the confined directory helper.
    pub filesystem_inode: Option<String>,
}

/// `WorkspaceFileIndex`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkspaceFileIndex {
    /// The entries, sorted like the Files panel.
    pub entries: Vec<WorkspaceFileEntry>,
    /// Whether the scan stopped at a bound.
    pub truncated: bool,
    /// Directories a listing skipped (`.git`, build output).
    pub skipped_directories: usize,
}

/// `WorkspaceFileDocument`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceFileDocument {
    /// POSIX path from the root.
    pub path: String,
    /// UTF-8 contents.
    pub content: String,
    /// Byte size.
    pub size: u64,
    /// Modification time, epoch milliseconds.
    pub modified_at: f64,
    /// sha256 hex of the bytes.
    pub version: String,
    /// A recovery warning after a save.
    pub warning: Option<String>,
}

/// `WorkspaceFileErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceFileErrorCode {
    /// The file changed since it was read.
    ChangedOnDisk,
    /// The folder, file or ancestor changed identity.
    IdentityChanged,
    /// A Git or agent-config path may not be written.
    TargetDenied,
    /// Anything else.
    IoError,
}

/// `WorkspaceFileError`.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct WorkspaceFileError {
    /// The code the Remote surface maps.
    pub code: WorkspaceFileErrorCode,
    /// Person-facing message.
    pub message: String,
}

impl WorkspaceFileError {
    fn new(code: WorkspaceFileErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

fn io_error(context: &str, error: impl std::fmt::Display) -> WorkspaceFileError {
    WorkspaceFileError::new(WorkspaceFileErrorCode::IoError, format!("{context}: {error}"))
}

/// `decodeWorkspaceFileText`.
pub fn decode_workspace_file_text(buffer: &[u8], supplied_path: &str) -> Result<String, WorkspaceFileError> {
    decode_text(buffer, supplied_path)
}

fn decode_text(buffer: &[u8], supplied_path: &str) -> Result<String, WorkspaceFileError> {
    if buffer.iter().take(8_192).any(|byte| *byte == 0) {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IoError,
            format!("{supplied_path} is binary and cannot be edited as text."),
        ));
    }
    let too_many_lines = || {
        WorkspaceFileError::new(
            WorkspaceFileErrorCode::IoError,
            format!("{supplied_path} has too many lines to edit safely in Aiden."),
        )
    };
    match std::str::from_utf8(buffer) {
        Ok(content) => {
            if content.split('\n').take(MAX_EDITOR_LINES + 1).count() > MAX_EDITOR_LINES {
                return Err(too_many_lines());
            }
            Ok(content.to_owned())
        }
        Err(_) => {
            let lossy = String::from_utf8_lossy(buffer);
            if lossy.split('\n').take(MAX_EDITOR_LINES + 1).count() > MAX_EDITOR_LINES {
                return Err(too_many_lines());
            }
            Err(WorkspaceFileError::new(
                WorkspaceFileErrorCode::IoError,
                format!("{supplied_path} is not valid UTF-8 text."),
            ))
        }
    }
}

fn is_default_ignorable(c: char) -> bool {
    matches!(u32::from(c),
        0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F | 0x200B..=0x200F
        | 0x202A..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFF8)
}

/// `foldWorkspaceSegment`: the case- and normalization-insensitive comparison a Mac may match.
pub fn fold_workspace_segment(segment: &str) -> String {
    segment.chars().filter(|character| !is_default_ignorable(*character)).collect::<String>().to_lowercase()
}

/// `hasWorkspaceGitSegment`: any `.git` segment of any case.
pub fn has_workspace_git_segment(candidate: &str) -> bool {
    candidate.split(['/', '\\']).any(|segment| !segment.is_empty() && fold_workspace_segment(segment) == ".git")
}

/// `assertRelativePath`.
fn assert_relative_path(value: &str) -> Result<PathBuf, WorkspaceFileError> {
    if value.is_empty() || value.contains('\u{0}') || Path::new(value).is_absolute() {
        return Err(WorkspaceFileError::new(WorkspaceFileErrorCode::IoError, "Choose a file inside the workspace."));
    }
    let normalized = lexical_normalize(Path::new(value));
    if normalized.components().next().is_some_and(|component| component.as_os_str() == "..") {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IoError,
            format!("Path \"{value}\" is outside the workspace folder."),
        ));
    }
    Ok(normalized)
}

/// `path.normalize`.
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => match out.components().next_back() {
                Some(std::path::Component::Normal(_)) => {
                    out.pop();
                }
                Some(std::path::Component::RootDir) => {}
                // `path.normalize` keeps a leading `..`, which is what marks the path as outside.
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn to_portable_path(path: &Path) -> String {
    path.components().map(|component| component.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

fn assert_in_root(root: &Path, candidate: &Path, supplied_path: &str) -> Result<(), WorkspaceFileError> {
    if !crate::handles::is_path_inside(&root.to_string_lossy(), &candidate.to_string_lossy()) {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IoError,
            format!("Path \"{supplied_path}\" resolves outside the workspace folder."),
        ));
    }
    Ok(())
}

fn assert_no_git_segment(candidates: &[&str]) -> Result<(), WorkspaceFileError> {
    if candidates.iter().any(|candidate| has_workspace_git_segment(candidate)) {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::TargetDenied,
            "Git metadata paths cannot be accessed as workspace files.",
        ));
    }
    Ok(())
}

fn canonical_root(root: &Path) -> Result<PathBuf, WorkspaceFileError> {
    let real = std::fs::canonicalize(root).map_err(|error| io_error("The workspace folder is unavailable", error))?;
    let metadata = std::fs::metadata(&real).map_err(|error| io_error("The workspace folder is unavailable", error))?;
    if !metadata.is_dir() {
        return Err(WorkspaceFileError::new(WorkspaceFileErrorCode::IoError, "The workspace folder is unavailable."));
    }
    Ok(real)
}

/// A resolved existing file.
pub struct ResolvedPath {
    /// Canonical root.
    pub root: PathBuf,
    /// Canonical target.
    pub full_path: PathBuf,
    /// POSIX path relative to the root.
    pub relative_path: String,
}

/// `resolveExistingPath`.
pub fn resolve_existing_path(root: &Path, supplied_path: &str) -> Result<ResolvedPath, WorkspaceFileError> {
    let real_root = canonical_root(root)?;
    let relative = assert_relative_path(supplied_path)?;
    let portable = to_portable_path(&relative);
    assert_no_git_segment(&[supplied_path, &portable])?;
    let lexical = real_root.join(&relative);
    assert_in_root(&real_root, &lexical, supplied_path)?;
    let full = std::fs::canonicalize(&lexical)
        .map_err(|error| io_error(&format!("Path \"{supplied_path}\" cannot be read"), error))?;
    assert_in_root(&real_root, &full, supplied_path)?;
    let relative_full = full.strip_prefix(&real_root).unwrap_or(&full);
    assert_no_git_segment(&[&to_portable_path(relative_full), &full.to_string_lossy()])?;
    Ok(ResolvedPath { root: real_root, full_path: full, relative_path: portable })
}

/// One `readdir` entry (`withFileTypes`).
#[derive(Debug, Clone)]
struct DirectoryChild {
    name: String,
    is_file: bool,
    is_directory: bool,
    is_symlink: bool,
}

fn read_directory(path: &Path) -> Result<Vec<DirectoryChild>, WorkspaceFileError> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(path).map_err(|error| io_error("The folder cannot be listed", error))? {
        let entry = entry.map_err(|error| io_error("The folder cannot be listed", error))?;
        let file_type = entry.file_type().map_err(|error| io_error("The folder cannot be listed", error))?;
        out.push(DirectoryChild {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_file: file_type.is_file(),
            is_directory: file_type.is_dir(),
            is_symlink: file_type.is_symlink(),
        });
    }
    Ok(out)
}

fn modified_millis(metadata: &Metadata) -> Option<f64> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs_f64() * 1_000.0)
}

/// `localeCompare(..., { numeric: true })`: compare digit runs by value.
fn numeric_compare(left: &str, right: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let left_chars: Vec<char> = left.chars().collect();
    let right_chars: Vec<char> = right.chars().collect();
    let mut left_index = 0;
    let mut right_index = 0;
    while left_index < left_chars.len() && right_index < right_chars.len() {
        let left_char = left_chars[left_index];
        let right_char = right_chars[right_index];
        if left_char.is_ascii_digit() && right_char.is_ascii_digit() {
            let left_start = left_index;
            while left_index < left_chars.len() && left_chars[left_index].is_ascii_digit() {
                left_index += 1;
            }
            let right_start = right_index;
            while right_index < right_chars.len() && right_chars[right_index].is_ascii_digit() {
                right_index += 1;
            }
            let left_number: String = left_chars[left_start..left_index].iter().collect();
            let right_number: String = right_chars[right_start..right_index].iter().collect();
            let left_trimmed = left_number.trim_start_matches('0');
            let right_trimmed = right_number.trim_start_matches('0');
            let ordering = left_trimmed
                .len()
                .cmp(&right_trimmed.len())
                .then_with(|| left_trimmed.cmp(right_trimmed))
                .then_with(|| left_number.len().cmp(&right_number.len()));
            if ordering != Ordering::Equal {
                return ordering;
            }
            continue;
        }
        let ordering = left_char.to_lowercase().to_string().cmp(&right_char.to_lowercase().to_string());
        if ordering != Ordering::Equal {
            return ordering;
        }
        left_index += 1;
        right_index += 1;
    }
    (left_chars.len() - left_index).cmp(&(right_chars.len() - right_index))
}

/// `sortWorkspaceEntries`: directories before files per segment, numeric-aware names.
fn sort_workspace_entries(entries: &mut [WorkspaceFileEntry]) {
    let by_path: HashMap<String, WorkspaceFileKind> =
        entries.iter().map(|entry| (entry.path.clone(), entry.kind)).collect();
    entries.sort_by(|left, right| {
        let left_parts: Vec<&str> = left.path.split('/').collect();
        let right_parts: Vec<&str> = right.path.split('/').collect();
        let shared = left_parts.len().min(right_parts.len());
        for index in 0..shared {
            if left_parts[index] == right_parts[index] {
                continue;
            }
            let left_node = by_path.get(&left_parts[..=index].join("/"));
            let right_node = by_path.get(&right_parts[..=index].join("/"));
            let left_directory = left_node == Some(&WorkspaceFileKind::Directory);
            let right_directory = right_node == Some(&WorkspaceFileKind::Directory);
            if left_directory != right_directory {
                return if left_directory { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater };
            }
            return numeric_compare(left_parts[index], right_parts[index]);
        }
        left_parts.len().cmp(&right_parts.len())
    });
}

/// `SKIP_DIRECTORIES`.
fn skip_directory(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".cache" | ".build" | ".next" | ".turbo" | "build" | "coverage" | "dist" | "node_modules" | "release"
    )
}

/// `listWorkspaceFiles(root)`: a bounded breadth-first index, never following directory links.
pub fn list_workspace_files(root: &Path) -> Result<WorkspaceFileIndex, WorkspaceFileError> {
    list_workspace_files_with(root, &WorkspaceFileIndexOptions::default())
}

/// What a listing runs with.
#[derive(Default, Clone, Copy)]
pub struct WorkspaceFileIndexOptions<'a> {
    /// The operation's signal: a cancelled listing stops after the reads it started.
    pub is_cancelled: Option<Cancelled<'a>>,
    /// Replaces the metadata read of a regular file.
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    pub stat: Option<&'a (dyn Fn(&Path) -> std::io::Result<Metadata> + Sync)>,
}

/// `listWorkspaceFiles(root, signal)`.
pub fn list_workspace_files_with(
    root: &Path,
    options: &WorkspaceFileIndexOptions<'_>,
) -> Result<WorkspaceFileIndex, WorkspaceFileError> {
    let stat = |path: &Path| match options.stat {
        Some(stat) => stat(path),
        None => std::fs::metadata(path),
    };
    check_cancelled(options.is_cancelled)?;
    let real_root = canonical_root(root)?;
    let mut entries: Vec<WorkspaceFileEntry> = Vec::new();
    let mut truncated = false;
    let mut skipped_directories = 0_usize;
    let mut directories: Vec<(PathBuf, usize)> = vec![(PathBuf::new(), 0)];
    let mut directory_index = 0;
    while directory_index < directories.len() {
        let (relative_directory, depth) = directories[directory_index].clone();
        directory_index += 1;
        if depth > MAX_INDEX_DEPTH {
            truncated = true;
            break;
        }
        let directory_path = real_root.join(&relative_directory);
        let mut children = read_directory(&directory_path)?;
        children.sort_by(|left, right| {
            let left_directory = usize::from(!left.is_directory);
            let right_directory = usize::from(!right.is_directory);
            left_directory.cmp(&right_directory).then_with(|| numeric_compare(&left.name, &right.name))
        });
        let mut child_index = 0;
        while child_index < children.len() {
            if entries.len() >= MAX_INDEX_ENTRIES {
                truncated = true;
                break;
            }
            let room = METADATA_CONCURRENCY.min(MAX_INDEX_ENTRIES - entries.len());
            let batch: Vec<DirectoryChild> = children[child_index..(child_index + room).min(children.len())].to_vec();
            child_index += batch.len();
            let inspect = |child: &DirectoryChild| -> Result<Option<WorkspaceFileEntry>, WorkspaceFileError> {
                let child = child.clone();
                let relative = relative_directory.join(&child.name);
                let portable = to_portable_path(&relative);
                let parent_path = to_portable_path(&relative_directory);
                let lexical = real_root.join(&relative);
                if child.is_symlink {
                    let resolved = std::fs::canonicalize(&lexical)
                        .ok()
                        .filter(|target| {
                            crate::handles::is_path_inside(&real_root.to_string_lossy(), &target.to_string_lossy())
                                && !has_workspace_git_segment(
                                    &target.strip_prefix(&real_root).unwrap_or(target).to_string_lossy(),
                                )
                        })
                        .and_then(|target| std::fs::metadata(&target).ok().map(|metadata| (target, metadata)));
                    let entry = match resolved {
                        Some((_target, metadata)) => WorkspaceFileEntry {
                            path: portable,
                            name: child.name,
                            parent_path,
                            depth,
                            kind: if metadata.is_file() { WorkspaceFileKind::File } else { WorkspaceFileKind::Symlink },
                            symbolic: true,
                            size: metadata.is_file().then_some(metadata.len()),
                            modified_at: modified_millis(&metadata),
                            filesystem_device: None,
                            filesystem_inode: None,
                        },
                        None => WorkspaceFileEntry {
                            path: portable,
                            name: child.name,
                            parent_path,
                            depth,
                            kind: WorkspaceFileKind::Symlink,
                            symbolic: true,
                            size: None,
                            modified_at: None,
                            filesystem_device: None,
                            filesystem_inode: None,
                        },
                    };
                    return Ok(Some(entry));
                }
                if child.is_directory {
                    return Ok(Some(WorkspaceFileEntry {
                        path: portable,
                        name: child.name,
                        parent_path,
                        depth,
                        kind: WorkspaceFileKind::Directory,
                        symbolic: false,
                        size: None,
                        modified_at: None,
                        filesystem_device: None,
                        filesystem_inode: None,
                    }));
                }
                if child.is_file {
                    let metadata = stat(&lexical).map_err(|error| io_error("The file cannot be read", error))?;
                    return Ok(Some(WorkspaceFileEntry {
                        path: portable,
                        name: child.name,
                        parent_path,
                        depth,
                        kind: WorkspaceFileKind::File,
                        symbolic: false,
                        size: Some(metadata.len()),
                        modified_at: modified_millis(&metadata),
                        filesystem_device: None,
                        filesystem_inode: None,
                    }));
                }
                Ok(None)
            };
            let mut listed = Vec::with_capacity(batch.len());
            for child in batch {
                let git = fold_workspace_segment(&child.name) == ".git";
                if child.is_directory && (git || skip_directory(&child.name)) {
                    skipped_directories += 1;
                } else if !git {
                    listed.push(child);
                }
            }
            let inspected = {
                let inspect = |child: &DirectoryChild| {
                    let _slot = MetadataSlot::acquire();
                    inspect(child)
                };
                SHARED_BUDGET.map(&listed, &inspect, options.is_cancelled)?
            };
            for entry in inspected.into_iter().flatten() {
                if entry.kind == WorkspaceFileKind::Directory {
                    directories.push((PathBuf::from(&entry.path), depth + 1));
                }
                entries.push(entry);
            }
        }
        if truncated {
            break;
        }
    }
    sort_workspace_entries(&mut entries);
    Ok(WorkspaceFileIndex { entries, truncated, skipped_directories })
}

/// `listWorkspaceDirectory(root, directory, identities)`: one confined page through the held
/// directory descriptor. (`identities` is the browser's captured root/directory identity.)
pub fn list_workspace_directory(
    root: &Path,
    directory: &str,
    identities: Option<(&ManagedWorktreeRootIdentity, (&str, &str))>,
) -> Result<WorkspaceFileIndex, WorkspaceFileError> {
    let real_root = canonical_root(root)?;
    if !directory.is_empty() {
        resolve_existing_path(&real_root, directory)?;
    }
    if directory.split('/').filter(|segment| !segment.is_empty()).count() > MAX_INDEX_DEPTH {
        return Ok(WorkspaceFileIndex { entries: Vec::new(), truncated: true, skipped_directories: 0 });
    }
    let root_identity = match identities {
        Some((root, _)) => ManagedWorktreeRootIdentity {
            path: root.path.clone(),
            device: root.device.clone(),
            inode: root.inode.clone(),
        },
        None => capture_managed_worktree_root_identity(&real_root)
            .map_err(|error| io_error("The folder cannot be listed", error))?,
    };
    let bound = identities.map(|(_, directory)| directory);
    let (confined, truncated) = list_confined_directory_bound(&root_identity, directory, bound)
        .map_err(|error| io_error("The folder cannot be listed", error))?;
    let mut entries: Vec<WorkspaceFileEntry> = confined
        .into_iter()
        .map(|child| WorkspaceFileEntry {
            path: if directory.is_empty() { child.name.clone() } else { format!("{directory}/{}", child.name) },
            name: child.name,
            parent_path: directory.to_owned(),
            depth: directory.split('/').filter(|segment| !segment.is_empty()).count(),
            kind: if child.directory { WorkspaceFileKind::Directory } else { WorkspaceFileKind::File },
            symbolic: false,
            size: None,
            modified_at: None,
            filesystem_device: Some(child.device),
            filesystem_inode: Some(child.inode),
        })
        .collect();
    sort_workspace_entries(&mut entries);
    Ok(WorkspaceFileIndex { entries, truncated, skipped_directories: 0 })
}

/// `RegularFileIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileIdentity {
    /// Device.
    pub device: String,
    /// Inode.
    pub inode: String,
}

fn open_no_follow(path: &Path) -> Result<File, WorkspaceFileError> {
    aiden_fs::read::open_no_follow(path).map_err(|error| io_error("The file cannot be read", error))
}

#[cfg(unix)]
fn libc_o_nofollow() -> i32 {
    // O_NOFOLLOW differs between macOS (0x100) and Linux (0o400000); the platform constant is
    // taken from the standard library's own `OpenOptions` extension where available.
    if cfg!(target_os = "linux") { 0o400000 } else { 0x0100 }
}

/// `readWorkspaceFile`: bounded UTF-8 read bound to the issued single-link inode.
pub fn read_workspace_file(
    root: &Path,
    supplied_path: &str,
    exclusive: Option<&FileIdentity>,
    max_bytes: Option<u64>,
) -> Result<WorkspaceFileDocument, WorkspaceFileError> {
    read_workspace_file_observed(root, supplied_path, exclusive, max_bytes, &WorkspaceFileReadHooks::default())
}

/// Interleaving points of a read, where another program can still change the file.
#[derive(Default, Clone, Copy)]
pub struct WorkspaceFileReadHooks<'a> {
    /// After the path's size check, before the file is opened.
    pub after_path_stat: Option<&'a dyn Fn()>,
    /// After the opened file's check, before its bytes are read.
    pub after_open_stat: Option<&'a dyn Fn(&File)>,
}

/// [`read_workspace_file`] with its interleaving points.
pub fn read_workspace_file_observed(
    root: &Path,
    supplied_path: &str,
    exclusive: Option<&FileIdentity>,
    max_bytes: Option<u64>,
    hooks: &WorkspaceFileReadHooks<'_>,
) -> Result<WorkspaceFileDocument, WorkspaceFileError> {
    let limit = max_bytes.unwrap_or(MAX_EDITOR_BYTES).min(MAX_EDITOR_BYTES);
    let resolved = resolve_existing_path(root, supplied_path)?;
    let metadata =
        std::fs::metadata(&resolved.full_path).map_err(|error| io_error("The file cannot be read", error))?;
    if !metadata.is_file() {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IoError,
            format!("{} is not a file.", resolved.relative_path),
        ));
    }
    if metadata.len() > limit {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IoError,
            format!(
                "{} is too large to edit in Aiden ({} MB).",
                resolved.relative_path,
                metadata.len().div_ceil(1_000_000)
            ),
        ));
    }
    if let Some(after_path_stat) = hooks.after_path_stat {
        after_path_stat();
    }
    let identity = exclusive.and_then(|identity| {
        Some(aiden_fs::read::FileIdentity {
            device: identity.device.parse().ok()?,
            inode: identity.inode.parse().ok()?,
        })
    });
    let read =
        aiden_fs::read::read_regular_file_observed(&resolved.full_path, Some(limit), identity, hooks.after_open_stat);
    let bytes = read.map_err(|error| {
        if matches!(error, aiden_fs::ReadError::TooLarge(_)) {
            WorkspaceFileError::new(
                WorkspaceFileErrorCode::IoError,
                format!("{} is too large to edit in Aiden.", resolved.relative_path),
            )
        } else {
            io_error("The file cannot be read", error)
        }
    })?;
    let content = decode_text(&bytes, &resolved.relative_path)?;
    Ok(WorkspaceFileDocument {
        path: resolved.relative_path,
        content,
        size: bytes.len() as u64,
        modified_at: modified_millis(&metadata).unwrap_or_default(),
        version: aiden_fs::sha256::sha256_hex(&bytes),
        warning: None,
    })
}

/// The `isTargetAllowed` predicate (lexical and canonical candidates).
pub type TargetPredicate = Arc<dyn Fn(&[&str]) -> bool + Send + Sync>;

/// `WorkspaceFileWriteTarget`: the remote handle's authorized target.
#[derive(Clone)]
pub struct WorkspaceFileWriteTarget {
    /// Authorized canonical root.
    pub canonical_root_path: String,
    /// Authorized canonical target.
    pub canonical_path: String,
    /// Verified exclusive identity of the target.
    pub exclusive_identity: FileIdentity,
    /// Policy predicate re-evaluated before any disk mutation.
    pub is_target_allowed: Option<TargetPredicate>,
}

/// `WorkspaceFileWriteHooks`: deterministic interleaving points for tests.
#[derive(Default, Clone)]
pub struct WorkspaceFileWriteHooks {
    /// Before the writer resolves the target path.
    pub before_resolve: Option<Arc<dyn Fn() + Send + Sync>>,
    /// After the optimistic read, before staging.
    pub before_stage: Option<Arc<dyn Fn() + Send + Sync>>,
    /// After staging, before final verification and displacement.
    pub before_displace: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Immediately before the target is displaced (after the final verification).
    pub before_rename: Option<Arc<dyn Fn() + Send + Sync>>,
    /// After displacement, before linking the new file.
    pub before_install: Option<Arc<dyn Fn() + Send + Sync>>,
    /// After verification, before recovery cleanup.
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    pub before_recovery_cleanup: Option<Arc<dyn Fn(&Path) + Send + Sync>>,
    /// Override the open-descriptor safety probe.
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    pub recovery_use: Option<Arc<dyn Fn(&Path) -> RecoveryUse + Send + Sync>>,
}

/// `recoveryUse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryUse {
    /// No descriptor holds the recovery file.
    Clear,
    /// A descriptor still holds it.
    Open,
    /// Cannot tell.
    Unknown,
}

/// `WorkspaceFileWriteOptions`.
#[derive(Default, Clone)]
pub struct WorkspaceFileWriteOptions<'a> {
    /// The remote handle's authorized target.
    pub authorized_target: Option<WorkspaceFileWriteTarget>,
    /// The operation's signal (`signal.aborted`): a save whose authority is gone installs nothing.
    pub is_cancelled: Option<&'a (dyn Fn() -> bool + Send + Sync)>,
}

impl WorkspaceFileWriteOptions<'_> {
    /// `throwIfAborted(signal)`.
    fn check(options: Option<&Self>) -> Result<(), WorkspaceFileError> {
        if options.and_then(|options| options.is_cancelled).is_some_and(|is_cancelled| is_cancelled()) {
            return Err(WorkspaceFileError::new(
                WorkspaceFileErrorCode::IoError,
                "The workspace operation was cancelled.",
            ));
        }
        Ok(())
    }
}

/// The inode a save installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledWorkspaceFileIdentity {
    /// Device.
    pub device: String,
    /// Inode.
    pub inode: String,
}

#[derive(Clone, Copy)]
struct VerifiedIdentity {
    device: u64,
    inode: u64,
    exclusive: bool,
}

#[derive(Clone, Copy)]
struct ParentIdentity {
    path_len: usize,
    device: u64,
    inode: u64,
}

fn unix_identity(metadata: &Metadata) -> (u64, u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        (metadata.dev(), metadata.ino(), metadata.nlink())
    }
    #[cfg(not(unix))]
    {
        (0, 0, 1)
    }
}

fn read_regular_file_for_write(
    file_path: &Path,
    relative_path: &str,
    max_bytes: u64,
    expected: Option<VerifiedIdentity>,
) -> Result<(Vec<u8>, Metadata), WorkspaceFileError> {
    let mut file = open_no_follow(file_path).map_err(|error| {
        if expected.is_some() {
            WorkspaceFileError::new(
                WorkspaceFileErrorCode::IdentityChanged,
                format!("{relative_path} changed while Aiden verified the save."),
            )
        } else {
            error
        }
    })?;
    let verify = |file: &File| -> Result<Metadata, WorkspaceFileError> {
        let metadata = file.metadata().map_err(|error| io_error("The file cannot be read", error))?;
        if !metadata.is_file() {
            return Err(if expected.is_some() {
                WorkspaceFileError::new(
                    WorkspaceFileErrorCode::IdentityChanged,
                    format!("{relative_path} changed while Aiden verified the save."),
                )
            } else {
                WorkspaceFileError::new(WorkspaceFileErrorCode::IoError, format!("{relative_path} is not a file."))
            });
        }
        if let Some(expected) = expected {
            let (device, inode, links) = unix_identity(&metadata);
            if device != expected.device || inode != expected.inode || (expected.exclusive && links != 1) {
                return Err(WorkspaceFileError::new(
                    WorkspaceFileErrorCode::IdentityChanged,
                    format!("{relative_path} changed while Aiden verified the save."),
                ));
            }
        }
        Ok(metadata)
    };
    let before = verify(&file)?;
    if before.len() > max_bytes {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::ChangedOnDisk,
            format!("{relative_path} changed on disk. Reload it before saving so newer work is not overwritten."),
        ));
    }
    let mut buffer = Vec::new();
    let mut take = std::io::Read::by_ref(&mut file).take(max_bytes + 1);
    take.read_to_end(&mut buffer).map_err(|error| io_error("The file cannot be read", error))?;
    if buffer.len() as u64 > max_bytes {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::ChangedOnDisk,
            format!("{relative_path} changed on disk. Reload it before saving so newer work is not overwritten."),
        ));
    }
    let after = verify(&file)?;
    let (before_device, before_inode, _) = unix_identity(&before);
    let (after_device, after_inode, _) = unix_identity(&after);
    if before_device != after_device || before_inode != after_inode {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IdentityChanged,
            format!("{relative_path} changed while Aiden verified the save."),
        ));
    }
    Ok((buffer, after))
}

fn verify_authorized_target(
    root: &Path,
    supplied_path: &str,
    authorized: &WorkspaceFileWriteTarget,
    expected_parent: Option<ParentIdentity>,
) -> Result<(PathBuf, String, Option<ParentIdentity>), WorkspaceFileError> {
    let resolved = resolve_existing_path(root, supplied_path)?;
    let lexical_target = resolved.root.join(&resolved.relative_path);
    let lexical_target_text = lexical_target.to_string_lossy().into_owned();
    let canonical_target_text = resolved.full_path.to_string_lossy().into_owned();
    if let Some(allowed) = &authorized.is_target_allowed
        && !allowed(&[supplied_path, &lexical_target_text, &canonical_target_text, &authorized.canonical_path])
    {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::TargetDenied,
            "The target file cannot be written through this surface.",
        ));
    }
    if resolved.root.to_string_lossy() != authorized.canonical_root_path
        || canonical_target_text != authorized.canonical_path
    {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IdentityChanged,
            format!("{} changed before Aiden could save it.", resolved.relative_path),
        ));
    }
    let parent_dir = resolved.full_path.parent().unwrap_or(Path::new("/")).to_path_buf();
    let canonical_parent = std::fs::canonicalize(&parent_dir)
        .map_err(|error| io_error("The target folder changed while saving", error))?;
    let parent_metadata = std::fs::symlink_metadata(&parent_dir)
        .map_err(|error| io_error("The target folder changed while saving", error))?;
    let leaf_metadata = std::fs::symlink_metadata(&resolved.full_path)
        .map_err(|error| io_error("The target file changed before saving", error))?;
    if let Some(allowed) = &authorized.is_target_allowed
        && !allowed(&[canonical_parent
            .join(resolved.full_path.file_name().unwrap_or_default())
            .to_string_lossy()
            .as_ref()])
    {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::TargetDenied,
            "The target file cannot be written through this surface.",
        ));
    }
    let (parent_device, parent_inode, _) = unix_identity(&parent_metadata);
    let (leaf_device, leaf_inode, leaf_links) = unix_identity(&leaf_metadata);
    if canonical_parent != parent_dir
        || !parent_metadata.is_dir()
        || parent_metadata.file_type().is_symlink()
        || expected_parent.is_some_and(|expected| parent_device != expected.device || parent_inode != expected.inode)
        || !leaf_metadata.is_file()
        || leaf_metadata.file_type().is_symlink()
        || leaf_links != 1
        || leaf_device.to_string() != authorized.exclusive_identity.device
        || leaf_inode.to_string() != authorized.exclusive_identity.inode
    {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IdentityChanged,
            format!("{} changed before Aiden could save it.", resolved.relative_path),
        ));
    }
    Ok((
        resolved.full_path,
        resolved.relative_path,
        Some(ParentIdentity {
            path_len: canonical_parent.to_string_lossy().len(),
            device: parent_device,
            inode: parent_inode,
        }),
    ))
}

fn verify_before_install(
    root: &Path,
    supplied_path: &str,
    full_path: &Path,
    temporary_path: &Path,
    temp_metadata: &Metadata,
    authorized: &WorkspaceFileWriteTarget,
    expected_parent: ParentIdentity,
) -> Result<(), WorkspaceFileError> {
    let real_root = canonical_root(root)?;
    if real_root.to_string_lossy() != authorized.canonical_root_path {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IdentityChanged,
            "The workspace folder changed while saving.",
        ));
    }
    let parent_dir = full_path.parent().unwrap_or(Path::new("/"));
    let canonical_parent =
        std::fs::canonicalize(parent_dir).map_err(|error| io_error("The target folder changed while saving", error))?;
    let parent_metadata = std::fs::symlink_metadata(parent_dir)
        .map_err(|error| io_error("The target folder changed while saving", error))?;
    let canonical_candidate = canonical_parent.join(full_path.file_name().unwrap_or_default());
    let canonical_candidate_text = canonical_candidate.to_string_lossy().into_owned();
    if has_workspace_git_segment(&canonical_candidate_text)
        || authorized.is_target_allowed.as_ref().is_some_and(|allowed| !allowed(&[&canonical_candidate_text]))
    {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::TargetDenied,
            "The target file cannot be written through this surface.",
        ));
    }
    let (parent_device, parent_inode, _) = unix_identity(&parent_metadata);
    if canonical_parent != parent_dir
        || !parent_metadata.is_dir()
        || parent_metadata.file_type().is_symlink()
        || parent_device != expected_parent.device
        || parent_inode != expected_parent.inode
        || canonical_parent.to_string_lossy().len() != expected_parent.path_len
    {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IdentityChanged,
            "The target folder changed while saving.",
        ));
    }
    let lexical_parent = {
        let relative = assert_relative_path(supplied_path)?;
        real_root.join(&relative).parent().unwrap_or(Path::new("/")).to_path_buf()
    };
    let canonical_lexical_parent = std::fs::canonicalize(&lexical_parent)
        .map_err(|error| io_error("The target folder changed while saving", error))?;
    let lexical_candidate = canonical_lexical_parent.join(Path::new(supplied_path).file_name().unwrap_or_default());
    let lexical_candidate_text = lexical_candidate.to_string_lossy().into_owned();
    if has_workspace_git_segment(&lexical_candidate_text)
        || authorized.is_target_allowed.as_ref().is_some_and(|allowed| !allowed(&[&lexical_candidate_text]))
    {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::TargetDenied,
            "The target file cannot be written through this surface.",
        ));
    }
    let staged_metadata = std::fs::symlink_metadata(temporary_path)
        .map_err(|error| io_error("The staged save file changed before install", error))?;
    let (staged_device, staged_inode, staged_links) = unix_identity(&staged_metadata);
    let (temp_device, temp_inode, _) = unix_identity(temp_metadata);
    if !staged_metadata.is_file()
        || staged_metadata.file_type().is_symlink()
        || staged_links != 1
        || staged_device != temp_device
        || staged_inode != temp_inode
    {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IdentityChanged,
            "The staged save file changed before install.",
        ));
    }
    Ok(())
}

fn random_suffix() -> String {
    use aiden_remote_crypto::RandomSource as _;
    let mut bytes = [0_u8; 16];
    if aiden_remote_crypto::OsRandom.fill(&mut bytes).is_err() {
        return "0000000000000000".to_owned();
    }
    crate::util::b64url(&bytes).chars().filter(|c| c.is_ascii_alphanumeric()).take(16).collect()
}

/// `recoveryUse` on this platform.
pub fn system_recovery_use(recovery_path: &Path) -> RecoveryUse {
    if cfg!(target_os = "linux") {
        return linux_recovery_use(recovery_path, Path::new("/proc"));
    }
    if !cfg!(target_os = "macos") {
        return RecoveryUse::Unknown;
    }
    let output = std::process::Command::new("/usr/sbin/lsof")
        .args(["-F", "p", "--"])
        .arg(recovery_path)
        .stdin(std::process::Stdio::null())
        .output();
    match output {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if output.status.success() {
                if stdout.lines().any(|line| line.starts_with('p') && line[1..].bytes().all(|b| b.is_ascii_digit())) {
                    RecoveryUse::Open
                } else {
                    RecoveryUse::Clear
                }
            } else if output.status.code() == Some(1) && stdout.trim().is_empty() {
                RecoveryUse::Clear
            } else {
                RecoveryUse::Unknown
            }
        }
        Err(_) => RecoveryUse::Unknown,
    }
}

/// `linuxRecoveryUse`.
pub fn linux_recovery_use(recovery_path: &Path, proc_root: &Path) -> RecoveryUse {
    let Ok(target) = std::fs::metadata(recovery_path) else { return RecoveryUse::Unknown };
    let (target_device, target_inode, _) = unix_identity(&target);
    let Ok(entries) = std::fs::read_dir(proc_root) else { return RecoveryUse::Unknown };
    let mut complete = true;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let process_path = entry.path();
        let Ok(_process) = std::fs::metadata(&process_path) else { continue };
        let Ok(descriptors) = std::fs::read_dir(process_path.join("fd")) else {
            complete = false;
            continue;
        };
        for descriptor in descriptors.flatten() {
            if let Ok(metadata) = std::fs::metadata(descriptor.path()) {
                let (device, inode, _) = unix_identity(&metadata);
                if device == target_device && inode == target_inode {
                    return RecoveryUse::Open;
                }
            } else {
                complete = false;
            }
        }
    }
    if complete { RecoveryUse::Clear } else { RecoveryUse::Unknown }
}

/// `writeWorkspaceFileInstalling`: the version-checked install. Returns the saved document and
/// the identity of the inode it installed.
pub fn write_workspace_file_installing(
    root: &Path,
    supplied_path: &str,
    content: &str,
    expected_version: &str,
    hooks: Option<&WorkspaceFileWriteHooks>,
    options: Option<&WorkspaceFileWriteOptions<'_>>,
) -> Result<(WorkspaceFileDocument, InstalledWorkspaceFileIdentity), WorkspaceFileError> {
    WorkspaceFileWriteOptions::check(options)?;
    let next_bytes = content.as_bytes();
    if next_bytes.len() as u64 > MAX_EDITOR_BYTES {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IoError,
            format!("{supplied_path} is too large to save in Aiden."),
        ));
    }
    if content.split('\n').take(MAX_EDITOR_LINES + 1).count() > MAX_EDITOR_LINES {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::IoError,
            format!("{supplied_path} has too many lines to save safely in Aiden."),
        ));
    }
    if let Some(hook) = hooks.and_then(|hooks| hooks.before_resolve.as_ref()) {
        hook();
    }
    WorkspaceFileWriteOptions::check(options)?;
    let authorized = options.and_then(|options| options.authorized_target.as_ref());
    let (full_path, relative_path, parent_identity) = match authorized {
        Some(authorized) => verify_authorized_target(root, supplied_path, authorized, None)?,
        None => {
            let resolved = resolve_existing_path(root, supplied_path)?;
            (resolved.full_path, resolved.relative_path, None)
        }
    };
    let exclusive = authorized.map(|authorized| VerifiedIdentity {
        device: authorized.exclusive_identity.device.parse().unwrap_or_default(),
        inode: authorized.exclusive_identity.inode.parse().unwrap_or_default(),
        exclusive: true,
    });
    let (current, stats) = read_regular_file_for_write(&full_path, &relative_path, MAX_EDITOR_BYTES, exclusive)?;
    if aiden_fs::sha256::sha256_hex(&current) != expected_version {
        return Err(WorkspaceFileError::new(
            WorkspaceFileErrorCode::ChangedOnDisk,
            format!("{relative_path} changed on disk. Reload it before saving so newer work is not overwritten."),
        ));
    }
    let parent_dir = full_path.parent().unwrap_or(Path::new("/")).to_path_buf();
    let base = full_path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let suffix = random_suffix();
    let temporary_path = parent_dir.join(format!(".{base}.aiden-{suffix}.tmp"));
    let recovery_path = parent_dir.join(format!(".{base}.aiden-recovery-{suffix}"));
    let mode = stats.permissions().mode() & 0o7777;
    if let Some(hook) = hooks.and_then(|hooks| hooks.before_stage.as_ref()) {
        hook();
    }
    WorkspaceFileWriteOptions::check(options)?;
    if let Some(authorized) = authorized {
        verify_authorized_target(root, supplied_path, authorized, parent_identity)?;
    }
    let temp_metadata = {
        let mut open = OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            open.mode(mode).custom_flags(libc_o_nofollow());
        }
        let mut file = open.open(&temporary_path).map_err(|error| io_error("The save could not be staged", error))?;
        file.write_all(next_bytes).map_err(|error| io_error("The save could not be staged", error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(mode))
                .map_err(|error| io_error("The save could not be staged", error))?;
        }
        file.metadata().map_err(|error| io_error("The save could not be staged", error))?
    };
    let mut displaced = false;
    let mut installed = false;
    let mut installed_identity: Option<InstalledWorkspaceFileIdentity> = None;
    let mut saved_modified_at = 0_f64;
    let mut warning: Option<String> = None;
    let outcome = (|| -> Result<(), WorkspaceFileError> {
        if let Some(hook) = hooks.and_then(|hooks| hooks.before_displace.as_ref()) {
            hook();
        }
        WorkspaceFileWriteOptions::check(options)?;
        if let Some(authorized) = authorized {
            verify_authorized_target(root, supplied_path, authorized, parent_identity)?;
        }
        if let Some(hook) = hooks.and_then(|hooks| hooks.before_rename.as_ref()) {
            hook();
        }
        std::fs::rename(&full_path, &recovery_path)
            .map_err(|error| io_error("The save could not displace the original", error))?;
        displaced = true;
        let (displaced_bytes, _) =
            read_regular_file_for_write(&recovery_path, &relative_path, MAX_EDITOR_BYTES, exclusive)?;
        if aiden_fs::sha256::sha256_hex(&displaced_bytes) != expected_version {
            return Err(WorkspaceFileError::new(
                WorkspaceFileErrorCode::ChangedOnDisk,
                format!(
                    "{relative_path} changed while Aiden prepared the save. The newer on-disk file was not overwritten."
                ),
            ));
        }
        if let Some(hook) = hooks.and_then(|hooks| hooks.before_install.as_ref()) {
            hook();
        }
        WorkspaceFileWriteOptions::check(options)?;
        if let Some((authorized, expected_parent)) = authorized.zip(parent_identity) {
            verify_before_install(
                root,
                supplied_path,
                &full_path,
                &temporary_path,
                &temp_metadata,
                authorized,
                expected_parent,
            )?;
        }
        match std::fs::hard_link(&temporary_path, &full_path) {
            Ok(()) => {
                installed = true;
                let (device, inode, _) = unix_identity(&temp_metadata);
                installed_identity =
                    Some(InstalledWorkspaceFileIdentity { device: device.to_string(), inode: inode.to_string() });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(WorkspaceFileError::new(
                    WorkspaceFileErrorCode::ChangedOnDisk,
                    format!(
                        "{relative_path} changed while Aiden prepared the save. The newer on-disk file was not overwritten."
                    ),
                ));
            }
            Err(error) => return Err(io_error("The save could not be installed", error)),
        }
        let (saved_bytes, saved_stats) = read_regular_file_for_write(
            &full_path,
            &relative_path,
            MAX_EDITOR_BYTES,
            Some(VerifiedIdentity {
                device: installed_identity
                    .as_ref()
                    .map(|identity| identity.device.parse().unwrap_or_default())
                    .unwrap_or_default(),
                inode: installed_identity
                    .as_ref()
                    .map(|identity| identity.inode.parse().unwrap_or_default())
                    .unwrap_or_default(),
                exclusive: false,
            }),
        )?;
        saved_modified_at = modified_millis(&saved_stats).unwrap_or_default();
        let (verified_displaced, _) =
            read_regular_file_for_write(&recovery_path, &relative_path, MAX_EDITOR_BYTES, exclusive)?;
        if aiden_fs::sha256::sha256_hex(&saved_bytes) != aiden_fs::sha256::sha256_hex(next_bytes)
            || aiden_fs::sha256::sha256_hex(&verified_displaced) != expected_version
        {
            return Err(WorkspaceFileError::new(
                WorkspaceFileErrorCode::ChangedOnDisk,
                format!("{relative_path} changed during the save. Aiden preserved the displaced file for recovery."),
            ));
        }
        if let Some(hook) = hooks.and_then(|hooks| hooks.before_recovery_cleanup.as_ref()) {
            hook(&recovery_path);
        }
        let recovery_use = hooks
            .and_then(|hooks| hooks.recovery_use.as_ref())
            .map_or_else(|| system_recovery_use(&recovery_path), |probe| probe(&recovery_path));
        let recovery_matches = read_regular_file_for_write(&recovery_path, &relative_path, MAX_EDITOR_BYTES, exclusive)
            .ok()
            .map(|(bytes, _)| aiden_fs::sha256::sha256_hex(&bytes) == expected_version);
        let parent_stable = match (authorized, parent_identity) {
            (Some(_), Some(expected)) => {
                let parent_dir = full_path.parent().unwrap_or(Path::new("/"));
                std::fs::canonicalize(parent_dir).ok().is_some_and(|canonical| {
                    canonical == parent_dir
                        && std::fs::symlink_metadata(parent_dir).is_ok_and(|metadata| {
                            let (device, inode, _) = unix_identity(&metadata);
                            metadata.is_dir()
                                && !metadata.file_type().is_symlink()
                                && device == expected.device
                                && inode == expected.inode
                        })
                })
            }
            _ => true,
        };
        let recovery_name = recovery_path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match (recovery_use, recovery_matches) {
            (RecoveryUse::Clear, Some(true)) if parent_stable => {
                std::fs::remove_file(&recovery_path)
                    .map_err(|error| io_error("The recovery copy could not be cleaned up", error))?;
                displaced = false;
            }
            (_, Some(false)) => {
                warning = Some(format!(
                    "Another app wrote to the previous file during Aiden's save. Your draft was saved, and that app's version remains at {recovery_name}."
                ));
            }
            (RecoveryUse::Open, _) => {
                warning = Some(format!(
                    "Another app still had the previous file open. Aiden saved your draft and kept that app's in-flight copy at {recovery_name}."
                ));
            }
            (_, Some(true)) => {
                warning = Some(format!(
                    "Aiden could not verify that the previous file was closed. Your draft was saved, and a recovery copy remains at {recovery_name}."
                ));
            }
            (_, None) => {
                warning = Some(
                    "Aiden saved your draft but could not verify the previous file's recovery copy. Review the workspace before making another save.".to_owned(),
                );
            }
        }
        Ok(())
    })();
    if let Err(error) = outcome {
        if displaced && !installed {
            // Restore without replacing anything an external editor recreated at the destination.
            std::fs::hard_link(&recovery_path, &full_path).ok();
            std::fs::remove_file(&recovery_path).ok();
        }
        std::fs::remove_file(&temporary_path).ok();
        return Err(if displaced {
            WorkspaceFileError::new(
                error.code,
                format!(
                    "{} A recovery copy remains at {}.",
                    error.message,
                    recovery_path.file_name().unwrap_or_default().to_string_lossy()
                ),
            )
        } else {
            error
        });
    }
    std::fs::remove_file(&temporary_path).ok();
    Ok((
        WorkspaceFileDocument {
            path: relative_path,
            content: content.to_owned(),
            size: next_bytes.len() as u64,
            modified_at: saved_modified_at,
            version: aiden_fs::sha256::sha256_hex(next_bytes),
            warning,
        },
        installed_identity.unwrap_or(InstalledWorkspaceFileIdentity { device: String::new(), inode: String::new() }),
    ))
}

/// Map a file error to the Remote surface's `AidenRemoteServiceError` (`mapSnapshotWriteError`).
pub fn map_snapshot_write_error(error: WorkspaceFileError) -> HostError {
    match error.code {
        WorkspaceFileErrorCode::TargetDenied => HostError::service(
            aiden_remote_proto::ErrorCode::CapabilityDenied,
            "Hook, agent, and Git configuration files can only be edited directly on your computer.",
            403,
        ),
        WorkspaceFileErrorCode::IdentityChanged => HostError::service(
            aiden_remote_proto::ErrorCode::FilesystemIdentityChanged,
            "This file link is no longer valid. Refresh Files and try again.",
            409,
        ),
        WorkspaceFileErrorCode::ChangedOnDisk => HostError::service(
            aiden_remote_proto::ErrorCode::RevisionConflict,
            "This file changed on your computer. Reload it before saving.",
            409,
        ),
        WorkspaceFileErrorCode::IoError => HostError::service(
            aiden_remote_proto::ErrorCode::WorkspaceUnavailable,
            "Aiden could not safely save this file on your computer.",
            409,
        ),
    }
}

/// `mapSnapshotReadError`.
pub fn map_snapshot_read_error() -> HostError {
    HostError::service(
        aiden_remote_proto::ErrorCode::WorkspaceUnavailable,
        "This file cannot currently be read as bounded UTF-8 text.",
        409,
    )
}
