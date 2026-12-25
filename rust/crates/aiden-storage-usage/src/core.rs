//! Desktop Settings → Storage: budgeted filesystem walk, category ordering, and cleanup planning.
//!
//! 1:1 port of `main/services/storage-usage-core.ts`.

use std::collections::HashSet;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use futures_util::StreamExt as _;

use crate::shared::{
    STORAGE_CATEGORY_IDS, StorageCategoryId, StorageCategoryUsage, StorageCleanupAction, StorageCleanupPreview,
    StorageCleanupRequest, StorageCleanupSkipped, StorageInactiveDays, StorageItem, StorageItemKind,
    StorageProtectionReason, StorageReport, StorageThreadView, StorageWorktreeFacts, StorageWorktreeView,
    storage_inactive_cutoff, worktree_protection_reason,
};

/// Limits for one background scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageScanBudgetLimits {
    pub max_entries: usize,
    pub max_duration_ms: i64,
}

/// Defaults for one background scan.
pub const DEFAULT_STORAGE_SCAN_LIMITS: StorageScanBudgetLimits =
    StorageScanBudgetLimits { max_entries: 1_000_000, max_duration_ms: 20_000 };

/// A shared, monotonic budget so several measurements cannot exceed the scan's cost.
pub struct StorageScanBudget {
    limits: StorageScanBudgetLimits,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    started_at: i64,
    linked: HashSet<(u64, u64)>,
    entries: usize,
    truncated: bool,
}

impl StorageScanBudget {
    /// Entries visited so far across every measurement.
    pub const fn entries(&self) -> usize {
        self.entries
    }

    /// Whether the budget has been exhausted.
    pub const fn truncated(&self) -> bool {
        self.truncated
    }

    /// True once the caller should stop walking (time or entry limit).
    pub fn exhausted(&mut self) -> bool {
        if !self.truncated && ((self.now)() - self.started_at) >= self.limits.max_duration_ms {
            self.truncated = true;
        }
        self.truncated
    }

    /// Stop here: what is left stays unread.
    pub const fn stop(&mut self) {
        self.truncated = true;
    }

    /// Milliseconds left of the time limit; 0 once stopped.
    pub fn remaining_ms(&self) -> u64 {
        if self.truncated {
            return 0;
        }
        let elapsed = ((self.now)() - self.started_at).max(0);
        u64::try_from(self.limits.max_duration_ms - elapsed).unwrap_or(0)
    }

    /// Record visiting `count` entries.
    pub fn spend_entries(&mut self, count: usize) {
        self.entries = self.entries.saturating_add(count);
        if self.entries > self.limits.max_entries {
            self.truncated = true;
        }
    }

    /// Whether this file's bytes still need counting (each hard-linked file counted once).
    pub fn first_sighting(&mut self, meta: &Metadata) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() <= 1 {
                return true;
            }
            self.linked.insert((meta.dev(), meta.ino()))
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            true
        }
    }
}

/// Create a scan budget with optional limits and clock.
pub fn create_storage_scan_budget(
    limits: Option<StorageScanBudgetLimits>,
    now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
) -> StorageScanBudget {
    let limits = limits.unwrap_or(DEFAULT_STORAGE_SCAN_LIMITS);
    let now = now.unwrap_or_else(|| {
        let clock = SystemClock::new();
        Arc::new(move || clock.now_ms())
    });
    let started_at = now();
    StorageScanBudget { limits, now, started_at, linked: HashSet::new(), entries: 0, truncated: false }
}

/// Space a file takes on disk (allocated 512-byte blocks on Unix; apparent size on Windows).
pub fn disk_bytes(meta: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks().saturating_mul(512)
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

/// Result of measuring a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MeasuredPath {
    pub bytes: u64,
    pub files: usize,
    pub truncated: bool,
}

/// Callback invoked for each measured file during [`measure_path_bytes`].
pub type OnMeasuredFile<'a> = &'a mut (dyn FnMut(&Path, u64) + Send);

/// Options for [`measure_path_bytes`].
#[derive(Default)]
pub struct MeasureOptions<'a> {
    pub exclude: Option<&'a HashSet<PathBuf>>,
    pub on_file: Option<OnMeasuredFile<'a>>,
    pub depth_limit: Option<usize>,
}

/// Folders read at a time.
const DIRECTORY_CONCURRENCY: usize = 16;

/// What one folder holds.
#[derive(Default)]
struct Listing {
    /// Entries seen, of any kind.
    seen: usize,
    directories: Vec<PathBuf>,
    files: Vec<(PathBuf, Metadata)>,
    /// Something could not be read, or the reading stopped early.
    partial: bool,
}

/// Lists `directory` and measures its files, for at most `left` and `most` entries. `None` when it
/// cannot be opened. Symlinks are never followed.
fn list(directory: &Path, left: &(SystemClock, Duration), most: usize) -> Option<Listing> {
    let mut listing = Listing::default();
    for entry in std::fs::read_dir(directory).ok()? {
        let Ok(entry) = entry else {
            listing.partial = true;
            break;
        };
        listing.seen += 1;
        if listing.seen > most || left.0.monotonic() >= left.1 {
            listing.partial = true;
            break;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => listing.directories.push(entry.path()),
            Ok(kind) if kind.is_file() => match std::fs::symlink_metadata(entry.path()) {
                Ok(meta) if meta.is_file() => listing.files.push((entry.path(), meta)),
                Ok(_) => {}
                Err(_) => listing.partial = true,
            },
            Ok(_) => {}
            Err(_) => listing.partial = true,
        }
    }
    listing.directories.sort_unstable();
    listing.files.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    Some(listing)
}

/// Measure disk space under `target`, counting regular files only and never following symlinks.
pub async fn measure_path_bytes(
    target: &Path,
    budget: &mut StorageScanBudget,
    mut options: MeasureOptions<'_>,
) -> MeasuredPath {
    let depth_limit = options.depth_limit.unwrap_or(24);
    if budget.exhausted() {
        return MeasuredPath { bytes: 0, files: 0, truncated: true };
    }
    let Ok(meta) = tokio::fs::symlink_metadata(target).await else {
        return MeasuredPath::default();
    };
    let mut measured = MeasuredPath::default();
    let mut count = |budget: &mut StorageScanBudget, path: &Path, meta: &Metadata, measured: &mut MeasuredPath| {
        measured.files += 1;
        if budget.first_sighting(meta) {
            let bytes = disk_bytes(meta);
            measured.bytes = measured.bytes.saturating_add(bytes);
            if let Some(on_file) = options.on_file.as_deref_mut() {
                on_file(path, bytes);
            }
        }
    };
    if meta.is_file() {
        budget.spend_entries(1);
        count(budget, target, &meta, &mut measured);
        return measured;
    }
    if !meta.is_dir() {
        return measured;
    }

    let mut waiting = vec![(target.to_path_buf(), 0usize)];
    while !waiting.is_empty() {
        if budget.exhausted() {
            measured.truncated = true;
            break;
        }
        let left = Arc::new((SystemClock::new(), Duration::from_millis(budget.remaining_ms())));
        let most = budget.limits.max_entries.saturating_sub(budget.entries);
        let batch = waiting.split_off(waiting.len().saturating_sub(DIRECTORY_CONCURRENCY));
        let mut listings = futures_util::stream::iter(batch)
            .map(|(directory, depth)| {
                let left = Arc::clone(&left);
                async move {
                    let listing = tokio::task::spawn_blocking(move || list(&directory, &left, most)).await;
                    (depth, listing.ok().flatten())
                }
            })
            .buffered(DIRECTORY_CONCURRENCY);
        while let Some((depth, listing)) = listings.next().await {
            let Some(listing) = listing else {
                measured.truncated = true;
                continue;
            };
            measured.truncated |= listing.partial;
            budget.spend_entries(listing.seen);
            for (path, meta) in &listing.files {
                if budget.exhausted() {
                    measured.truncated = true;
                    return measured;
                }
                count(budget, path, meta, &mut measured);
            }
            for directory in listing.directories {
                if options.exclude.is_some_and(|excluded| excluded.contains(&directory)) {
                    continue;
                }
                if depth < depth_limit {
                    waiting.push((directory, depth + 1));
                } else {
                    measured.truncated = true;
                }
            }
        }
    }
    measured
}

/// Selection options for worktree or thread cleanup planning.
#[derive(Debug, Clone)]
pub struct CleanupSelection<'a> {
    pub inactive_days: StorageInactiveDays,
    pub now_ms: i64,
    pub target_ids: Option<&'a [String]>,
}

fn is_selected(id: &str, target_ids: Option<&[String]>) -> bool {
    match target_ids {
        None => true,
        Some(ids) => ids.iter().any(|candidate| candidate == id),
    }
}

fn make_preview(
    action: StorageCleanupAction,
    inactive_days: StorageInactiveDays,
    items: Vec<StorageItem>,
    skipped: Vec<StorageCleanupSkipped>,
) -> StorageCleanupPreview {
    let total_bytes = items.iter().fold(0u64, |acc, item| acc.saturating_add(item.bytes));
    let total_complete = items.iter().all(|item| item.bytes_complete != Some(false));
    StorageCleanupPreview { action, inactive_days, items, skipped, total_bytes, total_complete }
}

/// Plan worktree cleanup; protected worktrees are always skipped.
pub fn plan_worktree_cleanup(
    worktrees: &[StorageWorktreeView],
    selection: &CleanupSelection<'_>,
) -> StorageCleanupPreview {
    let cutoff = storage_inactive_cutoff(selection.inactive_days, selection.now_ms);
    let explicitly_chosen = selection.target_ids.is_some();
    let mut items = Vec::new();
    let mut skipped = Vec::new();

    for worktree in worktrees {
        if !is_selected(&worktree.workspace_id, selection.target_ids) {
            continue;
        }
        if worktree.protected {
            skipped.push(StorageCleanupSkipped {
                id: worktree.workspace_id.clone(),
                label: worktree.name.clone(),
                reason: worktree.protection_reason.unwrap_or(StorageProtectionReason::Active).as_str().to_owned(),
                bytes: worktree.bytes,
            });
            continue;
        }
        if !explicitly_chosen && worktree.last_used_at.is_none_or(|t| t > cutoff) {
            continue;
        }
        items.push(StorageItem {
            id: worktree.workspace_id.clone(),
            kind: StorageItemKind::Worktree,
            label: worktree.name.clone(),
            detail: Some(worktree.branch.clone()),
            bytes: worktree.bytes,
            bytes_complete: Some(worktree.bytes_complete),
        });
    }

    make_preview(StorageCleanupAction::RemoveWorktrees, selection.inactive_days, items, skipped)
}

/// Plan thread cleanup; without explicit target ids nothing is offered.
pub fn plan_thread_cleanup(threads: &[StorageThreadView], selection: &CleanupSelection<'_>) -> StorageCleanupPreview {
    let mut items = Vec::new();
    let mut skipped = Vec::new();
    let targets = selection.target_ids.unwrap_or(&[]);

    for thread in threads {
        if !targets.iter().any(|id| id == &thread.chat_id) {
            continue;
        }
        if thread.protected {
            skipped.push(StorageCleanupSkipped {
                id: thread.chat_id.clone(),
                label: thread.title.clone(),
                reason: thread.protection_reason.unwrap_or(StorageProtectionReason::Active).as_str().to_owned(),
                bytes: thread.bytes,
            });
            continue;
        }
        items.push(StorageItem {
            id: thread.chat_id.clone(),
            kind: StorageItemKind::Thread,
            label: thread.title.clone(),
            detail: None,
            bytes: thread.bytes,
            bytes_complete: Some(thread.bytes_complete),
        });
    }

    make_preview(StorageCleanupAction::DeleteThreads, selection.inactive_days, items, skipped)
}

/// Plan log cleanup.
pub fn plan_log_cleanup(
    inactive_days: StorageInactiveDays,
    bytes: u64,
    files: usize,
    complete: bool,
) -> StorageCleanupPreview {
    let items = if files == 0 {
        Vec::new()
    } else {
        vec![StorageItem {
            id: "logs".to_owned(),
            kind: StorageItemKind::Logs,
            label: "Logs and diagnostics".to_owned(),
            detail: Some(if files == 1 { "1 file".to_owned() } else { format!("{files} files") }),
            bytes,
            bytes_complete: Some(complete),
        }]
    };
    make_preview(StorageCleanupAction::ClearLogs, inactive_days, items, Vec::new())
}

/// Plan browser cache cleanup.
pub fn plan_browser_cache_cleanup(
    inactive_days: StorageInactiveDays,
    cache_bytes: u64,
    complete: bool,
) -> StorageCleanupPreview {
    let items = if cache_bytes == 0 {
        Vec::new()
    } else {
        vec![StorageItem {
            id: "browser-cache".to_owned(),
            kind: StorageItemKind::BrowserCache,
            label: "Cached pages and files".to_owned(),
            detail: None,
            bytes: cache_bytes,
            bytes_complete: Some(complete),
        }]
    };
    make_preview(StorageCleanupAction::ClearBrowserCache, inactive_days, items, Vec::new())
}

/// Build the preview for any action from an already-scanned report.
pub fn plan_storage_cleanup(
    request: &StorageCleanupRequest,
    report: &StorageReport,
    now_ms: i64,
) -> StorageCleanupPreview {
    let selection =
        CleanupSelection { inactive_days: request.inactive_days, now_ms, target_ids: request.target_ids.as_deref() };
    match request.action {
        StorageCleanupAction::RemoveWorktrees => plan_worktree_cleanup(&report.worktrees, &selection),
        StorageCleanupAction::DeleteThreads => plan_thread_cleanup(&report.threads, &selection),
        StorageCleanupAction::ClearBrowserCache => {
            let browser = report.categories.iter().find(|c| c.id == StorageCategoryId::Browser);
            let complete = browser.is_none_or(|c| c.complete != Some(false));
            plan_browser_cache_cleanup(request.inactive_days, report.browser_cache_bytes, complete)
        }
        StorageCleanupAction::ClearLogs => {
            let logs = report.categories.iter().find(|c| c.id == StorageCategoryId::Logs);
            plan_log_cleanup(
                request.inactive_days,
                logs.map_or(0, |c| c.bytes),
                logs.map_or(0, |c| c.item_count),
                logs.is_none_or(|c| c.complete != Some(false)),
            )
        }
    }
}

/// Re-check one worktree against live facts immediately before removal.
pub fn recheck_worktree_removal(facts: &StorageWorktreeFacts) -> Option<StorageProtectionReason> {
    worktree_protection_reason(facts)
}

/// Force every category into the report in scan order, filling gaps with zero.
pub fn order_categories(usage: &[StorageCategoryUsage]) -> Vec<StorageCategoryUsage> {
    STORAGE_CATEGORY_IDS
        .into_iter()
        .map(|id| {
            let mut bytes = 0u64;
            let mut item_count = 0usize;
            let mut complete = true;
            for entry in usage.iter().filter(|entry| entry.id == id) {
                bytes = bytes.saturating_add(entry.bytes);
                item_count = item_count.saturating_add(entry.item_count);
                if entry.complete == Some(false) {
                    complete = false;
                }
            }
            StorageCategoryUsage { id, bytes, item_count, complete: Some(complete) }
        })
        .collect()
}
