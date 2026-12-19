//! Page-file undo/redo ledger (`main/services/design-canvas/app-page-ledger.ts`).
//!
//! Tracks Duplicate-page-as-variant copies, Move-page-file-to-Trash moves, and Adopt multi-file
//! records per workspace, reconciling committed canvas saves in order under per-file locks.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_core::schema::{DesignCanvas, app_route_key};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex as AsyncMutex, Notify};

use crate::canvas_tools::page_files::{
    AbsentStatus, ReadFileReason, ReadFileResult, RewriteHandle, RewriteRefusalReason, RewriteWriteOutcome,
    TargetReason, TargetResult, resolve_lexical,
};

/// At most this many records per workspace; the oldest goes first.
pub const PAGE_LEDGER_LIMIT: usize = 16;

/// SHA-256 hex digest of page bytes (`pageDigest`).
pub fn page_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        if write!(&mut hex, "{b:02x}").is_err() {
            break;
        }
    }
    hex
}

/// Ledger action kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageFileAction {
    /// Moving a copy back to Trash.
    Trash,
    /// Restoring a file from recorded bytes.
    Restore,
    /// Undoing an Adopt (restoring direction files + original's before bytes).
    AdoptUndo,
    /// Redoing an Adopt (writing original's after bytes + trashing direction files).
    AdoptRedo,
}

/// Failure reason reported in [`PageFileOutcome::Failed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageFileFailureReason {
    /// Target file bytes/links/path changed outside Aiden.
    Changed,
    /// A file already occupies the restore target path.
    Exists,
    /// I/O error, refused gate, or link error.
    Io,
}

/// Outcome broadcast on `designCanvas:pageFile`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageFileOutcome {
    /// Action succeeded.
    Done {
        /// Chat id.
        chat_id: String,
        /// Workspace-relative file path.
        file: String,
        /// Optional direction count (for Adopt).
        n: Option<usize>,
        /// Completed action.
        done: PageFileAction,
    },
    /// Action failed (and record was dropped).
    Failed {
        /// Chat id.
        chat_id: String,
        /// Workspace-relative file path where failure occurred.
        file: String,
        /// Optional direction count (for Adopt).
        n: Option<usize>,
        /// Action that failed.
        failed: PageFileAction,
        /// Failure reason.
        reason: PageFileFailureReason,
        /// Direction files already restored before a partial undo failure.
        left: Option<Vec<String>>,
        /// Direction files still in Trash starting from the failed file.
        in_trash: Option<Vec<String>>,
        /// Files a redo rollback could not restore.
        unrestored: Option<Vec<String>>,
    },
}

/// State of a copy record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyState {
    /// Copy file is on disk.
    Present,
    /// Copy file was moved to Trash by undo.
    Trashed,
}

/// State of a trash record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashState {
    /// File is in Trash.
    Trashed,
    /// File was restored by undo.
    Restored,
}

/// State of an adopt record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdoptState {
    /// Original holds `after`, direction files are in Trash.
    Adopted,
    /// Original holds `before`, direction files are back on disk.
    Undone,
}

/// Duplicate-page-as-variant record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageCopyRecord {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Workspace real root path.
    pub workspace_root: PathBuf,
    /// App root.
    pub app_root: String,
    /// Frame route.
    pub route: String,
    /// Workspace-relative file path.
    pub file: String,
    /// Recorded file bytes.
    pub bytes: Vec<u8>,
    /// File mode (`mode & 0o777`).
    pub mode: u32,
    /// SHA-256 hex digest of `bytes`.
    pub digest: String,
    /// Frame id created for the copy.
    pub frame_id: String,
    /// Current state.
    pub state: CopyState,
    /// Canvas revision of last state change.
    pub revision: u64,
    /// Whether the copy created a new parent folder.
    pub new_folder: bool,
}

/// Move-page-file-to-Trash record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageTrashRecord {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Workspace real root path.
    pub workspace_root: PathBuf,
    /// App root.
    pub app_root: String,
    /// Frame route.
    pub route: String,
    /// Workspace-relative file path.
    pub file: String,
    /// Recorded file bytes.
    pub bytes: Vec<u8>,
    /// File mode (`mode & 0o777`).
    pub mode: u32,
    /// SHA-256 hex digest of `bytes`.
    pub digest: String,
    /// Frame ids removed with this route.
    pub frame_ids: Vec<String>,
    /// Current state.
    pub state: TrashState,
    /// Canvas revision of last state change.
    pub revision: u64,
}

/// Original file snapshot inside a [`PageAdoptRecord`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptOriginal {
    /// Workspace-relative file path.
    pub file: String,
    /// Original route.
    pub route: String,
    /// Bytes before Adopt.
    pub before: Vec<u8>,
    /// Bytes after Adopt.
    pub after: Vec<u8>,
    /// POSIX mode.
    pub mode: u32,
    /// SHA-256 hex digest of `before`.
    pub before_digest: String,
    /// SHA-256 hex digest of `after`.
    pub after_digest: String,
}

/// One direction file trashed by Adopt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptTrashedFile {
    /// Workspace-relative file path.
    pub file: String,
    /// Direction route.
    pub route: String,
    /// Recorded bytes.
    pub bytes: Vec<u8>,
    /// POSIX mode.
    pub mode: u32,
    /// SHA-256 hex digest of `bytes`.
    pub digest: String,
}

/// Multi-file Adopt record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageAdoptRecord {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Workspace real root path.
    pub workspace_root: PathBuf,
    /// App root.
    pub app_root: String,
    /// Canvas revision of last state change.
    pub revision: u64,
    /// Number of directions adopted/trashed.
    pub n: usize,
    /// Current state.
    pub state: AdoptState,
    /// Original route file snapshot.
    pub original: AdoptOriginal,
    /// Direction files trashed during Adopt.
    pub trashed: Vec<AdoptTrashedFile>,
    /// App frame ids removed by Adopt.
    pub frame_ids: Vec<String>,
    /// Exact `appRouteKey`s removed by Adopt (required in `redoneRoutes` for redo).
    pub route_keys: Vec<String>,
}

/// Any record stored in [`PageFileLedger`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageLedgerRecord {
    /// Copy record.
    Copy(PageCopyRecord),
    /// Trash record.
    Trash(PageTrashRecord),
    /// Adopt record.
    Adopt(PageAdoptRecord),
}

impl PageLedgerRecord {
    /// Workspace id of this record.
    pub fn workspace_id(&self) -> &str {
        match self {
            Self::Copy(r) => &r.workspace_id,
            Self::Trash(r) => &r.workspace_id,
            Self::Adopt(r) => &r.workspace_id,
        }
    }

    /// Chat id of this record.
    pub fn chat_id(&self) -> &str {
        match self {
            Self::Copy(r) => &r.chat_id,
            Self::Trash(r) => &r.chat_id,
            Self::Adopt(r) => &r.chat_id,
        }
    }

    /// Revision of this record.
    pub fn revision(&self) -> u64 {
        match self {
            Self::Copy(r) => r.revision,
            Self::Trash(r) => r.revision,
            Self::Adopt(r) => r.revision,
        }
    }
}

/// Every workspace-relative file a record speaks for (`recordFiles`).
pub fn record_files(record: &PageLedgerRecord) -> Vec<String> {
    match record {
        PageLedgerRecord::Copy(r) => vec![r.file.clone()],
        PageLedgerRecord::Trash(r) => vec![r.file.clone()],
        PageLedgerRecord::Adopt(r) => {
            let mut out = Vec::with_capacity(1 + r.trashed.len());
            out.push(r.original.file.clone());
            for entry in &r.trashed {
                out.push(entry.file.clone());
            }
            out
        }
    }
}

/// Boxed async task passed into lock combinators.
pub type BoxedLockTask<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Lock acquisition seam taking a single path.
pub type LockFn = Arc<dyn Fn(String, Box<dyn FnOnce() -> BoxedLockTask<()> + Send>) -> BoxedLockTask<()> + Send + Sync>;

/// Acquires `lock` for every path in `absolutes`, deduplicated and sorted in code-unit order
/// (`lockAllWith`).
pub fn lock_all_with(
    lock: LockFn,
    absolutes: &[String],
    task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>,
) -> BoxedLockTask<()> {
    let files: Vec<String> = absolutes.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
    fn chain(
        lock: LockFn,
        files: Vec<String>,
        index: usize,
        task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>,
    ) -> BoxedLockTask<()> {
        if index >= files.len() {
            return task();
        }
        let path = files[index].clone();
        let next_lock = Arc::clone(&lock);
        lock(path, Box::new(move || chain(next_lock, files, index + 1, task)))
    }
    chain(lock, files, 0, task)
}

/// Progress snapshot for [`rollback_while_locked`].
pub struct AdoptProgress {
    /// Original workspace-relative path.
    pub original_file: String,
    /// Workspace real root.
    pub workspace_root: PathBuf,
    /// Original's `before` bytes.
    pub before: Vec<u8>,
    /// Expected SHA-256 hex digest of `after`.
    pub after_digest: String,
    /// Whether any byte may have been written to the original.
    pub touched: bool,
    /// Open rewrite handle if not yet closed.
    pub handle: Option<Arc<dyn RewriteHandle>>,
    /// Direction files already moved to Trash.
    pub trashed: Vec<(String, Vec<u8>, u32)>,
}

/// Future returning a confined rewrite handle.
pub type RewriteFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Arc<dyn RewriteHandle>, RewriteRefusalReason>> + Send + 'a>>;

/// Dependency trait for [`PageFileLedger`].
pub trait PageLedgerDeps: Send + Sync {
    /// Run `task` inside the lock for `absolute`.
    fn lock(&self, absolute: String, task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>) -> BoxedLockTask<()>;

    /// Run `task` inside the locks for every path in `absolutes` (sorted & deduplicated).
    fn lock_all(
        &self,
        absolutes: Vec<String>,
        task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>,
    ) -> BoxedLockTask<()>;

    /// Open `file` for in-place confined rewrite (`rewriteConfinedFile`).
    fn rewrite<'a>(&'a self, workspace_root: &'a Path, file: &'a str) -> RewriteFuture<'a>;

    /// Check absence (`checkAbsent`).
    fn check_absent<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
    ) -> Pin<Box<dyn Future<Output = AbsentStatus> + Send + 'a>>;

    /// Read a regular file requiring `nlink == 1`.
    fn read_single<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = ReadFileResult> + Send + 'a>>;

    /// Whether the chat may still touch files in `workspace_root`.
    fn can_act<'a>(
        &'a self,
        chat_id: &'a str,
        workspace_id: &'a str,
        workspace_root: &'a Path,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;

    /// Confined target resolution without creating folders.
    fn target<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
    ) -> Pin<Box<dyn Future<Output = TargetResult> + Send + 'a>>;

    /// Read a regular file's bytes and mode.
    fn read<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = ReadFileResult> + Send + 'a>>;

    /// Move `absolute` to Trash.
    fn trash<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

    /// Write a confined file with `wx`.
    fn write<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
        bytes: &'a [u8],
        mode: u32,
        create: bool,
    ) -> Pin<Box<dyn Future<Output = TargetResult> + Send + 'a>>;

    /// Remove an empty directory.
    fn remove_empty_folder<'a>(
        &'a self,
        dir: &'a Path,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

    /// Broadcast a [`PageFileOutcome`].
    fn notify(&self, outcome: PageFileOutcome);
}

/// Put back what an Adopt (or ledger redo) changed while every file's lock is held (`rollbackWhileLocked`).
pub async fn rollback_while_locked(progress: &AdoptProgress, deps: &dyn PageLedgerDeps) -> Vec<String> {
    let mut unrestored = Vec::new();
    if progress.touched {
        if let Some(ref handle) = progress.handle {
            if handle.write(&progress.before).await != RewriteWriteOutcome::Ok {
                unrestored.push(progress.original_file.clone());
            }
        } else {
            match deps.rewrite(&progress.workspace_root, &progress.original_file).await {
                Err(_) => unrestored.push(progress.original_file.clone()),
                Ok(fresh) => {
                    if page_digest(fresh.before()) != progress.after_digest {
                        unrestored.push(progress.original_file.clone());
                    } else {
                        match fresh.write(&progress.before).await {
                            RewriteWriteOutcome::Ok => {}
                            RewriteWriteOutcome::Err { touched, .. } => {
                                if touched
                                    && let RewriteWriteOutcome::Err { reason, .. } = fresh.write(fresh.before()).await
                                {
                                    eprintln!(
                                        "aiden-design-canvas: rollback restore write failed for {}: {reason:?}",
                                        progress.original_file
                                    );
                                }
                                unrestored.push(progress.original_file.clone());
                            }
                        }
                    }
                    fresh.close().await;
                }
            }
        }
    }
    for (file, bytes, mode) in &progress.trashed {
        match deps.write(&progress.workspace_root, file, bytes, *mode, true).await {
            TargetResult::Ok { .. } => {}
            TargetResult::Err { .. } => unrestored.push(file.clone()),
        }
    }
    unrestored
}

fn rewrite_reason(reason: RewriteRefusalReason) -> PageFileFailureReason {
    match reason {
        RewriteRefusalReason::Io | RewriteRefusalReason::Unavailable => PageFileFailureReason::Io,
        _ => PageFileFailureReason::Changed,
    }
}

fn rewrite_write_reason(reason: crate::canvas_tools::page_files::RewriteWriteFailure) -> PageFileFailureReason {
    match reason {
        crate::canvas_tools::page_files::RewriteWriteFailure::Io => PageFileFailureReason::Io,
        _ => PageFileFailureReason::Changed,
    }
}

struct AdoptFailure {
    file: String,
    reason: PageFileFailureReason,
    left: Vec<String>,
    in_trash: Vec<String>,
    unrestored: Vec<String>,
}

#[derive(Clone)]
struct StoredRecord {
    token: u64,
    record: PageLedgerRecord,
}

/// Per-workspace page-file undo/redo ledger (`PageFileLedger`).
pub struct PageFileLedger {
    deps: Arc<dyn PageLedgerDeps>,
    records: Arc<Mutex<HashMap<String, Vec<StoredRecord>>>>,
    queues: Arc<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
    next_token: AtomicU64,
    pending: AtomicU64,
    pending_done: Notify,
}

impl PageFileLedger {
    /// Create a new ledger backed by `deps`.
    pub fn new(deps: Arc<dyn PageLedgerDeps>) -> Self {
        Self {
            deps,
            records: Arc::new(Mutex::new(HashMap::new())),
            queues: Arc::new(Mutex::new(HashMap::new())),
            next_token: AtomicU64::new(1),
            pending: AtomicU64::new(0),
            pending_done: Notify::new(),
        }
    }

    /// Mark one background reconcile task as scheduled before spawning it.
    pub fn begin_background_reconcile(&self) {
        self.pending.fetch_add(1, Ordering::SeqCst);
    }

    /// Mark one background reconcile task as completed.
    pub fn end_background_reconcile(&self) {
        if self.pending.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.pending_done.notify_waiters();
        }
    }

    /// Wait until all scheduled background reconciliations and `workspace_id`'s queue are idle.
    pub async fn flush(&self, workspace_id: &str) {
        loop {
            if self.pending.load(Ordering::SeqCst) == 0 {
                break;
            }
            let notified = self.pending_done.notified();
            if self.pending.load(Ordering::SeqCst) == 0 {
                break;
            }
            notified.await;
        }
        let queue = {
            let guard = self.queues.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(workspace_id).cloned()
        };
        if let Some(q) = queue {
            let _guard = q.lock().await;
        }
    }

    /// Keep `record`, dropping any older record in the same workspace that shares any file.
    pub fn record(&self, record: PageLedgerRecord) {
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let ws = record.workspace_id().to_owned();
        let files: HashSet<String> = record_files(&record).into_iter().collect();
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(ws).or_default();
        entry.retain(|existing| !record_files(&existing.record).iter().any(|f| files.contains(f)));
        entry.push(StoredRecord { token, record });
        if entry.len() > PAGE_LEDGER_LIMIT {
            let drain = entry.len() - PAGE_LEDGER_LIMIT;
            entry.drain(0..drain);
        }
    }

    /// List records currently kept for `workspace_id`, oldest first.
    pub fn list(&self, workspace_id: &str) -> Vec<PageLedgerRecord> {
        let guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(workspace_id).map(|list| list.iter().map(|s| s.record.clone()).collect()).unwrap_or_default()
    }

    fn drop_token(records: &Mutex<HashMap<String, Vec<StoredRecord>>>, workspace_id: &str, token: u64) {
        let mut guard = records.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = guard.get_mut(workspace_id) {
            list.retain(|s| s.token != token);
            if list.is_empty() {
                guard.remove(workspace_id);
            }
        }
    }

    fn replace_token(
        records: &Mutex<HashMap<String, Vec<StoredRecord>>>,
        workspace_id: &str,
        token: u64,
        next: PageLedgerRecord,
    ) {
        let mut guard = records.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = guard.get_mut(workspace_id)
            && let Some(slot) = list.iter_mut().find(|s| s.token == token)
        {
            slot.record = next;
        }
    }

    fn is_live(records: &Mutex<HashMap<String, Vec<StoredRecord>>>, workspace_id: &str, token: u64) -> bool {
        let guard = records.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(workspace_id).is_some_and(|list| list.iter().any(|s| s.token == token))
    }

    /// Reconcile one committed canvas save against `chat_id`'s records, serialized per workspace.
    pub async fn reconcile(
        &self,
        workspace_id: &str,
        chat_id: &str,
        doc: &DesignCanvas,
        undone_routes: &[String],
        redone_routes: &[String],
    ) {
        struct QueuePruneGuard<'a> {
            queues: &'a Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
            workspace_id: String,
            queue: Arc<AsyncMutex<()>>,
            guard: Option<tokio::sync::OwnedMutexGuard<()>>,
        }

        impl Drop for QueuePruneGuard<'_> {
            fn drop(&mut self) {
                drop(self.guard.take());
                let mut map = self.queues.lock().unwrap_or_else(|e| e.into_inner());
                if map
                    .get(&self.workspace_id)
                    .is_some_and(|entry| Arc::ptr_eq(entry, &self.queue) && Arc::strong_count(entry) == 2)
                {
                    map.remove(&self.workspace_id);
                }
            }
        }

        let queue = {
            let mut guard = self.queues.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(guard.entry(workspace_id.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))))
        };
        let mut prune = QueuePruneGuard {
            queues: &self.queues,
            workspace_id: workspace_id.to_owned(),
            queue: Arc::clone(&queue),
            guard: None,
        };
        prune.guard = Some(queue.lock_owned().await);
        let undone: HashSet<String> = undone_routes.iter().cloned().collect();
        let redone: HashSet<String> = redone_routes.iter().cloned().collect();
        self.apply(workspace_id, chat_id, doc, &undone, &redone).await;
    }

    async fn apply(
        &self,
        workspace_id: &str,
        chat_id: &str,
        doc: &DesignCanvas,
        undone: &HashSet<String>,
        redone: &HashSet<String>,
    ) {
        let ids: HashSet<&str> = doc.frames.iter().map(|f| f.id.as_str()).collect();
        let mut seen: HashSet<u64> = HashSet::new();
        loop {
            let next_item = {
                let guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
                guard.get(workspace_id).and_then(|list| {
                    list.iter().find(|entry| entry.record.chat_id() == chat_id && !seen.contains(&entry.token)).cloned()
                })
            };
            let Some(StoredRecord { token, record }) = next_item else {
                return;
            };
            seen.insert(token);
            if doc.revision <= record.revision() {
                continue;
            }
            match record {
                PageLedgerRecord::Adopt(adopt) => {
                    let shown = adopt.frame_ids.iter().any(|id| ids.contains(id.as_str()));
                    if adopt.state == AdoptState::Adopted && shown {
                        self.undo_adopt(token, adopt, doc.revision).await;
                    } else if adopt.state == AdoptState::Undone
                        && adopt.frame_ids.iter().all(|id| !ids.contains(id.as_str()))
                    {
                        if adopt.route_keys.iter().all(|key| redone.contains(key)) {
                            self.redo_adopt(token, adopt, doc.revision).await;
                        } else {
                            Self::drop_token(&self.records, workspace_id, token);
                        }
                    }
                }
                PageLedgerRecord::Copy(copy) => {
                    let present = ids.contains(copy.frame_id.as_str());
                    if copy.state == CopyState::Present && !present {
                        if undone.contains(&app_route_key(&copy.app_root, &copy.route)) {
                            self.trash_copy(token, copy, doc.revision).await;
                        } else {
                            Self::drop_token(&self.records, workspace_id, token);
                        }
                    } else if copy.state == CopyState::Trashed && present {
                        self.write_back_copy(token, copy, doc.revision).await;
                    }
                }
                PageLedgerRecord::Trash(trash) => {
                    let back = trash.frame_ids.iter().any(|id| ids.contains(id.as_str()));
                    if trash.state == TrashState::Trashed && back {
                        self.write_back_trash(token, trash, doc.revision).await;
                    } else if trash.state == TrashState::Restored && !back {
                        Self::drop_token(&self.records, workspace_id, token);
                    }
                }
            }
        }
    }

    async fn trash_copy(&self, token: u64, record: PageCopyRecord, revision: u64) {
        let abs_path = resolve_lexical(&record.workspace_root, &record.file);
        let abs_str = abs_path.to_string_lossy().into_owned();
        let deps = Arc::clone(&self.deps);
        let records = Arc::clone(&self.records);
        self.deps
            .lock(
                abs_str.clone(),
                Box::new(move || {
                    Box::pin(async move {
                        if !Self::is_live(&records, &record.workspace_id, token) {
                            return;
                        }
                        if !deps.can_act(&record.chat_id, &record.workspace_id, &record.workspace_root).await {
                            Self::drop_token(&records, &record.workspace_id, token);
                            return;
                        }
                        let target = deps.target(&record.workspace_root, &record.file).await;
                        let TargetResult::Ok { absolute, .. } = target else {
                            Self::drop_token(&records, &record.workspace_id, token);
                            return;
                        };
                        if absolute != abs_path {
                            Self::drop_token(&records, &record.workspace_id, token);
                            return;
                        }
                        match deps.read(&absolute).await {
                            ReadFileResult::Err(ReadFileReason::Missing) => {
                                Self::drop_token(&records, &record.workspace_id, token);
                            }
                            ReadFileResult::Err(reason) => {
                                Self::drop_token(&records, &record.workspace_id, token);
                                deps.notify(PageFileOutcome::Failed {
                                    chat_id: record.chat_id,
                                    file: record.file,
                                    n: None,
                                    failed: PageFileAction::Trash,
                                    reason: if reason == ReadFileReason::Io {
                                        PageFileFailureReason::Io
                                    } else {
                                        PageFileFailureReason::Changed
                                    },
                                    left: None,
                                    in_trash: None,
                                    unrestored: None,
                                });
                            }
                            ReadFileResult::Ok { bytes, .. } => {
                                if page_digest(&bytes) != record.digest {
                                    Self::drop_token(&records, &record.workspace_id, token);
                                    deps.notify(PageFileOutcome::Failed {
                                        chat_id: record.chat_id,
                                        file: record.file,
                                        n: None,
                                        failed: PageFileAction::Trash,
                                        reason: PageFileFailureReason::Changed,
                                        left: None,
                                        in_trash: None,
                                        unrestored: None,
                                    });
                                    return;
                                }
                                if deps.trash(&absolute).await.is_err() {
                                    Self::drop_token(&records, &record.workspace_id, token);
                                    deps.notify(PageFileOutcome::Failed {
                                        chat_id: record.chat_id,
                                        file: record.file,
                                        n: None,
                                        failed: PageFileAction::Trash,
                                        reason: PageFileFailureReason::Io,
                                        left: None,
                                        in_trash: None,
                                        unrestored: None,
                                    });
                                    return;
                                }
                                if record.new_folder
                                    && let Some(parent) = absolute.parent()
                                {
                                    drop(deps.remove_empty_folder(parent).await);
                                }
                                let chat_id = record.chat_id.clone();
                                let file = record.file.clone();
                                let ws = record.workspace_id.clone();
                                let updated = PageCopyRecord { state: CopyState::Trashed, revision, ..record };
                                Self::replace_token(&records, &ws, token, PageLedgerRecord::Copy(updated));
                                deps.notify(PageFileOutcome::Done {
                                    chat_id,
                                    file,
                                    n: None,
                                    done: PageFileAction::Trash,
                                });
                            }
                        }
                    })
                }),
            )
            .await;
    }

    async fn write_back_copy(&self, token: u64, record: PageCopyRecord, revision: u64) {
        let abs_str = resolve_lexical(&record.workspace_root, &record.file).to_string_lossy().into_owned();
        let deps = Arc::clone(&self.deps);
        let records = Arc::clone(&self.records);
        self.deps
            .lock(
                abs_str,
                Box::new(move || {
                    Box::pin(async move {
                        if !Self::is_live(&records, &record.workspace_id, token) {
                            return;
                        }
                        if !deps.can_act(&record.chat_id, &record.workspace_id, &record.workspace_root).await {
                            Self::drop_token(&records, &record.workspace_id, token);
                            return;
                        }
                        match deps
                            .write(&record.workspace_root, &record.file, &record.bytes, record.mode, record.new_folder)
                            .await
                        {
                            TargetResult::Err { reason, .. } => {
                                Self::drop_token(&records, &record.workspace_id, token);
                                deps.notify(PageFileOutcome::Failed {
                                    chat_id: record.chat_id,
                                    file: record.file,
                                    n: None,
                                    failed: PageFileAction::Restore,
                                    reason: if reason == TargetReason::Exists {
                                        PageFileFailureReason::Exists
                                    } else {
                                        PageFileFailureReason::Io
                                    },
                                    left: None,
                                    in_trash: None,
                                    unrestored: None,
                                });
                            }
                            TargetResult::Ok { .. } => {
                                let chat_id = record.chat_id.clone();
                                let file = record.file.clone();
                                let ws = record.workspace_id.clone();
                                let updated = PageCopyRecord { state: CopyState::Present, revision, ..record };
                                Self::replace_token(&records, &ws, token, PageLedgerRecord::Copy(updated));
                                deps.notify(PageFileOutcome::Done {
                                    chat_id,
                                    file,
                                    n: None,
                                    done: PageFileAction::Restore,
                                });
                            }
                        }
                    })
                }),
            )
            .await;
    }

    async fn write_back_trash(&self, token: u64, record: PageTrashRecord, revision: u64) {
        let abs_str = resolve_lexical(&record.workspace_root, &record.file).to_string_lossy().into_owned();
        let deps = Arc::clone(&self.deps);
        let records = Arc::clone(&self.records);
        self.deps
            .lock(
                abs_str,
                Box::new(move || {
                    Box::pin(async move {
                        if !Self::is_live(&records, &record.workspace_id, token) {
                            return;
                        }
                        if !deps.can_act(&record.chat_id, &record.workspace_id, &record.workspace_root).await {
                            Self::drop_token(&records, &record.workspace_id, token);
                            return;
                        }
                        match deps.write(&record.workspace_root, &record.file, &record.bytes, record.mode, false).await
                        {
                            TargetResult::Err { reason, .. } => {
                                Self::drop_token(&records, &record.workspace_id, token);
                                deps.notify(PageFileOutcome::Failed {
                                    chat_id: record.chat_id,
                                    file: record.file,
                                    n: None,
                                    failed: PageFileAction::Restore,
                                    reason: if reason == TargetReason::Exists {
                                        PageFileFailureReason::Exists
                                    } else {
                                        PageFileFailureReason::Io
                                    },
                                    left: None,
                                    in_trash: None,
                                    unrestored: None,
                                });
                            }
                            TargetResult::Ok { .. } => {
                                let chat_id = record.chat_id.clone();
                                let file = record.file.clone();
                                let ws = record.workspace_id.clone();
                                let updated = PageTrashRecord { state: TrashState::Restored, revision, ..record };
                                Self::replace_token(&records, &ws, token, PageLedgerRecord::Trash(updated));
                                deps.notify(PageFileOutcome::Done {
                                    chat_id,
                                    file,
                                    n: None,
                                    done: PageFileAction::Restore,
                                });
                            }
                        }
                    })
                }),
            )
            .await;
    }

    async fn run_locked_adopt<F>(&self, token: u64, record: PageAdoptRecord, failed_action: PageFileAction, act: F)
    where
        F: FnOnce(
                Arc<dyn PageLedgerDeps>,
                Arc<Mutex<HashMap<String, Vec<StoredRecord>>>>,
                u64,
                PageAdoptRecord,
            ) -> Pin<Box<dyn Future<Output = Option<AdoptFailure>> + Send>>
            + Send
            + 'static,
    {
        let absolutes: Vec<String> = record_files(&PageLedgerRecord::Adopt(record.clone()))
            .into_iter()
            .map(|f| resolve_lexical(&record.workspace_root, &f).to_string_lossy().into_owned())
            .collect();
        let failure_slot: Arc<Mutex<Option<AdoptFailure>>> = Arc::new(Mutex::new(None));
        let failure_inner = Arc::clone(&failure_slot);
        let deps = Arc::clone(&self.deps);
        let records = Arc::clone(&self.records);
        let ws = record.workspace_id.clone();
        let chat_id = record.chat_id.clone();
        let n = record.n;
        let orig_file = record.original.file.clone();

        self.deps
            .lock_all(
                absolutes,
                Box::new(move || {
                    Box::pin(async move {
                        if !Self::is_live(&records, &record.workspace_id, token) {
                            return;
                        }
                        if !deps.can_act(&record.chat_id, &record.workspace_id, &record.workspace_root).await {
                            *failure_inner.lock().unwrap_or_else(|e| e.into_inner()) = Some(AdoptFailure {
                                file: orig_file,
                                reason: PageFileFailureReason::Io,
                                left: Vec::new(),
                                in_trash: Vec::new(),
                                unrestored: Vec::new(),
                            });
                            return;
                        }
                        let fail = act(deps, records, token, record).await;
                        *failure_inner.lock().unwrap_or_else(|e| e.into_inner()) = fail;
                    })
                }),
            )
            .await;

        let failure = failure_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(fail) = failure {
            Self::drop_token(&self.records, &ws, token);
            self.deps.notify(PageFileOutcome::Failed {
                chat_id,
                file: fail.file,
                n: Some(n),
                failed: failed_action,
                reason: fail.reason,
                left: (!fail.left.is_empty()).then_some(fail.left),
                in_trash: (!fail.in_trash.is_empty()).then_some(fail.in_trash),
                unrestored: (!fail.unrestored.is_empty()).then_some(fail.unrestored),
            });
        }
    }

    async fn undo_adopt(&self, token: u64, record: PageAdoptRecord, revision: u64) {
        self.run_locked_adopt(token, record, PageFileAction::AdoptUndo, move |deps, records, token, record| {
            Box::pin(async move {
                let opened = match deps.rewrite(&record.workspace_root, &record.original.file).await {
                    Ok(handle) => handle,
                    Err(reason) => {
                        return Some(AdoptFailure {
                            file: record.original.file.clone(),
                            reason: rewrite_reason(reason),
                            left: Vec::new(),
                            in_trash: Vec::new(),
                            unrestored: Vec::new(),
                        });
                    }
                };
                if page_digest(opened.before()) != record.original.after_digest {
                    opened.close().await;
                    return Some(AdoptFailure {
                        file: record.original.file.clone(),
                        reason: PageFileFailureReason::Changed,
                        left: Vec::new(),
                        in_trash: Vec::new(),
                        unrestored: Vec::new(),
                    });
                }
                for entry in &record.trashed {
                    match deps.check_absent(&record.workspace_root, &entry.file).await {
                        AbsentStatus::Absent => {}
                        AbsentStatus::Exists => {
                            opened.close().await;
                            return Some(AdoptFailure {
                                file: entry.file.clone(),
                                reason: PageFileFailureReason::Exists,
                                left: Vec::new(),
                                in_trash: Vec::new(),
                                unrestored: Vec::new(),
                            });
                        }
                        AbsentStatus::Io => {
                            opened.close().await;
                            return Some(AdoptFailure {
                                file: entry.file.clone(),
                                reason: PageFileFailureReason::Io,
                                left: Vec::new(),
                                in_trash: Vec::new(),
                                unrestored: Vec::new(),
                            });
                        }
                    }
                }
                let mut left: Vec<String> = Vec::new();
                for (index, entry) in record.trashed.iter().enumerate() {
                    match deps.write(&record.workspace_root, &entry.file, &entry.bytes, entry.mode, true).await {
                        TargetResult::Ok { .. } => left.push(entry.file.clone()),
                        TargetResult::Err { reason, .. } => {
                            let in_trash: Vec<String> =
                                record.trashed[index..].iter().map(|r| r.file.clone()).collect();
                            opened.close().await;
                            return Some(AdoptFailure {
                                file: entry.file.clone(),
                                reason: if reason == TargetReason::Exists {
                                    PageFileFailureReason::Exists
                                } else {
                                    PageFileFailureReason::Io
                                },
                                left,
                                in_trash,
                                unrestored: Vec::new(),
                            });
                        }
                    }
                }
                match opened.write(&record.original.before).await {
                    RewriteWriteOutcome::Ok => {}
                    RewriteWriteOutcome::Err { touched, .. } => {
                        let back_ok = if touched {
                            opened.write(&record.original.after).await == RewriteWriteOutcome::Ok
                        } else {
                            true
                        };
                        opened.close().await;
                        return Some(AdoptFailure {
                            file: record.original.file.clone(),
                            reason: PageFileFailureReason::Io,
                            left,
                            in_trash: Vec::new(),
                            unrestored: if back_ok { Vec::new() } else { vec![record.original.file.clone()] },
                        });
                    }
                }
                opened.close().await;
                let ws = record.workspace_id.clone();
                let chat_id = record.chat_id.clone();
                let orig_file = record.original.file.clone();
                let n = record.n;
                let updated = PageAdoptRecord { state: AdoptState::Undone, revision, ..record };
                Self::replace_token(&records, &ws, token, PageLedgerRecord::Adopt(updated));
                deps.notify(PageFileOutcome::Done {
                    chat_id,
                    file: orig_file,
                    n: Some(n),
                    done: PageFileAction::AdoptUndo,
                });
                None
            })
        })
        .await;
    }

    async fn redo_adopt(&self, token: u64, record: PageAdoptRecord, revision: u64) {
        self.run_locked_adopt(token, record, PageFileAction::AdoptRedo, move |deps, records, token, record| {
            Box::pin(async move {
                let mut targets: Vec<PathBuf> = Vec::with_capacity(record.trashed.len());
                for entry in &record.trashed {
                    let expected = resolve_lexical(&record.workspace_root, &entry.file);
                    match deps.target(&record.workspace_root, &entry.file).await {
                        TargetResult::Ok { absolute, .. } if absolute == expected => targets.push(absolute),
                        TargetResult::Ok { .. } => {
                            return Some(AdoptFailure {
                                file: entry.file.clone(),
                                reason: PageFileFailureReason::Changed,
                                left: Vec::new(),
                                in_trash: Vec::new(),
                                unrestored: Vec::new(),
                            });
                        }
                        TargetResult::Err { reason, .. } => {
                            return Some(AdoptFailure {
                                file: entry.file.clone(),
                                reason: if reason == TargetReason::Io {
                                    PageFileFailureReason::Io
                                } else {
                                    PageFileFailureReason::Changed
                                },
                                left: Vec::new(),
                                in_trash: Vec::new(),
                                unrestored: Vec::new(),
                            });
                        }
                    }
                }
                let opened = match deps.rewrite(&record.workspace_root, &record.original.file).await {
                    Ok(handle) => handle,
                    Err(reason) => {
                        return Some(AdoptFailure {
                            file: record.original.file.clone(),
                            reason: rewrite_reason(reason),
                            left: Vec::new(),
                            in_trash: Vec::new(),
                            unrestored: Vec::new(),
                        });
                    }
                };
                let mut progress = AdoptProgress {
                    original_file: record.original.file.clone(),
                    workspace_root: record.workspace_root.clone(),
                    before: record.original.before.clone(),
                    after_digest: record.original.after_digest.clone(),
                    touched: false,
                    handle: Some(Arc::clone(&opened)),
                    trashed: Vec::new(),
                };
                if page_digest(opened.before()) != record.original.before_digest {
                    opened.close().await;
                    return Some(AdoptFailure {
                        file: record.original.file.clone(),
                        reason: PageFileFailureReason::Changed,
                        left: Vec::new(),
                        in_trash: Vec::new(),
                        unrestored: Vec::new(),
                    });
                }
                for (index, entry) in record.trashed.iter().enumerate() {
                    match deps.read_single(&targets[index]).await {
                        ReadFileResult::Ok { bytes, .. } => {
                            if page_digest(&bytes) != entry.digest {
                                opened.close().await;
                                return Some(AdoptFailure {
                                    file: entry.file.clone(),
                                    reason: PageFileFailureReason::Changed,
                                    left: Vec::new(),
                                    in_trash: Vec::new(),
                                    unrestored: Vec::new(),
                                });
                            }
                        }
                        ReadFileResult::Err(reason) => {
                            opened.close().await;
                            return Some(AdoptFailure {
                                file: entry.file.clone(),
                                reason: if reason == ReadFileReason::Io {
                                    PageFileFailureReason::Io
                                } else {
                                    PageFileFailureReason::Changed
                                },
                                left: Vec::new(),
                                in_trash: Vec::new(),
                                unrestored: Vec::new(),
                            });
                        }
                    }
                }
                match opened.write(&record.original.after).await {
                    RewriteWriteOutcome::Ok => {}
                    RewriteWriteOutcome::Err { reason, touched } => {
                        if !touched {
                            opened.close().await;
                            return Some(AdoptFailure {
                                file: record.original.file.clone(),
                                reason: rewrite_write_reason(reason),
                                left: Vec::new(),
                                in_trash: Vec::new(),
                                unrestored: Vec::new(),
                            });
                        }
                        progress.touched = true;
                        let unrestored = rollback_while_locked(&progress, deps.as_ref()).await;
                        opened.close().await;
                        return Some(AdoptFailure {
                            file: record.original.file.clone(),
                            reason: PageFileFailureReason::Io,
                            left: Vec::new(),
                            in_trash: Vec::new(),
                            unrestored,
                        });
                    }
                }
                progress.touched = true;
                progress.handle = None;
                opened.close().await;
                for (index, entry) in record.trashed.iter().enumerate() {
                    if deps.trash(&targets[index]).await.is_err() {
                        let unrestored = rollback_while_locked(&progress, deps.as_ref()).await;
                        return Some(AdoptFailure {
                            file: entry.file.clone(),
                            reason: PageFileFailureReason::Io,
                            left: Vec::new(),
                            in_trash: Vec::new(),
                            unrestored,
                        });
                    }
                    progress.trashed.push((entry.file.clone(), entry.bytes.clone(), entry.mode));
                }
                let ws = record.workspace_id.clone();
                let chat_id = record.chat_id.clone();
                let orig_file = record.original.file.clone();
                let n = record.n;
                let updated = PageAdoptRecord { state: AdoptState::Adopted, revision, ..record };
                Self::replace_token(&records, &ws, token, PageLedgerRecord::Adopt(updated));
                deps.notify(PageFileOutcome::Done {
                    chat_id,
                    file: orig_file,
                    n: Some(n),
                    done: PageFileAction::AdoptRedo,
                });
                None
            })
        })
        .await;
    }
}
