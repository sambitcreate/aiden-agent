//! Desktop Settings → Storage: background inventory & cleanup service.
//!
//! 1:1 port of `main/services/storage-usage.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use async_trait::async_trait;
use futures_util::StreamExt as _;
use regex::Regex;
use tokio::sync::{Mutex, Semaphore, watch};

use crate::core::{
    DEFAULT_STORAGE_SCAN_LIMITS, MeasureOptions, StorageScanBudget, StorageScanBudgetLimits,
    create_storage_scan_budget, disk_bytes, measure_path_bytes, order_categories, plan_storage_cleanup,
    recheck_worktree_removal,
};
use crate::inventory::{aiden_browser_partition_name, is_browser_cache_directory_name, storage_category_for_entry};
use crate::shared::{
    DEFAULT_STORAGE_INACTIVE_DAYS, STORAGE_CATEGORY_IDS, STORAGE_INACTIVE_DAYS, StorageCategoryId,
    StorageCategoryUsage, StorageCleanupAction, StorageCleanupFailure, StorageCleanupPreview, StorageCleanupRequest,
    StorageCleanupResult, StorageCleanupSkipped, StorageInactiveDays, StorageItem, StorageItemKind,
    StorageProtectionReason, StorageReport, StorageReportInput, StorageScanState, StorageScanStatus,
    StorageThreadFacts, StorageThreadView, StorageWorktreeFacts, StorageWorktreeView, assemble_storage_report,
    classify_thread, classify_worktree, empty_storage_report, thread_protection_reason,
};

const ALREADY_GONE: &str = "It is already gone.";

/// A scan older than this is refreshed on the next read, in the background.
pub const STORAGE_SCAN_STALE_MS: i64 = 60_000;

/// Longest transcript read to attribute its images; larger files skip that step.
const MAX_TRANSCRIPT_ATTRIBUTION_BYTES: usize = 4 * 1024 * 1024;

/// Transcript bytes held at a time across the reads under way: four of the largest.
const MAX_CONCURRENT_TRANSCRIPT_BYTES: usize = MAX_TRANSCRIPT_ATTRIBUTION_BYTES * 4;
const RESOLVES_INSIDE_CONCURRENCY: usize = 16;
const WORKTREE_GIT_CONCURRENCY: usize = 6;
const THREAD_READ_CONCURRENCY: usize = 16;
/// How long a scan out of time waits for the Git reads under way to hand over what they have.
const ABORT_SETTLE_GRACE: Duration = Duration::from_secs(1);

/// Runs `work` `limit` at a time and answers in its order.
async fn at_most<W: Future>(limit: usize, work: Vec<W>) -> Vec<W::Output> {
    futures_util::stream::iter(work).buffered(limit).collect().await
}

/// Managed worktree metadata needed by the storage service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageManagedWorktree {
    pub repository_path: PathBuf,
    pub worktree_path: PathBuf,
    pub branch: String,
}

/// Workspace record projected for storage scanning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageWorkspace {
    pub id: String,
    pub name: String,
    pub managed_worktree: Option<StorageManagedWorktree>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Chat record projected for storage scanning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageChatMeta {
    pub id: String,
    pub title: String,
    pub workspace_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub owned: bool,
}

/// Live Git state of a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorktreeGitState {
    pub uncommitted: usize,
    pub unpushed: usize,
}

/// One worktree the scan asks Git about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeGitStateTarget {
    pub repository_path: PathBuf,
    pub worktree_path: PathBuf,
    pub branch: String,
}

impl From<&StorageManagedWorktree> for WorktreeGitStateTarget {
    fn from(tree: &StorageManagedWorktree) -> Self {
        Self {
            repository_path: tree.repository_path.clone(),
            worktree_path: tree.worktree_path.clone(),
            branch: tree.branch.clone(),
        }
    }
}

/// Inbox pin state: a read failure is `Unknown` (fail-closed) rather than empty.
#[derive(Debug, Clone)]
pub enum ThreadPinState {
    Known(HashSet<String>),
    Unknown,
}

/// Scope for a preview or cleanup call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageCleanupScope {
    pub action: StorageCleanupAction,
    pub inactive_days: StorageInactiveDays,
    pub target_ids: Option<Vec<String>>,
}

/// Broadcast event emitted when a background scan starts or finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageBroadcastKind {
    ScanStarted,
    ScanFinished,
}

/// Event delivered to `StorageServiceDependencies::broadcast`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageBroadcastEvent {
    pub kind: StorageBroadcastKind,
}

/// Returned from inside a deletion when work started after the last live check.
#[derive(Debug, Clone, thiserror::Error)]
#[error("This item came into use before it could be removed.")]
pub struct StorageItemInUseError {
    pub reason: StorageProtectionReason,
}

impl StorageItemInUseError {
    pub const fn new(reason: StorageProtectionReason) -> Self {
        Self { reason }
    }
}

/// Error returned by storage service methods.
#[derive(Debug, Clone, thiserror::Error)]
pub enum StorageServiceError {
    #[error("{0}")]
    InvalidRequest(String),
    #[error("Aiden is quitting.")]
    Quitting,
    #[error(transparent)]
    InUse(#[from] StorageItemInUseError),
    #[error("{0}")]
    Other(String),
}

/// Callback invoked by deletion paths after closing admission to new work.
pub type AssertStillSafe<'a> = &'a (dyn Fn() -> Result<(), StorageItemInUseError> + Send + Sync);

/// Injected ports for [`StorageUsageService`].
#[async_trait]
pub trait StorageServiceDependencies: Send + Sync {
    fn profile_root(&self) -> PathBuf;
    async fn list_workspaces(&self) -> Result<Vec<StorageWorkspace>, String>;
    async fn list_chats(&self) -> Result<Vec<StorageChatMeta>, String>;
    fn is_chat_busy(&self, chat_id: &str) -> bool;
    fn is_workspace_changing(&self, workspace_id: &str) -> bool;
    fn has_open_terminal(&self, workspace_id: &str) -> bool;
    async fn pinned_chat_ids(&self) -> Result<HashSet<String>, String>;
    async fn scheduled_task_workspace_ids(&self) -> Result<Vec<String>, String>;
    async fn remove_worktree(
        &self,
        workspace_id: &str,
        assert_still_safe: AssertStillSafe<'_>,
    ) -> Result<(), StorageServiceError>;
    async fn remove_chat(
        &self,
        chat_id: &str,
        assert_still_safe: AssertStillSafe<'_>,
    ) -> Result<(), StorageServiceError>;
    async fn worktree_git_state(
        &self,
        repository_path: &Path,
        worktree_path: &Path,
        branch: &str,
    ) -> Result<WorktreeGitState, String>;
    /// The Git state of every worktree, for a scan: one per target in their order, `None` when it
    /// could not be read or `cancel` came first. A host that can ask Git about many worktrees at
    /// once answers this itself.
    async fn worktree_git_states(
        &self,
        targets: Vec<WorktreeGitStateTarget>,
        cancel: watch::Receiver<bool>,
    ) -> Vec<Option<WorktreeGitState>> {
        let mut reads = Vec::with_capacity(targets.len());
        for target in &targets {
            let mut cancel = cancel.clone();
            reads.push(async move {
                tokio::select! {
                    biased;
                    _ = cancel.wait_for(|cancelled| *cancelled) => None,
                    state = self.worktree_git_state(&target.repository_path, &target.worktree_path, &target.branch) => state.ok(),
                }
            });
        }
        at_most(WORKTREE_GIT_CONCURRENCY, reads).await
    }
    async fn read_transcript(&self, file_path: &Path, max_bytes: usize) -> Option<Vec<u8>>;
    async fn clear_logs(&self) -> Result<(), String>;
    async fn clear_browser_cache(&self) -> Result<(), String>;
    fn now_ms(&self) -> i64 {
        SystemClock::new().now_ms()
    }
    fn broadcast(&self, _event: StorageBroadcastEvent) {}
    fn log_error(&self, _area: &str, _message: &str, _error: &str) {}
    fn limits(&self) -> StorageScanBudgetLimits {
        DEFAULT_STORAGE_SCAN_LIMITS
    }
}

#[derive(Debug, Clone)]
enum LiveCheck {
    Protected(StorageProtectionReason),
    Gone,
    Safe,
}

struct CachedReport {
    report: StorageReport,
    scanned_at: i64,
}

struct ServiceState {
    cached: Option<CachedReport>,
    in_flight: Option<watch::Receiver<Option<StorageReport>>>,
    disposed: bool,
    generation: u64,
}

/// Settings → Storage service handle (cloneable, thread-safe).
#[derive(Clone)]
pub struct StorageUsageService {
    deps: Arc<dyn StorageServiceDependencies>,
    state: Arc<Mutex<ServiceState>>,
    cleanup_lock: Arc<Mutex<()>>,
}

/// Create a [`StorageUsageService`] backed by the given dependencies.
pub fn create_storage_usage_service(deps: Arc<dyn StorageServiceDependencies>) -> StorageUsageService {
    StorageUsageService {
        deps,
        state: Arc::new(Mutex::new(ServiceState { cached: None, in_flight: None, disposed: false, generation: 0 })),
        cleanup_lock: Arc::new(Mutex::new(())),
    }
}

impl StorageUsageService {
    /// Cached report; starts a background scan when the cache is missing or stale.
    pub async fn report(&self) -> StorageReport {
        let needs_start = {
            let guard = self.state.lock().await;
            let stale = match &guard.cached {
                None => true,
                Some(entry) => (self.deps.now_ms() - entry.scanned_at) >= STORAGE_SCAN_STALE_MS,
            };
            stale && guard.in_flight.is_none()
        };
        if needs_start {
            let _rx = self.start_scan().await;
        }
        let guard = self.state.lock().await;
        match &guard.cached {
            Some(entry) => entry.report.clone(),
            None => empty_storage_report(StorageScanState {
                status: if guard.in_flight.is_some() { StorageScanStatus::Scanning } else { StorageScanStatus::Idle },
                scanned_at: None,
                error: None,
                truncated: false,
            }),
        }
    }

    /// Force a fresh scan (or join an in-flight scan) and await it.
    pub async fn refresh(&self) -> StorageReport {
        let mut rx = self.start_scan().await;
        loop {
            if let Some(report) = rx.borrow().clone() {
                return report;
            }
            if rx.changed().await.is_err() {
                return self.report().await;
            }
        }
    }

    /// Preview what a cleanup action would remove and what it would skip.
    pub async fn preview(&self, scope: &StorageCleanupScope) -> StorageCleanupPreview {
        let report = self.fresh_report().await;
        let request = StorageCleanupRequest {
            action: scope.action,
            inactive_days: clamp_days(scope.inactive_days),
            target_ids: scope.target_ids.clone(),
        };
        plan_storage_cleanup(&request, &report, self.deps.now_ms())
    }

    /// Execute a cleanup action with serialized execution and live re-checks.
    pub async fn cleanup(&self, scope: &StorageCleanupScope) -> Result<StorageCleanupResult, StorageServiceError> {
        let _cleanup_guard = self.cleanup_lock.lock().await;
        if self.state.lock().await.disposed {
            return Err(StorageServiceError::Quitting);
        }
        self.run_cleanup(scope).await
    }

    /// Stop accepting scan results (window closed or app quitting).
    pub async fn dispose(&self) {
        self.state.lock().await.disposed = true;
    }

    /// Mark disposed and wait for any in-progress cleanup item to finish.
    pub async fn shutdown(&self) {
        self.state.lock().await.disposed = true;
        let _guard = self.cleanup_lock.lock().await;
    }

    async fn start_scan(&self) -> watch::Receiver<Option<StorageReport>> {
        let mut guard = self.state.lock().await;
        if let Some(rx) = &guard.in_flight {
            return rx.clone();
        }
        let started_at = self.deps.now_ms();
        if let Some(entry) = &mut guard.cached {
            entry.report.scan.status = StorageScanStatus::Scanning;
        }
        let (tx, rx) = watch::channel(None);
        guard.in_flight = Some(rx.clone());
        drop(guard);

        self.deps.broadcast(StorageBroadcastEvent { kind: StorageBroadcastKind::ScanStarted });

        let this = self.clone();
        tokio::spawn(async move {
            let result = this.run_scan_loop(started_at).await;
            let final_report = match result {
                Ok(report) => {
                    let mut guard = this.state.lock().await;
                    if !guard.disposed {
                        let scanned_at = report.scan.scanned_at.unwrap_or(started_at);
                        guard.cached = Some(CachedReport { report: report.clone(), scanned_at });
                    }
                    guard.in_flight = None;
                    report
                }
                Err(err) => {
                    this.deps.log_error("storage", "Aiden could not measure local storage.", &err);
                    let message = "Aiden could not finish measuring local storage. Try again.".to_owned();
                    let mut guard = this.state.lock().await;
                    let failed = match &guard.cached {
                        Some(entry) => {
                            let mut r = entry.report.clone();
                            r.scan.status = StorageScanStatus::Failed;
                            r.scan.error = Some(message);
                            r
                        }
                        None => empty_storage_report(StorageScanState {
                            status: StorageScanStatus::Failed,
                            scanned_at: Some(started_at),
                            error: Some(message),
                            truncated: false,
                        }),
                    };
                    if !guard.disposed {
                        guard.cached = Some(CachedReport { report: failed.clone(), scanned_at: started_at });
                    }
                    guard.in_flight = None;
                    failed
                }
            };
            tx.send_replace(Some(final_report));
            this.deps.broadcast(StorageBroadcastEvent { kind: StorageBroadcastKind::ScanFinished });
        });

        rx
    }

    async fn run_scan_loop(&self, _started_at: i64) -> Result<StorageReport, String> {
        loop {
            let seen = self.state.lock().await.generation;
            let report = self.run_scan().await?;
            let guard = self.state.lock().await;
            if guard.generation == seen || guard.disposed {
                return Ok(report);
            }
        }
    }

    async fn run_scan(&self) -> Result<StorageReport, String> {
        let started_at = self.deps.now_ms();
        let deps_clock = Arc::clone(&self.deps);
        let mut budget =
            create_storage_scan_budget(Some(self.deps.limits()), Some(Arc::new(move || deps_clock.now_ms())));
        let profile_root = self.deps.profile_root();

        let (workspaces_res, chats_res, pins, routines) = tokio::join!(
            self.deps.list_workspaces(),
            self.deps.list_chats(),
            self.read_pin_state(),
            self.read_routine_counts(),
        );
        let workspaces = workspaces_res?;
        let chats = chats_res?;

        let worktree_root = profile_root.join("worktrees");
        let images_dir = profile_root.join("chats").join("images");
        let partitions_dir = profile_root.join("Partitions");

        let managed: Vec<StorageWorkspace> = workspaces.into_iter().filter(|w| w.managed_worktree.is_some()).collect();
        let real_profile_root = tokio::fs::canonicalize(&profile_root).await.unwrap_or_else(|_| profile_root.clone());
        let real_worktree_root = real_profile_root.join("worktrees");

        let mut checks = Vec::with_capacity(managed.len());
        for ws in &managed {
            let (root, real_root) = (&worktree_root, &real_worktree_root);
            checks.push(async move {
                let tree = ws.managed_worktree.as_ref()?;
                let inside =
                    is_inside(root, &tree.worktree_path) && resolves_inside(real_root, &tree.worktree_path).await;
                inside.then(|| ws.clone())
            });
        }
        let measurable: Vec<StorageWorkspace> =
            at_most(RESOLVES_INSIDE_CONCURRENCY, checks).await.into_iter().flatten().collect();

        let mut worktree_bytes: HashMap<String, (u64, bool)> = HashMap::new();
        let mut image_sizes: HashMap<String, u64> = HashMap::new();
        let mut browser_cache_bytes = 0u64;

        let mut top_level: Vec<String> = Vec::new();
        if let Ok(mut rd) = tokio::fs::read_dir(&profile_root).await {
            while let Ok(Some(entry)) = rd.next_entry().await {
                if let Ok(name) = entry.file_name().into_string() {
                    top_level.push(name);
                }
            }
        }
        top_level.sort();

        let mut usage = Vec::new();
        let mut partial = false;
        for category in STORAGE_CATEGORY_IDS {
            for name in top_level.iter().filter(|entry| storage_category_for_entry(entry) == category) {
                let target = profile_root.join(name);
                if category == StorageCategoryId::Worktrees && target == worktree_root {
                    let (cat_usage, truncated) =
                        self.measure_worktree_root(&worktree_root, &measurable, &mut worktree_bytes, &mut budget).await;
                    partial |= truncated;
                    usage.push(cat_usage);
                    continue;
                }
                let mut on_file = |file_path: &Path, bytes: u64| {
                    if let Some(file_name) = file_path.file_name().and_then(|n| n.to_str())
                        && file_path.parent().and_then(Path::parent) == Some(images_dir.as_path())
                        && is_image_file_name(file_name)
                    {
                        image_sizes.insert(file_name.to_owned(), bytes);
                        return;
                    }
                    if is_browser_cache_file(&profile_root, &partitions_dir, file_path) {
                        browser_cache_bytes = browser_cache_bytes.saturating_add(bytes);
                    }
                };
                let measured = measure_path_bytes(
                    &target,
                    &mut budget,
                    MeasureOptions { exclude: None, on_file: Some(&mut on_file), depth_limit: None },
                )
                .await;
                partial |= measured.truncated;
                usage.push(StorageCategoryUsage {
                    id: category,
                    bytes: measured.bytes,
                    item_count: measured.files,
                    complete: Some(!measured.truncated),
                });
            }
        }

        let worktrees =
            self.describe_worktrees(&managed, &chats, &worktree_bytes, routines.as_ref(), &mut budget).await;
        let threads = self.describe_threads(&profile_root, &chats, &pins, &image_sizes, &mut budget).await;

        let scan = StorageScanState {
            status: StorageScanStatus::Ready,
            scanned_at: Some(started_at),
            error: None,
            truncated: budget.truncated() || partial,
        };
        Ok(assemble_storage_report(StorageReportInput {
            categories: order_categories(&usage),
            worktrees,
            threads,
            browser_cache_bytes,
            scan,
        }))
    }

    async fn measure_worktree_root(
        &self,
        worktree_root: &Path,
        managed: &[StorageWorkspace],
        into: &mut HashMap<String, (u64, bool)>,
        budget: &mut StorageScanBudget,
    ) -> (StorageCategoryUsage, bool) {
        let mut bytes = 0u64;
        let mut files = 0usize;
        let mut truncated = false;
        let mut exclude = HashSet::new();

        for ws in managed {
            let Some(tree) = &ws.managed_worktree else {
                continue;
            };
            exclude.insert(tree.worktree_path.clone());
            let measured = measure_path_bytes(&tree.worktree_path, budget, MeasureOptions::default()).await;
            into.insert(ws.id.clone(), (measured.bytes, !measured.truncated));
            bytes = bytes.saturating_add(measured.bytes);
            files = files.saturating_add(measured.files);
            truncated |= measured.truncated;
        }
        let rest = measure_path_bytes(
            worktree_root,
            budget,
            MeasureOptions { exclude: Some(&exclude), on_file: None, depth_limit: None },
        )
        .await;
        let partial = truncated || rest.truncated;
        (
            StorageCategoryUsage {
                id: StorageCategoryId::Worktrees,
                bytes: bytes.saturating_add(rest.bytes),
                item_count: files.saturating_add(rest.files),
                complete: Some(!partial),
            },
            partial,
        )
    }

    async fn describe_worktrees(
        &self,
        managed: &[StorageWorkspace],
        chats: &[StorageChatMeta],
        sizes: &HashMap<String, (u64, bool)>,
        routines: Option<&BTreeMap<String, usize>>,
        budget: &mut StorageScanBudget,
    ) -> Vec<StorageWorktreeView> {
        let mut last_chat_at: HashMap<&str, i64> = HashMap::new();
        for chat in chats {
            let Some(ws_id) = chat.workspace_id.as_deref() else {
                continue;
            };
            let entry = last_chat_at.entry(ws_id).or_insert(0);
            if chat.updated_at > *entry {
                *entry = chat.updated_at;
            }
        }
        let worktree_root = self.deps.profile_root().join("worktrees");
        // Every worktree is listed even when the walk ran out of time: its size is then a minimum,
        // and one Git was not asked about is kept as unchecked, not as a failed read.
        let git_states = self.scan_git_states(managed, budget).await;
        let mut views = Vec::with_capacity(managed.len());
        for (ws, (git_state, git_state_skipped)) in managed.iter().zip(git_states) {
            let Some(tree) = &ws.managed_worktree else {
                continue;
            };
            let (bytes, bytes_complete) =
                sizes.get(&ws.id).copied().unwrap_or_else(|| (0, !is_inside(&worktree_root, &tree.worktree_path)));
            let max_ts = ws.updated_at.max(ws.created_at).max(last_chat_at.get(ws.id.as_str()).copied().unwrap_or(0));
            let last_used_at = (max_ts > 0).then_some(max_ts);
            let active = chats
                .iter()
                .any(|c| c.workspace_id.as_deref() == Some(ws.id.as_str()) && self.deps.is_chat_busy(&c.id));
            views.push(classify_worktree(
                &StorageWorktreeFacts {
                    workspace_id: ws.id.clone(),
                    name: ws.name.clone(),
                    branch: tree.branch.clone(),
                    bytes,
                    bytes_complete,
                    last_used_at,
                    uncommitted: git_state.map_or(0, |g| g.uncommitted),
                    unpushed: git_state.map_or(0, |g| g.unpushed),
                    active,
                    terminal_open: self.deps.has_open_terminal(&ws.id),
                    changing: self.deps.is_workspace_changing(&ws.id),
                    git_state_known: git_state.is_some(),
                    git_state_skipped,
                    routine_count: routines.map(|m| m.get(&ws.id).copied().unwrap_or(0)),
                },
                self.deps.now_ms(),
            ));
        }
        views
    }

    /// Each worktree's Git state, and whether the scan stopped before Git was asked about it.
    async fn scan_git_states(
        &self,
        managed: &[StorageWorkspace],
        budget: &mut StorageScanBudget,
    ) -> Vec<(Option<WorktreeGitState>, bool)> {
        let skipped = vec![(None, true); managed.len()];
        if managed.is_empty() || budget.exhausted() {
            return skipped;
        }
        let targets = managed.iter().filter_map(|ws| ws.managed_worktree.as_ref()).map(Into::into).collect();
        let (cancel, cancelled) = watch::channel(false);
        let mut reading = self.deps.worktree_git_states(targets, cancelled);
        let (states, stopped) = tokio::select! {
            states = &mut reading => (states, false),
            () = tokio::time::sleep(Duration::from_millis(budget.remaining_ms())) => {
                budget.stop();
                cancel.send_replace(true);
                let Ok(states) = tokio::time::timeout(ABORT_SETTLE_GRACE, reading).await else { return skipped };
                (states, true)
            }
        };
        states.into_iter().map(|state| (state, stopped && state.is_none())).collect()
    }

    async fn describe_threads(
        &self,
        profile_root: &Path,
        chats: &[StorageChatMeta],
        pin_state: &ThreadPinState,
        image_sizes: &HashMap<String, u64>,
        budget: &mut StorageScanBudget,
    ) -> Vec<StorageThreadView> {
        let chats_dir = profile_root.join("chats");
        budget.spend_entries(chats.len());
        let budget = Mutex::new(budget);
        let transcript_bytes_left = Semaphore::new(MAX_CONCURRENT_TRANSCRIPT_BYTES);
        // One look at each transcript always happens; only reading it for its images waits for the
        // budget, so a chat keeps its real size when the scan stopped early.
        let mut reads = Vec::with_capacity(chats.len());
        for chat in chats {
            let transcript = chats_dir.join(format!("{}.json", chat.id));
            let (budget, left) = (&budget, &transcript_bytes_left);
            reads.push(async move {
                let meta = tokio::fs::symlink_metadata(&transcript).await.ok().filter(std::fs::Metadata::is_file);
                let size = meta.as_ref().map_or(0, std::fs::Metadata::len);
                let transcript_bytes = meta.as_ref().map_or(0, disk_bytes);
                if size == 0 {
                    return (chat, transcript_bytes, Some(HashSet::new()));
                }
                let mut hashes = None;
                if size <= MAX_TRANSCRIPT_ATTRIBUTION_BYTES as u64
                    && let Ok(_held) = left.acquire_many(size as u32).await
                    && !budget.lock().await.exhausted()
                {
                    let bytes = self.deps.read_transcript(&transcript, MAX_TRANSCRIPT_ATTRIBUTION_BYTES).await;
                    hashes = bytes.map(|bytes| image_hashes(&String::from_utf8_lossy(&bytes)));
                }
                (chat, transcript_bytes, hashes)
            });
        }
        let facts: Vec<(&StorageChatMeta, u64, Option<HashSet<String>>)> =
            at_most(THREAD_READ_CONCURRENCY, reads).await;
        let mut users: HashMap<String, usize> = HashMap::new();
        for hash in facts.iter().filter_map(|(_, _, hashes)| hashes.as_ref()).flatten() {
            *users.entry(hash.clone()).or_insert(0) += 1;
        }

        facts
            .into_iter()
            .map(|(chat, transcript_bytes, hashes)| {
                let mut bytes = transcript_bytes;
                if let Some(set) = &hashes {
                    for hash in set {
                        if users.get(hash).copied() == Some(1) {
                            bytes = bytes.saturating_add(image_sizes.get(hash).copied().unwrap_or(0));
                        }
                    }
                }
                let pinned = match pin_state {
                    ThreadPinState::Unknown => true,
                    ThreadPinState::Known(set) => set.contains(&chat.id),
                };
                classify_thread(
                    &StorageThreadFacts {
                        chat_id: chat.id.clone(),
                        title: chat.title.clone(),
                        bytes,
                        bytes_complete: hashes.is_some(),
                        image_count: hashes.as_ref().map_or(0, HashSet::len),
                        last_used_at: chat.updated_at,
                        active: self.deps.is_chat_busy(&chat.id),
                        pinned,
                        owned: chat.owned,
                    },
                    self.deps.now_ms(),
                )
            })
            .collect()
    }

    async fn read_git_state(&self, tree: &StorageManagedWorktree) -> Option<WorktreeGitState> {
        self.deps.worktree_git_state(&tree.repository_path, &tree.worktree_path, &tree.branch).await.ok()
    }

    async fn read_pin_state(&self) -> ThreadPinState {
        match self.deps.pinned_chat_ids().await {
            Ok(pinned) => ThreadPinState::Known(pinned),
            Err(err) => {
                self.deps.log_error("storage", "Aiden could not read Inbox pins for cleanup.", &err);
                ThreadPinState::Unknown
            }
        }
    }

    async fn read_routine_counts(&self) -> Option<BTreeMap<String, usize>> {
        match self.deps.scheduled_task_workspace_ids().await {
            Ok(ids) => {
                let mut counts = BTreeMap::new();
                for id in ids {
                    *counts.entry(id).or_insert(0) += 1;
                }
                Some(counts)
            }
            Err(err) => {
                self.deps.log_error("storage", "Aiden could not read scheduled tasks for cleanup.", &err);
                None
            }
        }
    }

    async fn fresh_report(&self) -> StorageReport {
        {
            let guard = self.state.lock().await;
            if let Some(entry) = &guard.cached {
                let stale = (self.deps.now_ms() - entry.scanned_at) >= STORAGE_SCAN_STALE_MS;
                if !stale && entry.report.scan.status == StorageScanStatus::Ready {
                    return entry.report.clone();
                }
            }
        }
        self.refresh().await
    }

    /// Re-read one worktree's live Git state, scheduled tasks and activity right before removal.
    ///
    /// Like the TS port, a workspace or chat list that cannot be read aborts the
    /// whole cleanup instead of guessing (an empty chat list would hide a busy chat).
    async fn live_worktree_protection(&self, worktree: &StorageWorktreeView) -> Result<LiveCheck, StorageServiceError> {
        let workspaces = self.deps.list_workspaces().await.map_err(StorageServiceError::Other)?;
        let Some(ws) = workspaces.into_iter().find(|e| e.id == worktree.workspace_id) else {
            return Ok(LiveCheck::Gone);
        };
        let Some(tree) = ws.managed_worktree else {
            return Ok(LiveCheck::Gone);
        };
        let (git_state, routines, chats_res) =
            tokio::join!(self.read_git_state(&tree), self.read_routine_counts(), self.deps.list_chats(),);
        let chats = chats_res.map_err(StorageServiceError::Other)?;
        let active = chats.iter().any(|c| {
            c.workspace_id.as_deref() == Some(worktree.workspace_id.as_str()) && self.deps.is_chat_busy(&c.id)
        });
        match recheck_worktree_removal(&StorageWorktreeFacts {
            workspace_id: worktree.workspace_id.clone(),
            name: worktree.name.clone(),
            branch: worktree.branch.clone(),
            bytes: worktree.bytes,
            bytes_complete: worktree.bytes_complete,
            last_used_at: worktree.last_used_at,
            uncommitted: git_state.map_or(0, |g| g.uncommitted),
            unpushed: git_state.map_or(0, |g| g.unpushed),
            active,
            terminal_open: self.deps.has_open_terminal(&worktree.workspace_id),
            changing: self.deps.is_workspace_changing(&worktree.workspace_id),
            git_state_known: git_state.is_some(),
            git_state_skipped: false,
            routine_count: routines.map(|m| m.get(&worktree.workspace_id).copied().unwrap_or(0)),
        }) {
            Some(reason) => Ok(LiveCheck::Protected(reason)),
            None => Ok(LiveCheck::Safe),
        }
    }

    /// Re-read one chat's pin, owner and activity right before deleting it.
    async fn live_thread_protection(&self, chat_id: &str) -> Result<LiveCheck, StorageServiceError> {
        let (pins, chats_res) = tokio::join!(self.read_pin_state(), self.deps.list_chats());
        let chats = chats_res.map_err(StorageServiceError::Other)?;
        let Some(chat) = chats.into_iter().find(|e| e.id == chat_id) else {
            return Ok(LiveCheck::Gone);
        };
        let pinned = match pins {
            ThreadPinState::Unknown => true,
            ThreadPinState::Known(set) => set.contains(chat_id),
        };
        match thread_protection_reason(self.deps.is_chat_busy(chat_id), pinned, chat.owned) {
            Some(reason) => Ok(LiveCheck::Protected(reason)),
            None => Ok(LiveCheck::Safe),
        }
    }

    async fn bytes_freed_by_clear(&self, plan: &StorageCleanupPreview) -> u64 {
        let disposed = {
            let mut guard = self.state.lock().await;
            guard.generation += 1;
            guard.cached = None;
            guard.disposed
        };
        if disposed {
            return 0;
        }
        let after = self.refresh().await;
        if after.scan.status != StorageScanStatus::Ready {
            return 0;
        }
        let logs = plan.action == StorageCleanupAction::ClearLogs;
        let cat_id = if logs { StorageCategoryId::Logs } else { StorageCategoryId::Browser };
        let category = after.categories.iter().find(|e| e.id == cat_id);
        if category.is_some_and(|c| c.complete == Some(false)) {
            return 0;
        }
        let left = if logs { category.map_or(0, |c| c.bytes) } else { after.browser_cache_bytes };
        plan.total_bytes.saturating_sub(left)
    }

    async fn run_cleanup(&self, scope: &StorageCleanupScope) -> Result<StorageCleanupResult, StorageServiceError> {
        let target_ids: Option<Vec<String>> = scope.target_ids.as_ref().map(|ids| {
            let mut seen = HashSet::new();
            ids.iter().filter(|id| seen.insert((*id).clone())).cloned().collect()
        });
        if scope.action == StorageCleanupAction::DeleteThreads && target_ids.as_ref().map_or(0, Vec::len) != 1 {
            return Err(StorageServiceError::InvalidRequest("Chats are deleted one at a time.".to_owned()));
        }
        if scope.action == StorageCleanupAction::RemoveWorktrees && target_ids.as_ref().is_none_or(Vec::is_empty) {
            return Err(StorageServiceError::InvalidRequest(
                "Worktrees are removed only from a reviewed list.".to_owned(),
            ));
        }

        let plan = self
            .preview(&StorageCleanupScope {
                action: scope.action,
                inactive_days: clamp_days(scope.inactive_days),
                target_ids: target_ids.clone(),
            })
            .await;

        let mut removed: Vec<StorageItem> = Vec::new();
        let mut failed: Vec<StorageCleanupFailure> = Vec::new();
        let mut skipped: Vec<StorageCleanupSkipped> = plan.skipped.clone();

        if matches!(plan.action, StorageCleanupAction::ClearLogs | StorageCleanupAction::ClearBrowserCache) {
            if plan.items.is_empty() {
                return Ok(self.finish_cleanup(removed, skipped, failed).await);
            }
            let logs = plan.action == StorageCleanupAction::ClearLogs;
            let clear_res = if logs { self.deps.clear_logs().await } else { self.deps.clear_browser_cache().await };
            match clear_res {
                Ok(()) => removed.extend(plan.items.iter().cloned()),
                Err(err) => {
                    let reason = if logs {
                        "Aiden could not clear its logs."
                    } else {
                        "Aiden could not clear the browser cache."
                    };
                    self.deps.log_error("storage", reason, &err);
                    if let Some(first) = plan.items.first() {
                        failed.push(StorageCleanupFailure {
                            id: first.id.clone(),
                            label: first.label.clone(),
                            reason: reason.to_owned(),
                        });
                    }
                }
            }
            let freed_bytes = self.bytes_freed_by_clear(&plan).await;
            return Ok(StorageCleanupResult { removed, skipped, failed, freed_bytes });
        }

        let planned: HashSet<String> =
            plan.items.iter().map(|e| e.id.clone()).chain(plan.skipped.iter().map(|e| e.id.clone())).collect();
        for id in target_ids.as_deref().unwrap_or(&[]) {
            if !planned.contains(id) {
                failed.push(StorageCleanupFailure {
                    id: id.clone(),
                    label: if plan.action == StorageCleanupAction::RemoveWorktrees {
                        "This worktree".to_owned()
                    } else {
                        "This chat".to_owned()
                    },
                    reason: ALREADY_GONE.to_owned(),
                });
            }
        }

        for item in &plan.items {
            let live = if item.kind == StorageItemKind::Worktree {
                let report = self.fresh_report().await;
                match report.worktrees.iter().find(|e| e.workspace_id == item.id) {
                    Some(wt) => self.live_worktree_protection(wt).await?,
                    None => LiveCheck::Gone,
                }
            } else {
                self.live_thread_protection(&item.id).await?
            };

            match live {
                LiveCheck::Gone => {
                    failed.push(StorageCleanupFailure {
                        id: item.id.clone(),
                        label: item.label.clone(),
                        reason: ALREADY_GONE.to_owned(),
                    });
                    continue;
                }
                LiveCheck::Protected(reason) => {
                    skipped.push(StorageCleanupSkipped {
                        id: item.id.clone(),
                        label: item.label.clone(),
                        reason: reason.as_str().to_owned(),
                        bytes: item.bytes,
                    });
                    continue;
                }
                LiveCheck::Safe => {}
            }

            if self.state.lock().await.disposed {
                failed.push(StorageCleanupFailure {
                    id: item.id.clone(),
                    label: item.label.clone(),
                    reason: "Aiden was quitting, so this was left in place.".to_owned(),
                });
                continue;
            }

            let op_res = if item.kind == StorageItemKind::Worktree {
                // A chat list that cannot be read fails this item (TS: inside the try).
                let chats = match self.deps.list_chats().await {
                    Ok(chats) => chats,
                    Err(err) => {
                        let fallback = "Aiden could not remove this worktree.";
                        self.deps.log_error("storage", fallback, &err);
                        failed.push(StorageCleanupFailure {
                            id: item.id.clone(),
                            label: item.label.clone(),
                            reason: if err.is_empty() { fallback.to_owned() } else { err },
                        });
                        continue;
                    }
                };
                let deps = Arc::clone(&self.deps);
                let ws_id = item.id.clone();
                let check = move || {
                    if chats
                        .iter()
                        .any(|c| c.workspace_id.as_deref() == Some(ws_id.as_str()) && deps.is_chat_busy(&c.id))
                    {
                        return Err(StorageItemInUseError::new(StorageProtectionReason::Active));
                    }
                    if deps.has_open_terminal(&ws_id) {
                        return Err(StorageItemInUseError::new(StorageProtectionReason::Terminal));
                    }
                    if deps.is_workspace_changing(&ws_id) {
                        return Err(StorageItemInUseError::new(StorageProtectionReason::Changing));
                    }
                    Ok(())
                };
                self.deps.remove_worktree(&item.id, &check).await
            } else {
                let deps = Arc::clone(&self.deps);
                let chat_id = item.id.clone();
                let check = move || {
                    if deps.is_chat_busy(&chat_id) {
                        return Err(StorageItemInUseError::new(StorageProtectionReason::Active));
                    }
                    Ok(())
                };
                self.deps.remove_chat(&item.id, &check).await
            };

            match op_res {
                Ok(()) => removed.push(item.clone()),
                Err(StorageServiceError::InUse(err)) => {
                    skipped.push(StorageCleanupSkipped {
                        id: item.id.clone(),
                        label: item.label.clone(),
                        reason: err.reason.as_str().to_owned(),
                        bytes: item.bytes,
                    });
                }
                Err(err) => {
                    let fallback = if item.kind == StorageItemKind::Worktree {
                        "Aiden could not remove this worktree."
                    } else {
                        "Aiden could not delete this chat."
                    };
                    let msg = err.to_string();
                    self.deps.log_error("storage", fallback, &msg);
                    failed.push(StorageCleanupFailure {
                        id: item.id.clone(),
                        label: item.label.clone(),
                        reason: if msg.is_empty() { fallback.to_owned() } else { msg },
                    });
                }
            }
        }

        Ok(self.finish_cleanup(removed, skipped, failed).await)
    }

    async fn finish_cleanup(
        &self,
        removed: Vec<StorageItem>,
        skipped: Vec<StorageCleanupSkipped>,
        failed: Vec<StorageCleanupFailure>,
    ) -> StorageCleanupResult {
        let disposed = {
            let mut guard = self.state.lock().await;
            guard.generation += 1;
            guard.cached = None;
            guard.disposed
        };
        if !disposed {
            let _ = self.start_scan().await;
        }
        let freed_bytes = removed.iter().fold(0u64, |acc, item| acc.saturating_add(item.bytes));
        StorageCleanupResult { removed, skipped, failed, freed_bytes }
    }
}

fn clamp_days(value: u32) -> StorageInactiveDays {
    if STORAGE_INACTIVE_DAYS.contains(&value) { value } else { DEFAULT_STORAGE_INACTIVE_DAYS }
}

/// Whether `candidate` lies strictly below `root`, compared lexically after
/// normalising `.` and `..` the way Node's `path.relative` does.
fn is_inside(root: &Path, candidate: &Path) -> bool {
    let root = normalize_lexically(root);
    let candidate = normalize_lexically(candidate);
    candidate.strip_prefix(&root).is_ok_and(|rel| rel.components().next().is_some())
}

/// Resolve `.` and `..` components without touching the filesystem.
fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push(component);
                }
            }
            other => out.push(other),
        }
    }
    out
}

async fn resolves_inside(real_root: &Path, candidate: &Path) -> bool {
    match tokio::fs::canonicalize(candidate).await {
        Ok(real_candidate) => is_inside(real_root, &real_candidate),
        Err(_) => true,
    }
}

fn is_browser_cache_file(profile_root: &Path, partitions_dir: &Path, file_path: &Path) -> bool {
    if let Ok(rel) = file_path.strip_prefix(partitions_dir) {
        let parts: Vec<&str> = rel.components().filter_map(|c| c.as_os_str().to_str()).collect();
        return parts.len() >= 3
            && aiden_browser_partition_name(parts[0]).is_some()
            && is_browser_cache_directory_name(parts[1]);
    }
    if let Ok(rel) = file_path.strip_prefix(profile_root) {
        let parts: Vec<&str> = rel.components().filter_map(|c| c.as_os_str().to_str()).collect();
        return parts.len() >= 2 && is_browser_cache_directory_name(parts[0]);
    }
    false
}

fn is_image_file_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The picture hashes one transcript names.
pub fn image_hashes(transcript: &str) -> HashSet<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(r#""sha256"\s*:\s*"([0-9a-f]{64})""#).expect("valid sha256 regex")
    });
    re.captures_iter(transcript).filter_map(|cap| cap.get(1).map(|m| m.as_str().to_owned())).collect()
}
