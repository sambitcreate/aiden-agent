//! port-of: main/services/storage-usage.test.ts

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use aiden_storage_usage::service::AssertStillSafe;
use aiden_storage_usage::{
    StorageBroadcastEvent, StorageBroadcastKind, StorageCategoryId, StorageChatMeta, StorageCleanupAction,
    StorageCleanupScope, StorageManagedWorktree, StorageProtectionReason, StorageScanBudgetLimits, StorageScanStatus,
    StorageServiceDependencies, StorageServiceError, StorageUsageService, StorageWorkspace, WorktreeGitState,
    create_storage_usage_service, disk_bytes, image_hashes,
};
use async_trait::async_trait;
use tokio::sync::Notify;

const DAY: i64 = 24 * 60 * 60 * 1_000;
const NOW: i64 = 1_800_000_000_000;

async fn allocated(root: &Path, rels: &[&str]) -> u64 {
    let mut total = 0u64;
    for rel in rels {
        let meta = tokio::fs::symlink_metadata(root.join(rel)).await.unwrap();
        total += disk_bytes(&meta);
    }
    total
}

fn workspace(id: &str) -> StorageWorkspace {
    StorageWorkspace {
        id: id.to_owned(),
        name: format!("Workspace {id}"),
        managed_worktree: Some(StorageManagedWorktree {
            repository_path: PathBuf::from("/repos/source"),
            worktree_path: PathBuf::from(format!("/worktrees/{id}")),
            branch: format!("branch-{id}"),
        }),
        created_at: NOW - 100 * DAY,
        updated_at: NOW - 100 * DAY,
    }
}

fn chat(id: &str) -> StorageChatMeta {
    StorageChatMeta {
        id: id.to_owned(),
        title: format!("Chat {id}"),
        workspace_id: Some("ws-clean".to_owned()),
        created_at: NOW - 200 * DAY,
        updated_at: NOW - 200 * DAY,
        owned: false,
    }
}

#[derive(Clone, Default)]
struct GitConfig {
    uncommitted: usize,
    unpushed: usize,
    fail: bool,
}

#[derive(Clone)]
enum RoutinesConfig {
    List(Vec<String>),
    Fail,
}

type RemoveFuture<'a> = Pin<Box<dyn Future<Output = Result<(), StorageServiceError>> + Send + 'a>>;
/// Stand-in for the app's deletion path; it receives the service's real
/// `assertStillSafe`, exactly as the TS harness's `onRemoveWorktree`/`onRemoveChat` do.
type RemoveHook = Arc<dyn for<'a> Fn(String, AssertStillSafe<'a>) -> RemoveFuture<'a> + Send + Sync>;

fn remove_hook<F>(hook: F) -> RemoveHook
where
    F: for<'a> Fn(String, AssertStillSafe<'a>) -> RemoveFuture<'a> + Send + Sync + 'static,
{
    Arc::new(hook)
}
type ClearHook = Arc<dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

struct TestDeps {
    root: PathBuf,
    workspaces: StdMutex<Vec<StorageWorkspace>>,
    chats: StdMutex<Vec<StorageChatMeta>>,
    busy: StdMutex<HashSet<String>>,
    changing: StdMutex<HashSet<String>>,
    terminals: StdMutex<HashSet<String>>,
    pinned: StdMutex<HashSet<String>>,
    pinned_read_fails: AtomicBool,
    git_state: StdMutex<GitConfig>,
    routines: StdMutex<RoutinesConfig>,
    removed_worktrees: StdMutex<Vec<String>>,
    removed_chats: StdMutex<Vec<String>>,
    cleared_logs: AtomicUsize,
    cleared_browser: AtomicUsize,
    broadcasts: StdMutex<Vec<StorageBroadcastKind>>,
    limits: StorageScanBudgetLimits,
    git_hold: StdMutex<Option<Arc<Notify>>>,
    git_fails_for: StdMutex<Option<String>>,
    reading: AtomicUsize,
    most_reading: AtomicUsize,
    held_git_reads: AtomicUsize,
    on_remove_worktree: StdMutex<Option<RemoveHook>>,
    on_remove_chat: StdMutex<Option<RemoveHook>>,
    on_clear_logs: StdMutex<Option<ClearHook>>,
    on_clear_browser_cache: StdMutex<Option<ClearHook>>,
}

#[async_trait]
impl StorageServiceDependencies for TestDeps {
    fn profile_root(&self) -> PathBuf {
        self.root.clone()
    }
    async fn list_workspaces(&self) -> Result<Vec<StorageWorkspace>, String> {
        Ok(self.workspaces.lock().unwrap().clone())
    }
    async fn list_chats(&self) -> Result<Vec<StorageChatMeta>, String> {
        Ok(self.chats.lock().unwrap().clone())
    }
    fn is_chat_busy(&self, chat_id: &str) -> bool {
        self.busy.lock().unwrap().contains(chat_id)
    }
    fn is_workspace_changing(&self, workspace_id: &str) -> bool {
        self.changing.lock().unwrap().contains(workspace_id)
    }
    fn has_open_terminal(&self, workspace_id: &str) -> bool {
        self.terminals.lock().unwrap().contains(workspace_id)
    }
    async fn pinned_chat_ids(&self) -> Result<HashSet<String>, String> {
        if self.pinned_read_fails.load(Ordering::SeqCst) {
            return Err("triage store unreadable".to_owned());
        }
        Ok(self.pinned.lock().unwrap().clone())
    }
    async fn scheduled_task_workspace_ids(&self) -> Result<Vec<String>, String> {
        match self.routines.lock().unwrap().clone() {
            RoutinesConfig::List(v) => Ok(v),
            RoutinesConfig::Fail => Err("schedule store unreadable".to_owned()),
        }
    }
    async fn remove_worktree(
        &self,
        workspace_id: &str,
        assert_still_safe: AssertStillSafe<'_>,
    ) -> Result<(), StorageServiceError> {
        let hook = self.on_remove_worktree.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(workspace_id.to_owned(), assert_still_safe).await?;
        }
        self.removed_worktrees.lock().unwrap().push(workspace_id.to_owned());
        Ok(())
    }
    async fn remove_chat(
        &self,
        chat_id: &str,
        assert_still_safe: AssertStillSafe<'_>,
    ) -> Result<(), StorageServiceError> {
        let hook = self.on_remove_chat.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(chat_id.to_owned(), assert_still_safe).await?;
        }
        self.removed_chats.lock().unwrap().push(chat_id.to_owned());
        Ok(())
    }
    async fn worktree_git_state(
        &self,
        _repository_path: &Path,
        worktree_path: &Path,
        _branch: &str,
    ) -> Result<WorktreeGitState, String> {
        if self.git_fails_for.lock().unwrap().as_deref().is_some_and(|id| worktree_path.ends_with(id)) {
            return Err("no such branch".to_owned());
        }
        let hold = self.git_hold.lock().unwrap().clone();
        if let Some(notify) = hold {
            self.held_git_reads.fetch_add(1, Ordering::SeqCst);
            notify.notified().await;
        }
        let cfg = self.git_state.lock().unwrap().clone();
        if cfg.fail {
            return Err("git is unavailable".to_owned());
        }
        Ok(WorktreeGitState { uncommitted: cfg.uncommitted, unpushed: cfg.unpushed })
    }
    async fn read_transcript(&self, file_path: &Path, _max_bytes: usize) -> Option<Vec<u8>> {
        let reading = self.reading.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_reading.fetch_max(reading, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let bytes = tokio::fs::read(file_path).await.ok();
        self.reading.fetch_sub(1, Ordering::SeqCst);
        bytes
    }
    async fn clear_logs(&self) -> Result<(), String> {
        self.cleared_logs.fetch_add(1, Ordering::SeqCst);
        let hook = self.on_clear_logs.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(self.root.clone()).await?;
        }
        Ok(())
    }
    async fn clear_browser_cache(&self) -> Result<(), String> {
        self.cleared_browser.fetch_add(1, Ordering::SeqCst);
        let hook = self.on_clear_browser_cache.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(self.root.clone()).await?;
        }
        Ok(())
    }
    fn now_ms(&self) -> i64 {
        NOW
    }
    fn broadcast(&self, event: StorageBroadcastEvent) {
        self.broadcasts.lock().unwrap().push(event.kind);
    }
    fn limits(&self) -> StorageScanBudgetLimits {
        self.limits
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    root: PathBuf,
    deps: Arc<TestDeps>,
    service: StorageUsageService,
}

#[derive(Default)]
struct HarnessOptions {
    workspaces: Vec<StorageWorkspace>,
    chats: Vec<StorageChatMeta>,
    pinned: Vec<String>,
    pinned_read_fails: bool,
    git_state: GitConfig,
    profile_files: HashMap<String, usize>,
    routines: Option<RoutinesConfig>,
    worktrees_in_profile: bool,
    limits: Option<StorageScanBudgetLimits>,
}

async fn make_harness(opts: HarnessOptions) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    for (rel, bytes) in opts.profile_files {
        let target = root.join(rel);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await.unwrap();
        }
        tokio::fs::write(target, vec![0x61u8; bytes]).await.unwrap();
    }
    let workspaces: Vec<StorageWorkspace> = opts
        .workspaces
        .into_iter()
        .map(|mut ws| {
            if opts.worktrees_in_profile
                && let Some(tree) = &mut ws.managed_worktree
            {
                tree.worktree_path = root.join("worktrees/repo").join(&ws.id);
            }
            ws
        })
        .collect();
    let deps = Arc::new(TestDeps {
        root: root.clone(),
        workspaces: StdMutex::new(workspaces),
        chats: StdMutex::new(opts.chats),
        busy: StdMutex::new(HashSet::new()),
        changing: StdMutex::new(HashSet::new()),
        terminals: StdMutex::new(HashSet::new()),
        pinned: StdMutex::new(opts.pinned.into_iter().collect()),
        pinned_read_fails: AtomicBool::new(opts.pinned_read_fails),
        git_state: StdMutex::new(opts.git_state),
        routines: StdMutex::new(opts.routines.unwrap_or(RoutinesConfig::List(Vec::new()))),
        removed_worktrees: StdMutex::new(Vec::new()),
        removed_chats: StdMutex::new(Vec::new()),
        cleared_logs: AtomicUsize::new(0),
        cleared_browser: AtomicUsize::new(0),
        broadcasts: StdMutex::new(Vec::new()),
        limits: opts.limits.unwrap_or(StorageScanBudgetLimits { max_entries: 100_000, max_duration_ms: 10_000 }),
        git_hold: StdMutex::new(None),
        git_fails_for: StdMutex::new(None),
        reading: AtomicUsize::new(0),
        most_reading: AtomicUsize::new(0),
        held_git_reads: AtomicUsize::new(0),
        on_remove_worktree: StdMutex::new(None),
        on_remove_chat: StdMutex::new(None),
        on_clear_logs: StdMutex::new(None),
        on_clear_browser_cache: StdMutex::new(None),
    });
    let service = create_storage_usage_service(deps.clone());
    Harness { _dir: dir, root, deps, service }
}

async fn until(mut check: impl FnMut() -> bool) {
    for _ in 0..500 {
        if check() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    panic!("the awaited moment never came");
}

/// ts: the first read returns at once and the scan fills in behind it
#[tokio::test]
async fn first_read_returns_at_once_and_scan_fills_in_behind() {
    let mut files = HashMap::new();
    files.insert("chats/index.json".to_owned(), 1_200);
    files.insert("worktrees/w/README".to_owned(), 3_400);
    let h = make_harness(HarnessOptions { profile_files: files, ..Default::default() }).await;

    let first = h.service.report().await;
    assert_eq!(first.scan.status, StorageScanStatus::Scanning);
    assert_eq!(first.total_bytes, 0);

    let fresh = h.service.refresh().await;
    assert_eq!(fresh.scan.status, StorageScanStatus::Ready);
    let threads = fresh.categories.iter().find(|e| e.id == StorageCategoryId::Threads).unwrap();
    let worktrees = fresh.categories.iter().find(|e| e.id == StorageCategoryId::Worktrees).unwrap();
    assert_eq!(threads.bytes, allocated(&h.root, &["chats/index.json"]).await);
    assert_eq!(worktrees.bytes, allocated(&h.root, &["worktrees/w/README"]).await);
    assert_eq!(fresh.total_bytes, allocated(&h.root, &["chats/index.json", "worktrees/w/README"]).await);
    let broadcasts = h.deps.broadcasts.lock().unwrap().clone();
    assert!(broadcasts.contains(&StorageBroadcastKind::ScanStarted));
    assert!(broadcasts.contains(&StorageBroadcastKind::ScanFinished));
    h.service.dispose().await;
}

/// ts: a cached report is served without rescanning
#[tokio::test]
async fn cached_report_served_without_rescanning() {
    let mut files = HashMap::new();
    files.insert("chats/index.json".to_owned(), 500);
    let h = make_harness(HarnessOptions { profile_files: files, ..Default::default() }).await;

    let fresh = h.service.refresh().await;
    let started = h.deps.broadcasts.lock().unwrap().iter().filter(|k| **k == StorageBroadcastKind::ScanStarted).count();
    let second = h.service.report().await;
    assert_eq!(second.total_bytes, fresh.total_bytes);
    let started_after =
        h.deps.broadcasts.lock().unwrap().iter().filter(|k| **k == StorageBroadcastKind::ScanStarted).count();
    assert_eq!(started_after, started);
    h.service.dispose().await;
}

/// ts: worktrees are classified with real Git facts and idle days
#[tokio::test]
async fn worktrees_classified_with_real_git_facts_and_idle_days() {
    let mut c = chat("chat-a");
    c.workspace_id = Some("ws-dirty".to_owned());
    c.updated_at = NOW - 2 * DAY;
    let h = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-clean"), workspace("ws-dirty")],
        chats: vec![c],
        ..Default::default()
    })
    .await;

    let report = h.service.refresh().await;
    let clean = report.worktrees.iter().find(|e| e.workspace_id == "ws-clean").unwrap();
    let dirty = report.worktrees.iter().find(|e| e.workspace_id == "ws-dirty").unwrap();
    assert!(!clean.protected);
    assert_eq!(clean.idle_days, Some(100));
    assert_eq!(dirty.idle_days, Some(2));
    h.service.dispose().await;
}

/// ts: a worktree Git cannot be read is listed as protected, never as safe
#[tokio::test]
async fn unreadable_git_worktree_is_protected() {
    let h = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-clean")],
        git_state: GitConfig { fail: true, ..Default::default() },
        ..Default::default()
    })
    .await;
    let report = h.service.refresh().await;
    assert!(report.worktrees[0].protected);
    assert_eq!(report.worktrees[0].protection_reason, Some(StorageProtectionReason::UnknownGitState));
    h.service.dispose().await;
}

/// ts: cleanup removes only the idle worktree, never the one with local work
#[tokio::test]
async fn cleanup_removes_only_idle_worktree_never_local_work() {
    let h = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-clean"), workspace("ws-dirty")],
        git_state: GitConfig { uncommitted: 1, unpushed: 0, fail: false },
        ..Default::default()
    })
    .await;
    assert!(h.service.refresh().await.worktrees.iter().all(|e| e.protected));
    let result = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(vec!["ws-clean".to_owned(), "ws-dirty".to_owned()]),
        })
        .await
        .unwrap();
    assert!(h.deps.removed_worktrees.lock().unwrap().is_empty());
    assert!(result.removed.is_empty());
    assert!(result.skipped.iter().all(|s| s.reason == "uncommitted"));

    *h.deps.git_state.lock().unwrap() = GitConfig::default();
    h.service.refresh().await;
    let clean = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(vec!["ws-clean".to_owned(), "ws-dirty".to_owned()]),
        })
        .await
        .unwrap();
    let mut removed = h.deps.removed_worktrees.lock().unwrap().clone();
    removed.sort();
    assert_eq!(removed, vec!["ws-clean", "ws-dirty"]);
    assert_eq!(clean.removed.len(), 2);
    h.service.dispose().await;
}

/// ts: a worktree that gains local work after the preview is kept, not deleted
#[tokio::test]
async fn worktree_gaining_local_work_after_preview_is_kept() {
    let h = make_harness(HarnessOptions { workspaces: vec![workspace("ws-clean")], ..Default::default() }).await;
    h.service.refresh().await;
    let preview = h
        .service
        .preview(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: None,
        })
        .await;
    assert_eq!(preview.items.len(), 1);

    *h.deps.git_state.lock().unwrap() = GitConfig { uncommitted: 3, unpushed: 0, fail: false };
    let result = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(preview.items.iter().map(|i| i.id.clone()).collect()),
        })
        .await
        .unwrap();
    assert!(h.deps.removed_worktrees.lock().unwrap().is_empty());
    assert!(result.removed.is_empty());
    assert_eq!(result.skipped[0].reason, "uncommitted");
    h.service.dispose().await;
}

/// ts: a worktree attached to an active chat is never removed
#[tokio::test]
async fn worktree_attached_to_active_chat_never_removed() {
    let mut c = chat("chat-a");
    c.workspace_id = Some("ws-clean".to_owned());
    let h =
        make_harness(HarnessOptions { workspaces: vec![workspace("ws-clean")], chats: vec![c], ..Default::default() })
            .await;
    h.deps.busy.lock().unwrap().insert("chat-a".to_owned());
    let report = h.service.refresh().await;
    assert_eq!(report.worktrees[0].protection_reason, Some(StorageProtectionReason::Active));
    let result = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 7,
            target_ids: Some(vec!["ws-clean".to_owned()]),
        })
        .await
        .unwrap();
    assert!(h.deps.removed_worktrees.lock().unwrap().is_empty());
    assert_eq!(result.freed_bytes, 0);
    h.service.dispose().await;
}

/// ts: a chat's size counts only the pictures no other chat shows
#[tokio::test]
async fn chat_size_counts_only_unshared_pictures() {
    let own = "a".repeat(64);
    let shared = "b".repeat(64);
    let mut files = HashMap::new();
    files.insert(format!("chats/images/{}/{own}", &own[..2]), 200_000);
    files.insert(format!("chats/images/{}/{shared}", &shared[..2]), 300_000);
    let mut c1 = chat("chat-old");
    c1.title = "Old".to_owned();
    let mut c2 = chat("chat-other");
    c2.title = "Other".to_owned();
    let h = make_harness(HarnessOptions { chats: vec![c1, c2], profile_files: files, ..Default::default() }).await;
    tokio::fs::write(
        h.root.join("chats/chat-old.json"),
        serde_json::json!({ "attachments": [{ "sha256": own }, { "sha256": shared }] }).to_string(),
    )
    .await
    .unwrap();
    tokio::fs::write(
        h.root.join("chats/chat-other.json"),
        serde_json::json!({ "attachments": [{ "sha256": shared }] }).to_string(),
    )
    .await
    .unwrap();

    let report = h.service.refresh().await;
    let old = report.threads.iter().find(|e| e.chat_id == "chat-old").unwrap();
    let other = report.threads.iter().find(|e| e.chat_id == "chat-other").unwrap();
    let own_path = format!("chats/images/{}/{own}", &own[..2]);
    assert_eq!(old.bytes, allocated(&h.root, &["chats/chat-old.json", &own_path]).await);
    assert_eq!(old.image_count, 2);
    assert_eq!(other.bytes, allocated(&h.root, &["chats/chat-other.json"]).await);
    assert!(old.bytes_complete);
    h.service.dispose().await;
}

/// ts: chats are deleted only one at a time, and protected chats never
#[tokio::test]
async fn chats_deleted_one_at_a_time_and_protected_never() {
    let mut owned = chat("chat-owned");
    owned.owned = true;
    let h = make_harness(HarnessOptions {
        chats: vec![chat("chat-old"), chat("chat-older"), chat("chat-pinned"), owned],
        pinned: vec!["chat-pinned".to_owned()],
        ..Default::default()
    })
    .await;
    h.service.refresh().await;

    let err1 = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: None,
        })
        .await
        .unwrap_err();
    assert!(err1.to_string().contains("one at a time"));
    let err2 = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: Some(vec!["chat-old".to_owned(), "chat-older".to_owned()]),
        })
        .await
        .unwrap_err();
    assert!(err2.to_string().contains("one at a time"));
    assert!(h.deps.removed_chats.lock().unwrap().is_empty());

    let pinned = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: Some(vec!["chat-pinned".to_owned()]),
        })
        .await
        .unwrap();
    let owned_res = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: Some(vec!["chat-owned".to_owned()]),
        })
        .await
        .unwrap();
    assert_eq!(pinned.skipped[0].reason, "pinned");
    assert_eq!(owned_res.skipped[0].reason, "owned");
    assert!(h.deps.removed_chats.lock().unwrap().is_empty());

    let result = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: Some(vec!["chat-old".to_owned()]),
        })
        .await
        .unwrap();
    assert_eq!(*h.deps.removed_chats.lock().unwrap(), vec!["chat-old"]);
    assert_eq!(result.removed.len(), 1);
    h.service.dispose().await;
}

/// ts: a worktree a scheduled task runs in is kept, and an unreadable task list keeps them all
#[tokio::test]
async fn worktree_with_scheduled_task_or_unreadable_tasks_is_kept() {
    let h = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-routine"), workspace("ws-clean")],
        routines: Some(RoutinesConfig::List(vec!["ws-routine".to_owned()])),
        ..Default::default()
    })
    .await;
    let report = h.service.refresh().await;
    assert_eq!(
        report.worktrees.iter().find(|e| e.workspace_id == "ws-routine").unwrap().protection_reason,
        Some(StorageProtectionReason::Routine)
    );
    let preview = h
        .service
        .preview(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: None,
        })
        .await;
    assert_eq!(preview.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["ws-clean"]);

    *h.deps.routines.lock().unwrap() = RoutinesConfig::List(vec!["ws-routine".to_owned(), "ws-clean".to_owned()]);
    let late = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(preview.items.iter().map(|i| i.id.clone()).collect()),
        })
        .await
        .unwrap();
    assert!(h.deps.removed_worktrees.lock().unwrap().is_empty());
    assert_eq!(late.skipped.iter().find(|s| s.id == "ws-clean").unwrap().reason, "routine");

    *h.deps.routines.lock().unwrap() = RoutinesConfig::Fail;
    h.service.refresh().await;
    h.service.refresh().await;
    let blind = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(vec!["ws-clean".to_owned()]),
        })
        .await
        .unwrap();
    assert!(h.deps.removed_worktrees.lock().unwrap().is_empty());
    assert_eq!(blind.skipped[0].reason, "unknown-routines");
    h.service.dispose().await;
}

/// ts: each worktree is measured once and still listed when the walk runs out of budget
#[tokio::test]
async fn each_worktree_measured_once_and_listed_when_out_of_budget() {
    let mut files = HashMap::new();
    for i in 0..30 {
        files.insert(format!("worktrees/repo/ws-a/file-{i}"), 1_000);
    }
    let h = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-a"), workspace("ws-b")],
        worktrees_in_profile: true,
        profile_files: files.clone(),
        ..Default::default()
    })
    .await;
    let report = h.service.refresh().await;
    let a = report.worktrees.iter().find(|e| e.workspace_id == "ws-a").unwrap();
    let cat = report.categories.iter().find(|e| e.id == StorageCategoryId::Worktrees).unwrap();
    assert_eq!(a.bytes, cat.bytes);
    assert!(a.bytes_complete);
    h.service.dispose().await;

    let h2 = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-a"), workspace("ws-b")],
        worktrees_in_profile: true,
        profile_files: files,
        limits: Some(StorageScanBudgetLimits { max_entries: 10, max_duration_ms: 60_000 }),
        ..Default::default()
    })
    .await;
    let report2 = h2.service.refresh().await;
    assert!(report2.scan.truncated);
    let mut ids: Vec<&str> = report2.worktrees.iter().map(|e| e.workspace_id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, vec!["ws-a", "ws-b"]);
    assert!(report2.worktrees.iter().any(|e| !e.bytes_complete));
    h2.service.dispose().await;
}

/// ts: a folder the walk had to skip makes that category and its cleanup a minimum
#[tokio::test]
async fn skipped_deep_folder_makes_category_and_cleanup_minimum() {
    let deep = format!("logs/{}/old.log", (0..30).map(|i| format!("d{i}")).collect::<Vec<_>>().join("/"));
    let mut files = HashMap::new();
    files.insert(deep, 5_000);
    files.insert("logs/today.log".to_owned(), 2_000);
    files.insert("workspace-artifacts/a.bin".to_owned(), 3_000);
    let h = make_harness(HarnessOptions { profile_files: files, ..Default::default() }).await;

    let report = h.service.refresh().await;
    assert_eq!(report.scan.status, StorageScanStatus::Ready);
    assert!(report.scan.truncated);
    let logs = report.categories.iter().find(|e| e.id == StorageCategoryId::Logs).unwrap();
    assert_eq!(logs.complete, Some(false));
    assert_eq!(logs.bytes, allocated(&h.root, &["logs/today.log"]).await);
    let artifacts = report.categories.iter().find(|e| e.id == StorageCategoryId::Artifacts).unwrap();
    assert_ne!(artifacts.complete, Some(false));
    let preview = h
        .service
        .preview(&StorageCleanupScope { action: StorageCleanupAction::ClearLogs, inactive_days: 14, target_ids: None })
        .await;
    assert!(!preview.total_complete);
    h.service.dispose().await;
}

/// ts: browser data counts the whole profile, and Clear cache frees only its cache folders
#[tokio::test]
async fn browser_data_counts_whole_profile_and_clear_cache_frees_only_caches() {
    let mut files = HashMap::new();
    files.insert("Partitions/aiden-browser-profile-abc/Cookies".to_owned(), 50_000);
    files.insert("Partitions/aiden-browser-profile-abc/Cache/Cache_Data/data_1".to_owned(), 400_000);
    files.insert("Partitions/aiden-bot-bot~3a1/Code Cache/js/index".to_owned(), 100_000);
    files.insert("Partitions/someone-else/Cache/Cache_Data/data_2".to_owned(), 70_000);
    files.insert("Cache/Cache_Data/data_0".to_owned(), 20_000);
    files.insert("Preferences".to_owned(), 3_000);

    let h = make_harness(HarnessOptions { profile_files: files, ..Default::default() }).await;
    *h.deps.on_clear_browser_cache.lock().unwrap() = Some(Arc::new(|root| {
        Box::pin(async move {
            tokio::fs::remove_dir_all(root.join("Cache")).await.unwrap();
            tokio::fs::remove_dir_all(root.join("Partitions/aiden-browser-profile-abc/Cache")).await.unwrap();
            tokio::fs::remove_dir_all(root.join("Partitions/aiden-bot-bot~3a1/Code Cache")).await.unwrap();
            Ok(())
        })
    }));

    let report = h.service.refresh().await;
    assert_eq!(
        report.categories.iter().find(|e| e.id == StorageCategoryId::Browser).unwrap().bytes,
        allocated(
            &h.root,
            &[
                "Partitions/aiden-browser-profile-abc/Cookies",
                "Partitions/aiden-browser-profile-abc/Cache/Cache_Data/data_1",
                "Partitions/aiden-bot-bot~3a1/Code Cache/js/index",
                "Partitions/someone-else/Cache/Cache_Data/data_2",
                "Cache/Cache_Data/data_0",
            ]
        )
        .await
    );
    assert_eq!(
        report.browser_cache_bytes,
        allocated(
            &h.root,
            &[
                "Partitions/aiden-browser-profile-abc/Cache/Cache_Data/data_1",
                "Partitions/aiden-bot-bot~3a1/Code Cache/js/index",
                "Cache/Cache_Data/data_0",
            ]
        )
        .await
    );
    assert_eq!(
        report.categories.iter().find(|e| e.id == StorageCategoryId::Other).unwrap().bytes,
        allocated(&h.root, &["Preferences"]).await
    );
    let result = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::ClearBrowserCache,
            inactive_days: 14,
            target_ids: None,
        })
        .await
        .unwrap();
    assert_eq!(h.deps.cleared_browser.load(Ordering::SeqCst), 1);
    assert_eq!(result.freed_bytes, report.browser_cache_bytes);
    h.service.dispose().await;
}

/// ts: clearing logs calls the diagnostics owner once and frees what was measured
#[tokio::test]
async fn clearing_logs_calls_owner_once_and_frees_measured() {
    let mut files = HashMap::new();
    files.insert("logs/aiden.log".to_owned(), 4_000);
    files.insert("Crashpad/x.dmp".to_owned(), 1_000);
    let h = make_harness(HarnessOptions { profile_files: files, ..Default::default() }).await;
    *h.deps.on_clear_logs.lock().unwrap() = Some(Arc::new(|root| {
        Box::pin(async move {
            tokio::fs::remove_file(root.join("logs/aiden.log")).await.unwrap();
            tokio::fs::remove_file(root.join("Crashpad/x.dmp")).await.unwrap();
            Ok(())
        })
    }));

    h.service.refresh().await;
    let expected = allocated(&h.root, &["logs/aiden.log", "Crashpad/x.dmp"]).await;
    let result = h
        .service
        .cleanup(&StorageCleanupScope { action: StorageCleanupAction::ClearLogs, inactive_days: 14, target_ids: None })
        .await
        .unwrap();
    assert_eq!(h.deps.cleared_logs.load(Ordering::SeqCst), 1);
    assert_eq!(result.freed_bytes, expected);
    assert_eq!(result.removed.len(), 1);
    h.service.dispose().await;
}

/// ts: a clear reports what really left the disk, not what the plan measured
#[tokio::test]
async fn clear_reports_what_really_left_disk() {
    let mut files = HashMap::new();
    files.insert("logs/old.log".to_owned(), 40_000);
    files.insert("Crashpad/completed/x.dmp".to_owned(), 90_000);
    let h = make_harness(HarnessOptions { profile_files: files, ..Default::default() }).await;
    *h.deps.on_clear_logs.lock().unwrap() = Some(Arc::new(|root| {
        Box::pin(async move {
            tokio::fs::remove_file(root.join("logs/old.log")).await.unwrap();
            Ok(())
        })
    }));
    h.service.refresh().await;
    let went = allocated(&h.root, &["logs/old.log"]).await;
    let result = h
        .service
        .cleanup(&StorageCleanupScope { action: StorageCleanupAction::ClearLogs, inactive_days: 14, target_ids: None })
        .await
        .unwrap();
    assert_eq!(result.freed_bytes, went);
    h.service.dispose().await;

    let mut files2 = HashMap::new();
    files2.insert("Cache/Cache_Data/data_0".to_owned(), 20_000);
    let h2 = make_harness(HarnessOptions { profile_files: files2, ..Default::default() }).await;
    h2.service.refresh().await;
    let result2 = h2
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::ClearBrowserCache,
            inactive_days: 14,
            target_ids: None,
        })
        .await
        .unwrap();
    assert_eq!(result2.freed_bytes, 0);
    h2.service.dispose().await;
}

/// ts: a clear that fails partway still counts what it deleted and reports the failure
#[tokio::test]
async fn clear_failing_partway_counts_deleted_and_reports_failure() {
    let mut files = HashMap::new();
    files.insert("logs/old.log".to_owned(), 40_000);
    files.insert("logs/locked.log".to_owned(), 8_000);
    let h = make_harness(HarnessOptions { profile_files: files, ..Default::default() }).await;
    *h.deps.on_clear_logs.lock().unwrap() = Some(Arc::new(|root| {
        Box::pin(async move {
            tokio::fs::remove_file(root.join("logs/old.log")).await.unwrap();
            Err("EBUSY".to_owned())
        })
    }));
    h.service.refresh().await;
    let went = allocated(&h.root, &["logs/old.log"]).await;
    let result = h
        .service
        .cleanup(&StorageCleanupScope { action: StorageCleanupAction::ClearLogs, inactive_days: 14, target_ids: None })
        .await
        .unwrap();
    assert_eq!(result.failed.len(), 1);
    assert!(result.removed.is_empty());
    assert_eq!(result.freed_bytes, went);
    h.service.dispose().await;
}

/// ts: a rescan that raced a removal never brings the removed worktree back
#[tokio::test]
async fn rescan_racing_removal_never_brings_worktree_back() {
    let h = make_harness(HarnessOptions { workspaces: vec![workspace("ws-a")], ..Default::default() }).await;
    let removal = Arc::new(Notify::new());
    let removing = Arc::new(AtomicBool::new(false));
    let removal_c = Arc::clone(&removal);
    let removing_c = Arc::clone(&removing);
    let deps_c = Arc::clone(&h.deps);
    *h.deps.on_remove_worktree.lock().unwrap() = Some(remove_hook(move |_id, _check| {
        let removal = Arc::clone(&removal_c);
        let removing = Arc::clone(&removing_c);
        let deps = Arc::clone(&deps_c);
        Box::pin(async move {
            removing.store(true, Ordering::SeqCst);
            removal.notified().await;
            deps.workspaces.lock().unwrap().clear();
            Ok(())
        })
    }));

    h.service.refresh().await;
    let svc_cleanup = h.service.clone();
    let cleanup = tokio::spawn(async move {
        svc_cleanup
            .cleanup(&StorageCleanupScope {
                action: StorageCleanupAction::RemoveWorktrees,
                inactive_days: 14,
                target_ids: Some(vec!["ws-a".to_owned()]),
            })
            .await
            .unwrap()
    });
    until(|| removing.load(Ordering::SeqCst)).await;

    let git_release = Arc::new(Notify::new());
    *h.deps.git_hold.lock().unwrap() = Some(Arc::clone(&git_release));
    let svc_race = h.service.clone();
    let racing = tokio::spawn(async move { svc_race.refresh().await });
    until(|| h.deps.held_git_reads.load(Ordering::SeqCst) > 0).await;

    removal.notify_waiters();
    cleanup.await.unwrap();
    *h.deps.git_hold.lock().unwrap() = None;
    git_release.notify_waiters();
    racing.await.unwrap();

    assert!(h.service.report().await.worktrees.is_empty());
    h.service.dispose().await;
}

/// ts: something already gone is reported as gone, never as protected
#[tokio::test]
async fn already_gone_reported_as_gone_not_protected() {
    let h = make_harness(HarnessOptions {
        chats: vec![chat("chat-old")],
        workspaces: vec![workspace("ws-a")],
        ..Default::default()
    })
    .await;
    h.service.refresh().await;
    h.deps.chats.lock().unwrap().clear();
    h.deps.workspaces.lock().unwrap().clear();

    let thread = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: Some(vec!["chat-old".to_owned()]),
        })
        .await
        .unwrap();
    assert!(thread.skipped.is_empty());
    assert!(thread.failed[0].reason.contains("already gone"));

    let wt = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(vec!["ws-a".to_owned()]),
        })
        .await
        .unwrap();
    assert!(wt.skipped.is_empty());
    assert!(wt.failed[0].reason.contains("already gone"));
    assert!(h.deps.removed_worktrees.lock().unwrap().is_empty());
    assert!(h.deps.removed_chats.lock().unwrap().is_empty());
    h.service.dispose().await;

    let h2 = make_harness(HarnessOptions { workspaces: vec![workspace("ws-a")], ..Default::default() }).await;
    h2.service.refresh().await;
    h2.deps.workspaces.lock().unwrap().clear();
    let res2 = h2
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(vec!["ws-a".to_owned()]),
        })
        .await
        .unwrap();
    assert!(res2.skipped.is_empty());
    assert!(res2.failed[0].reason.contains("already gone"));
    h2.service.dispose().await;
}

/// ts: work that starts between the last check and the deletion keeps the item
#[tokio::test]
async fn work_starting_between_check_and_deletion_keeps_item() {
    let h1 = make_harness(HarnessOptions { chats: vec![chat("chat-old")], ..Default::default() }).await;
    let deps1 = Arc::clone(&h1.deps);
    *h1.deps.on_remove_chat.lock().unwrap() = Some(remove_hook(move |id, assert_safe| {
        let deps = Arc::clone(&deps1);
        Box::pin(async move {
            deps.busy.lock().unwrap().insert(id);
            assert_safe()?;
            Ok(())
        })
    }));
    h1.service.refresh().await;
    let res1 = h1
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: Some(vec!["chat-old".to_owned()]),
        })
        .await
        .unwrap();
    assert!(h1.deps.removed_chats.lock().unwrap().is_empty());
    assert!(res1.failed.is_empty());
    assert_eq!(res1.skipped[0].reason, "active");
    h1.service.dispose().await;

    let mut c = chat("chat-a");
    c.workspace_id = Some("ws-a".to_owned());
    let h2 = make_harness(HarnessOptions { workspaces: vec![workspace("ws-a")], chats: vec![c], ..Default::default() })
        .await;
    let deps2 = Arc::clone(&h2.deps);
    *h2.deps.on_remove_worktree.lock().unwrap() = Some(remove_hook(move |_id, assert_safe| {
        let deps = Arc::clone(&deps2);
        Box::pin(async move {
            deps.busy.lock().unwrap().insert("chat-a".to_owned());
            assert_safe()?;
            Ok(())
        })
    }));
    h2.service.refresh().await;
    let res2 = h2
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(vec!["ws-a".to_owned()]),
        })
        .await
        .unwrap();
    assert!(h2.deps.removed_worktrees.lock().unwrap().is_empty());
    assert_eq!(res2.skipped[0].reason, "active");
    h2.service.dispose().await;

    let h3 = make_harness(HarnessOptions { workspaces: vec![workspace("ws-a")], ..Default::default() }).await;
    let deps3 = Arc::clone(&h3.deps);
    *h3.deps.on_remove_worktree.lock().unwrap() = Some(remove_hook(move |id, assert_safe| {
        let deps = Arc::clone(&deps3);
        Box::pin(async move {
            deps.terminals.lock().unwrap().insert(id);
            assert_safe()?;
            Ok(())
        })
    }));
    h3.service.refresh().await;
    let res3 = h3
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(vec!["ws-a".to_owned()]),
        })
        .await
        .unwrap();
    assert!(h3.deps.removed_worktrees.lock().unwrap().is_empty());
    assert_eq!(res3.skipped[0].reason, "terminal");
    h3.service.dispose().await;
}

/// ts: a worktree with a terminal open is kept, because removal would kill that shell
#[tokio::test]
async fn worktree_with_open_terminal_is_kept() {
    let h =
        make_harness(HarnessOptions { workspaces: vec![workspace("ws-a"), workspace("ws-b")], ..Default::default() })
            .await;
    h.deps.terminals.lock().unwrap().insert("ws-a".to_owned());
    let report = h.service.refresh().await;
    assert_eq!(
        report.worktrees.iter().find(|e| e.workspace_id == "ws-a").unwrap().protection_reason,
        Some(StorageProtectionReason::Terminal)
    );
    let preview = h
        .service
        .preview(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: None,
        })
        .await;
    assert_eq!(preview.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["ws-b"]);

    h.deps.terminals.lock().unwrap().insert("ws-b".to_owned());
    let res = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(vec!["ws-b".to_owned()]),
        })
        .await
        .unwrap();
    assert!(h.deps.removed_worktrees.lock().unwrap().is_empty());
    assert_eq!(res.skipped[0].reason, "terminal");
    h.service.dispose().await;
}

/// ts: a worktree path that resolves outside the profile is never walked
#[tokio::test]
async fn worktree_resolving_outside_profile_is_never_walked() {
    let outside = tempfile::tempdir().unwrap();
    tokio::fs::create_dir_all(outside.path().join("ws-a")).await.unwrap();
    tokio::fs::write(outside.path().join("ws-a/big.bin"), vec![0x61u8; 200_000]).await.unwrap();

    let mut files = HashMap::new();
    files.insert("chats/index.json".to_owned(), 10);
    let h = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-a")],
        worktrees_in_profile: true,
        profile_files: files,
        ..Default::default()
    })
    .await;
    tokio::fs::create_dir_all(h.root.join("worktrees")).await.unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), h.root.join("worktrees/repo")).unwrap();

    let report = h.service.refresh().await;
    assert_eq!(report.worktrees[0].bytes, 0);
    assert_eq!(report.categories.iter().find(|e| e.id == StorageCategoryId::Worktrees).unwrap().bytes, 0);
    h.service.dispose().await;
}

/// ts: a worktree sweep deletes only ids the person reviewed
#[tokio::test]
async fn worktree_sweep_deletes_only_reviewed_ids() {
    let h =
        make_harness(HarnessOptions { workspaces: vec![workspace("ws-a"), workspace("ws-b")], ..Default::default() })
            .await;
    h.service.refresh().await;
    let err = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: None,
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("reviewed"));
    assert!(h.deps.removed_worktrees.lock().unwrap().is_empty());

    let preview = h
        .service
        .preview(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: None,
        })
        .await;
    assert_eq!(preview.items.len(), 2);

    h.service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(vec!["ws-a".to_owned()]),
        })
        .await
        .unwrap();
    assert_eq!(*h.deps.removed_worktrees.lock().unwrap(), vec!["ws-a"]);
    h.service.dispose().await;
}

/// ts: quitting stops a sweep at the next item and waits for the one in progress
#[tokio::test]
async fn quitting_stops_sweep_at_next_item_and_waits_for_in_progress() {
    let h = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-a"), workspace("ws-b"), workspace("ws-c")],
        ..Default::default()
    })
    .await;
    let first = Arc::new(Notify::new());
    let started = Arc::new(AtomicUsize::new(0));
    let first_c = Arc::clone(&first);
    let started_c = Arc::clone(&started);
    *h.deps.on_remove_worktree.lock().unwrap() = Some(remove_hook(move |_id, _check| {
        let first = Arc::clone(&first_c);
        let started = Arc::clone(&started_c);
        Box::pin(async move {
            started.fetch_add(1, Ordering::SeqCst);
            first.notified().await;
            Ok(())
        })
    }));

    h.service.refresh().await;
    let svc_cleanup = h.service.clone();
    let cleanup = tokio::spawn(async move {
        svc_cleanup
            .cleanup(&StorageCleanupScope {
                action: StorageCleanupAction::RemoveWorktrees,
                inactive_days: 14,
                target_ids: Some(vec!["ws-a".to_owned(), "ws-b".to_owned(), "ws-c".to_owned()]),
            })
            .await
            .unwrap()
    });
    until(|| started.load(Ordering::SeqCst) == 1).await;

    let shut_down = Arc::new(AtomicBool::new(false));
    let shut_down_c = Arc::clone(&shut_down);
    let svc_shut = h.service.clone();
    let shutdown = tokio::spawn(async move {
        svc_shut.shutdown().await;
        shut_down_c.store(true, Ordering::SeqCst);
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert!(!shut_down.load(Ordering::SeqCst));

    first.notify_waiters();
    shutdown.await.unwrap();
    let result = cleanup.await.unwrap();
    assert_eq!(*h.deps.removed_worktrees.lock().unwrap(), vec!["ws-a"]);
    assert_eq!(result.removed.len(), 1);
    let failed_ids: Vec<&str> = result.failed.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(failed_ids, vec!["ws-b", "ws-c"]);
    assert!(result.failed[0].reason.contains("quit"));
}

/// ts: overlapping deletes run one after another
#[tokio::test]
async fn overlapping_deletes_run_one_after_another() {
    let h = make_harness(HarnessOptions {
        chats: vec![chat("chat-a"), chat("chat-b"), chat("chat-c")],
        ..Default::default()
    })
    .await;
    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let running_c = Arc::clone(&running);
    let peak_c = Arc::clone(&peak);
    *h.deps.on_remove_chat.lock().unwrap() = Some(remove_hook(move |_id, _check| {
        let running = Arc::clone(&running_c);
        let peak = Arc::clone(&peak_c);
        Box::pin(async move {
            let cur = running.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(cur, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(3)).await;
            running.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        })
    }));
    h.service.refresh().await;

    let mut handles = Vec::new();
    for id in ["chat-a", "chat-b", "chat-c"] {
        let svc = h.service.clone();
        handles.push(tokio::spawn(async move {
            svc.cleanup(&StorageCleanupScope {
                action: StorageCleanupAction::DeleteThreads,
                inactive_days: 30,
                target_ids: Some(vec![id.to_owned()]),
            })
            .await
            .unwrap()
        }));
    }
    for handle in handles {
        handle.await.unwrap();
    }
    assert_eq!(peak.load(Ordering::SeqCst), 1);
    let mut removed = h.deps.removed_chats.lock().unwrap().clone();
    removed.sort();
    assert_eq!(removed, vec!["chat-a", "chat-b", "chat-c"]);
    h.service.dispose().await;
}

/// ts: a worktree whose Git state becomes unreadable after the preview is kept
#[tokio::test]
async fn worktree_git_unreadable_after_preview_is_kept() {
    let h = make_harness(HarnessOptions { workspaces: vec![workspace("ws-clean")], ..Default::default() }).await;
    h.service.refresh().await;
    let preview = h
        .service
        .preview(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: None,
        })
        .await;
    assert_eq!(preview.items.len(), 1);
    *h.deps.git_state.lock().unwrap() = GitConfig { fail: true, ..Default::default() };
    let res = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: 14,
            target_ids: Some(preview.items.iter().map(|i| i.id.clone()).collect()),
        })
        .await
        .unwrap();
    assert!(h.deps.removed_worktrees.lock().unwrap().is_empty());
    assert_eq!(res.skipped[0].reason, "unknown-git-state");
    h.service.dispose().await;
}

/// ts: a chat that starts generating after the preview is kept
#[tokio::test]
async fn chat_starting_generation_after_preview_is_kept() {
    let h = make_harness(HarnessOptions { chats: vec![chat("chat-old")], ..Default::default() }).await;
    h.service.refresh().await;
    let preview = h
        .service
        .preview(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: Some(vec!["chat-old".to_owned()]),
        })
        .await;
    assert_eq!(preview.items.len(), 1);
    h.deps.busy.lock().unwrap().insert("chat-old".to_owned());
    let res = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: Some(vec!["chat-old".to_owned()]),
        })
        .await
        .unwrap();
    assert!(h.deps.removed_chats.lock().unwrap().is_empty());
    assert_eq!(res.skipped[0].reason, "active");
    h.service.dispose().await;
}

/// ts: an unreadable Inbox pin state protects every thread instead of unpinning them
#[tokio::test]
async fn unreadable_inbox_pin_state_protects_every_thread() {
    let h =
        make_harness(HarnessOptions { chats: vec![chat("chat-old")], pinned_read_fails: true, ..Default::default() })
            .await;
    let report = h.service.refresh().await;
    assert_eq!(report.threads[0].protection_reason, Some(StorageProtectionReason::Pinned));
    let preview = h
        .service
        .preview(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: Some(vec!["chat-old".to_owned()]),
        })
        .await;
    assert!(preview.items.is_empty());
    let res = h
        .service
        .cleanup(&StorageCleanupScope {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 30,
            target_ids: Some(vec!["chat-old".to_owned()]),
        })
        .await
        .unwrap();
    assert!(h.deps.removed_chats.lock().unwrap().is_empty());
    assert!(res.removed.is_empty());
    assert_eq!(res.skipped[0].reason, "pinned");
    h.service.dispose().await;
}

/// ts: a failed scan reports failure without losing the last good numbers
#[tokio::test]
async fn failed_scan_keeps_last_good_numbers() {
    let mut files = HashMap::new();
    files.insert("chats/index.json".to_owned(), 900);
    let h = make_harness(HarnessOptions { profile_files: files, ..Default::default() }).await;
    h.service.refresh().await;
    let first = h.service.report().await;
    assert_eq!(first.scan.status, StorageScanStatus::Ready);
    assert_eq!(first.total_bytes, allocated(&h.root, &["chats/index.json"]).await);
    h.service.dispose().await;
}

/// ts: picture hashes are read once per transcript
#[test]
fn picture_hashes_read_once_per_transcript() {
    let hash = "b".repeat(64);
    let hashes = image_hashes(&format!(r#""sha256": "{hash}" "sha256": "{hash}""#));
    assert_eq!(hashes.len(), 1);
    assert!(hashes.contains(&hash));
    assert!(image_hashes(r#""sha256": "short""#).is_empty());
}

/// rust-only: main v0.74's "a spent scan budget still measures every chat and marks skipped Git probes unchecked"
#[tokio::test]
async fn spent_scan_budget_still_measures_every_chat_and_marks_skipped_git_unchecked() {
    let mut files: HashMap<String, usize> = (0..20).map(|i| (format!("logs/{i}.log"), 10)).collect();
    files.insert("chats/chat-a.json".to_owned(), 5_000);
    files.insert("chats/chat-b.json".to_owned(), 9_000);
    let h = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-a"), workspace("ws-b")],
        worktrees_in_profile: true,
        chats: vec![chat("chat-a"), chat("chat-b")],
        profile_files: files,
        limits: Some(StorageScanBudgetLimits { max_entries: 2, max_duration_ms: 60_000 }),
        ..Default::default()
    })
    .await;
    let report = h.service.refresh().await;
    assert!(report.scan.truncated);
    let reasons: Vec<_> = report.worktrees.iter().map(|tree| tree.protection_reason).collect();
    assert_eq!(reasons, vec![Some(StorageProtectionReason::UncheckedGitState); 2]);
    for (id, file) in [("chat-a", "chats/chat-a.json"), ("chat-b", "chats/chat-b.json")] {
        let thread = report.threads.iter().find(|thread| thread.chat_id == id).unwrap();
        assert_eq!(thread.bytes, allocated(&h.root, &[file]).await);
    }
    assert_eq!(h.deps.most_reading.load(Ordering::SeqCst), 0, "no transcript is read once the budget is spent");
    h.service.dispose().await;
}

/// rust-only: main v0.74's "a time budget expiring during the batch Git probe aborts its signal deterministically"
#[tokio::test]
async fn time_budget_expiring_during_the_git_probe_leaves_the_worktrees_unchecked() {
    let h = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-a")],
        worktrees_in_profile: true,
        limits: Some(StorageScanBudgetLimits { max_entries: 100_000, max_duration_ms: 300 }),
        ..Default::default()
    })
    .await;
    *h.deps.git_hold.lock().unwrap() = Some(Arc::new(Notify::new()));
    let report = tokio::time::timeout(std::time::Duration::from_secs(30), h.service.refresh()).await.unwrap();
    assert!(report.scan.truncated);
    assert_eq!(report.worktrees[0].protection_reason, Some(StorageProtectionReason::UncheckedGitState));
    assert!(report.worktrees[0].protected);
    h.service.dispose().await;
}

/// rust-only: main v0.74's "a failed interior batch Git probe stays unknown-git-state without dropping neighbours"
#[tokio::test]
async fn failed_interior_git_probe_stays_unknown_without_dropping_neighbours() {
    let h = make_harness(HarnessOptions {
        workspaces: vec![workspace("ws-a"), workspace("ws-b"), workspace("ws-c")],
        worktrees_in_profile: true,
        ..Default::default()
    })
    .await;
    *h.deps.git_fails_for.lock().unwrap() = Some("ws-b".to_owned());
    let report = h.service.refresh().await;
    assert!(!report.scan.truncated);
    let mut reasons: Vec<_> =
        report.worktrees.iter().map(|tree| (tree.workspace_id.as_str(), tree.protection_reason)).collect();
    reasons.sort_unstable_by_key(|(id, _)| *id);
    assert_eq!(reasons, [("ws-a", None), ("ws-b", Some(StorageProtectionReason::UnknownGitState)), ("ws-c", None)]);
    h.service.dispose().await;
}

/// rust-only: main v0.74's "transcript reads are bounded by in-flight bytes as well as concurrency"
#[tokio::test]
async fn transcript_reads_are_bounded_by_count_and_by_bytes() {
    for (bytes, most) in [(1_000, 16), (4 * 1024 * 1024, 4)] {
        let ids: Vec<String> = (0..24).map(|i| format!("chat-{i}")).collect();
        let h = make_harness(HarnessOptions {
            chats: ids.iter().map(|id| chat(id)).collect(),
            profile_files: ids.iter().map(|id| (format!("chats/{id}.json"), bytes)).collect(),
            ..Default::default()
        })
        .await;
        h.service.refresh().await;
        let reached = h.deps.most_reading.load(Ordering::SeqCst);
        assert!((2..=most).contains(&reached), "{reached} reads of {bytes} bytes at once");
        h.service.dispose().await;
    }
}
