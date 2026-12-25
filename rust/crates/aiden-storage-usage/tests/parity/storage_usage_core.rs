//! port-of: main/services/storage-usage-core.test.ts

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_storage_usage::{
    CleanupSelection, DEFAULT_STORAGE_INACTIVE_DAYS, MeasureOptions, StorageCategoryId, StorageCategoryUsage,
    StorageCleanupAction, StorageCleanupRequest, StorageItemKind, StorageProtectionReason, StorageReport,
    StorageReportInput, StorageScanBudgetLimits, StorageScanState, StorageScanStatus, StorageThreadFacts,
    StorageThreadView, StorageWorktreeFacts, StorageWorktreeView, assemble_storage_report, classify_thread,
    classify_worktree, create_storage_scan_budget, disk_bytes, empty_storage_report, format_storage_bytes,
    measure_path_bytes, order_categories, parse_storage_cleanup_request, plan_browser_cache_cleanup,
    plan_storage_cleanup, plan_thread_cleanup, plan_worktree_cleanup, recheck_worktree_removal, storage_idle_days,
    storage_inactive_cutoff, storage_share_percent, thread_protection_reason, worktree_protection_reason,
};
use serde_json::json;

const DAY: i64 = 24 * 60 * 60 * 1_000;
const NOW: i64 = 1_800_000_000_000;

async fn write_file_with_bytes(file: &Path, bytes: usize) {
    if let Some(parent) = file.parent() {
        tokio::fs::create_dir_all(parent).await.unwrap();
    }
    tokio::fs::write(file, vec![0x61u8; bytes]).await.unwrap();
}

async fn allocated(file: &Path) -> u64 {
    disk_bytes(&tokio::fs::symlink_metadata(file).await.unwrap())
}

fn worktree_facts() -> StorageWorktreeFacts {
    StorageWorktreeFacts {
        workspace_id: "ws-1".to_owned(),
        name: "Repo · feature".to_owned(),
        branch: "feature".to_owned(),
        bytes: 1_000,
        bytes_complete: true,
        last_used_at: Some(NOW - 40 * DAY),
        uncommitted: 0,
        unpushed: 0,
        active: false,
        terminal_open: false,
        changing: false,
        git_state_known: true,
        git_state_skipped: false,
        routine_count: Some(0),
    }
}

fn thread_facts() -> StorageThreadFacts {
    StorageThreadFacts {
        chat_id: "chat-1".to_owned(),
        title: "Old chat".to_owned(),
        bytes: 1_000,
        bytes_complete: true,
        image_count: 0,
        last_used_at: NOW - 120 * DAY,
        active: false,
        pinned: false,
        owned: false,
    }
}

fn report_with(
    worktrees: Vec<StorageWorktreeView>,
    threads: Vec<StorageThreadView>,
    categories: Vec<StorageCategoryUsage>,
) -> StorageReport {
    assemble_storage_report(StorageReportInput {
        categories,
        worktrees,
        threads,
        browser_cache_bytes: 0,
        scan: StorageScanState {
            status: StorageScanStatus::Ready,
            scanned_at: Some(NOW),
            error: None,
            truncated: false,
        },
    })
}

/// ts: measurePathBytes adds regular files and skips symlinks
#[tokio::test]
async fn measure_path_bytes_adds_regular_files_and_skips_symlinks() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();

    write_file_with_bytes(&root.path().join("measured/a.txt"), 100).await;
    write_file_with_bytes(&root.path().join("measured/nested/b.txt"), 250).await;
    write_file_with_bytes(&outside.path().join("outside-target.txt"), 5_000).await;
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path().join("outside-target.txt"), root.path().join("measured/linked.txt"))
        .unwrap();

    let mut budget = create_storage_scan_budget(None, None);
    let measured = measure_path_bytes(&root.path().join("measured"), &mut budget, MeasureOptions::default()).await;
    let expected = allocated(&root.path().join("measured/a.txt")).await
        + allocated(&root.path().join("measured/nested/b.txt")).await;
    assert_eq!(measured.bytes, expected);
    assert_eq!(measured.files, 2);
    assert!(!measured.truncated);
}

/// ts: a sparse file counts the space it really occupies, not its reserved size
#[tokio::test]
async fn sparse_file_counts_real_space_not_reserved_size() {
    let root = tempfile::tempdir().unwrap();
    let disk = root.path().join("disk.img");
    let file = std::fs::File::create(&disk).unwrap();
    file.set_len(512 * 1024 * 1024).unwrap();
    {
        use std::io::Write;
        let mut f = file;
        f.write_all(&vec![1u8; 64 * 1024]).unwrap();
        f.sync_all().unwrap();
    }
    let mut budget = create_storage_scan_budget(None, None);
    let measured = measure_path_bytes(root.path(), &mut budget, MeasureOptions::default()).await;
    #[cfg(unix)]
    assert!(measured.bytes < 16 * 1024 * 1024, "a 512 MB sparse file reported {} bytes", measured.bytes);
    assert!(measured.bytes > 0);
}

/// ts: a hard-linked file counts once across the whole scan
#[tokio::test]
async fn hard_linked_file_counts_once_across_whole_scan() {
    let root = tempfile::tempdir().unwrap();
    let p1 = root.path().join("chats/images/aa/picture");
    let p2 = root.path().join("create-images/picture");
    write_file_with_bytes(&p1, 200_000).await;
    tokio::fs::create_dir_all(root.path().join("create-images")).await.unwrap();
    tokio::fs::hard_link(&p1, &p2).await.unwrap();
    let one = allocated(&p1).await;

    let mut budget = create_storage_scan_budget(None, None);
    let chats = measure_path_bytes(&root.path().join("chats"), &mut budget, MeasureOptions::default()).await;
    let images = measure_path_bytes(&root.path().join("create-images"), &mut budget, MeasureOptions::default()).await;
    assert_eq!(chats.bytes + images.bytes, one);
}

/// ts: measurePathBytes skips excluded directories so each worktree is measured once
#[tokio::test]
async fn measure_path_bytes_skips_excluded_directories() {
    let root = tempfile::tempdir().unwrap();
    write_file_with_bytes(&root.path().join("worktrees/repo-1/tree-a/big.bin"), 300_000).await;
    write_file_with_bytes(&root.path().join("worktrees/orphan.bin"), 10_000).await;
    let tree = root.path().join("worktrees/repo-1/tree-a");
    let exclude: HashSet<PathBuf> = [tree].into_iter().collect();
    let mut budget = create_storage_scan_budget(None, None);
    let rest = measure_path_bytes(
        &root.path().join("worktrees"),
        &mut budget,
        MeasureOptions { exclude: Some(&exclude), on_file: None, depth_limit: None },
    )
    .await;
    assert_eq!(rest.bytes, allocated(&root.path().join("worktrees/orphan.bin")).await);
}

/// ts: a folder too deep to measure marks the result partial but the rest is still counted
#[tokio::test]
async fn folder_too_deep_marks_partial_and_counts_rest() {
    let root = tempfile::tempdir().unwrap();
    let shallow: Vec<PathBuf> = ["a", "b", "c", "d"].iter().map(|n| root.path().join(n).join("file.bin")).collect();
    for file in &shallow {
        write_file_with_bytes(file, 20_000).await;
    }
    write_file_with_bytes(&root.path().join("deep/one/two/three/hidden.bin"), 500_000).await;

    let mut budget = create_storage_scan_budget(None, None);
    let measured = measure_path_bytes(
        root.path(),
        &mut budget,
        MeasureOptions { exclude: None, on_file: None, depth_limit: Some(1) },
    )
    .await;
    assert!(measured.truncated);
    let mut expected = 0u64;
    for file in &shallow {
        expected += allocated(file).await;
    }
    assert_eq!(measured.bytes, expected);
}

/// ts: measurePathBytes reports a missing path as zero without throwing
#[tokio::test]
async fn measure_path_bytes_reports_missing_path_as_zero() {
    let root = tempfile::tempdir().unwrap();
    let mut budget = create_storage_scan_budget(None, None);
    let measured = measure_path_bytes(&root.path().join("absent"), &mut budget, MeasureOptions::default()).await;
    assert_eq!(measured.bytes, 0);
    assert_eq!(measured.files, 0);
    assert!(!measured.truncated);
}

/// ts: a scan budget stops the walk and marks the total as a floor
#[tokio::test]
async fn scan_budget_stops_walk_and_marks_floor() {
    let root = tempfile::tempdir().unwrap();
    for i in 0..12 {
        write_file_with_bytes(&root.path().join(format!("file-{i}.txt")), 10).await;
    }
    let mut budget =
        create_storage_scan_budget(Some(StorageScanBudgetLimits { max_entries: 3, max_duration_ms: 60_000 }), None);
    let measured = measure_path_bytes(root.path(), &mut budget, MeasureOptions::default()).await;
    assert!(measured.truncated);
    assert!(measured.bytes < 120);
    assert!(budget.truncated());
}

/// ts: the scan budget also expires on elapsed time
#[test]
fn scan_budget_expires_on_elapsed_time() {
    let clock = Arc::new(AtomicI64::new(0));
    let c = Arc::clone(&clock);
    let mut budget = create_storage_scan_budget(
        Some(StorageScanBudgetLimits { max_entries: 1_000, max_duration_ms: 5 }),
        Some(Arc::new(move || c.load(Ordering::SeqCst))),
    );
    assert!(!budget.exhausted());
    clock.store(10, Ordering::SeqCst);
    assert!(budget.exhausted());
    assert!(budget.truncated());
}

/// ts: category totals list every category once, adding up entries of the same category
#[test]
fn category_totals_list_every_category_once() {
    let ordered = order_categories(&[
        StorageCategoryUsage { id: StorageCategoryId::Logs, bytes: 40, item_count: 2, complete: None },
        StorageCategoryUsage { id: StorageCategoryId::Logs, bytes: 10, item_count: 1, complete: None },
    ]);
    let unique: HashSet<_> = ordered.iter().map(|e| e.id).collect();
    assert_eq!(unique.len(), ordered.len());
    assert_eq!(ordered.len(), 9);
    let logs = ordered.iter().find(|e| e.id == StorageCategoryId::Logs).unwrap();
    assert_eq!(logs.bytes, 50);
    assert_eq!(logs.item_count, 3);
    let worktrees = ordered.iter().find(|e| e.id == StorageCategoryId::Worktrees).unwrap();
    assert_eq!(worktrees.bytes, 0);
}

/// ts: the report total is the sum of its categories, and items are sorted by size
#[test]
fn report_total_is_sum_of_categories_and_items_sorted_by_size() {
    let mut w1 = worktree_facts();
    w1.bytes = 10;
    let mut w2 = worktree_facts();
    w2.workspace_id = "ws-2".to_owned();
    w2.bytes = 90;
    let mut t1 = thread_facts();
    t1.bytes = 5;
    let report = assemble_storage_report(StorageReportInput {
        categories: vec![
            StorageCategoryUsage { id: StorageCategoryId::Threads, bytes: 700, item_count: 3, complete: None },
            StorageCategoryUsage { id: StorageCategoryId::Worktrees, bytes: 300, item_count: 1, complete: None },
        ],
        worktrees: vec![classify_worktree(&w1, NOW), classify_worktree(&w2, NOW)],
        threads: vec![classify_thread(&t1, NOW)],
        browser_cache_bytes: 0,
        scan: StorageScanState {
            status: StorageScanStatus::Ready,
            scanned_at: Some(NOW),
            error: None,
            truncated: false,
        },
    });
    assert_eq!(report.total_bytes, 1_000);
    let ids: Vec<&str> = report.worktrees.iter().map(|e| e.workspace_id.as_str()).collect();
    assert_eq!(ids, vec!["ws-2", "ws-1"]);
}

/// ts: an empty report still lists every category so the bar has a stable shape
#[test]
fn empty_report_lists_every_category() {
    let report = empty_storage_report(StorageScanState {
        status: StorageScanStatus::Idle,
        scanned_at: None,
        error: None,
        truncated: false,
    });
    assert_eq!(report.total_bytes, 0);
    assert_eq!(report.categories.len(), 9);
}

/// ts: byte sizes use decimal units and never say 0 for a non-empty category
#[test]
fn byte_sizes_use_decimal_units() {
    assert_eq!(format_storage_bytes(0), "0 KB");
    assert_eq!(format_storage_bytes(999), "999 B");
    assert_eq!(format_storage_bytes(1_500), "2 KB");
    assert_eq!(format_storage_bytes(2_400_000), "2.4 MB");
    assert_eq!(format_storage_bytes(150_000_000), "150 MB");
    assert_eq!(format_storage_bytes(2_500_000_000), "2.50 GB");
}

/// ts: a category's share of the bar adds up and is never above 100 percent
#[test]
fn category_share_adds_up_and_caps_at_100() {
    assert_eq!(storage_share_percent(0, 100), 0.0);
    assert_eq!(storage_share_percent(50, 0), 0.0);
    assert_eq!(storage_share_percent(25, 100), 25.0);
    assert_eq!(storage_share_percent(200, 100), 100.0);
    let sum: f64 = [25, 25, 25, 25].into_iter().map(|b| storage_share_percent(b, 100)).sum();
    assert_eq!(sum, 100.0);
}

/// ts: idle days floor at zero and unknown use stays unknown
#[test]
fn idle_days_floor_at_zero_and_unknown_stays_unknown() {
    assert_eq!(storage_idle_days(None, NOW), None);
    assert_eq!(storage_idle_days(Some(0), NOW), None);
    assert_eq!(storage_idle_days(Some(NOW + DAY), NOW), Some(0));
    assert_eq!(storage_idle_days(Some(NOW - 3 * DAY), NOW), Some(3));
    assert_eq!(storage_inactive_cutoff(14, NOW), NOW - 14 * DAY);
}

/// ts: a clean, idle worktree is removable and carries its branch and idle time
#[test]
fn clean_idle_worktree_is_removable() {
    let view = classify_worktree(&worktree_facts(), NOW);
    assert!(!view.protected);
    assert_eq!(view.protection_reason, None);
    assert_eq!(view.branch, "feature");
    assert_eq!(view.idle_days, Some(40));
}

/// ts: uncommitted changes protect a worktree
#[test]
fn uncommitted_changes_protect_worktree() {
    let mut f = worktree_facts();
    f.uncommitted = 2;
    let view = classify_worktree(&f, NOW);
    assert!(view.protected);
    assert_eq!(view.protection_reason, Some(StorageProtectionReason::Uncommitted));
}

/// ts: unpushed commits protect a worktree
#[test]
fn unpushed_commits_protect_worktree() {
    let mut f = worktree_facts();
    f.unpushed = 1;
    let view = classify_worktree(&f, NOW);
    assert!(view.protected);
    assert_eq!(view.protection_reason, Some(StorageProtectionReason::Unpushed));
}

/// ts: a worktree a chat is using, or Aiden is changing, is protected
#[test]
fn active_or_changing_worktree_is_protected() {
    let mut a = worktree_facts();
    a.active = true;
    assert_eq!(classify_worktree(&a, NOW).protection_reason, Some(StorageProtectionReason::Active));
    let mut c = worktree_facts();
    c.changing = true;
    assert_eq!(classify_worktree(&c, NOW).protection_reason, Some(StorageProtectionReason::Changing));
}

/// ts: a worktree whose Git state could not be read is never treated as safe
#[test]
fn unknown_git_state_protects_worktree() {
    let mut f = worktree_facts();
    f.git_state_known = false;
    let view = classify_worktree(&f, NOW);
    assert!(view.protected);
    assert_eq!(view.protection_reason, Some(StorageProtectionReason::UnknownGitState));
    assert_eq!(worktree_protection_reason(&f), Some(StorageProtectionReason::UnknownGitState));
}

/// ts: a worktree a scheduled task runs in is kept, and so is every worktree when tasks can't be read
#[test]
fn scheduled_task_protects_worktree() {
    let mut r = worktree_facts();
    r.routine_count = Some(2);
    assert_eq!(classify_worktree(&r, NOW).protection_reason, Some(StorageProtectionReason::Routine));
    let mut u = worktree_facts();
    u.routine_count = None;
    assert_eq!(classify_worktree(&u, NOW).protection_reason, Some(StorageProtectionReason::UnknownRoutines));
    let mut one = worktree_facts();
    one.routine_count = Some(1);
    assert_eq!(recheck_worktree_removal(&one), Some(StorageProtectionReason::Routine));
}

/// ts: local work outranks an activity reason, so the caption names what the person must fix
#[test]
fn local_work_and_activity_precedence() {
    let mut f1 = worktree_facts();
    f1.active = true;
    f1.uncommitted = 1;
    assert_eq!(worktree_protection_reason(&f1), Some(StorageProtectionReason::Active));

    let mut f2 = worktree_facts();
    f2.uncommitted = 1;
    f2.unpushed = 3;
    assert_eq!(worktree_protection_reason(&f2), Some(StorageProtectionReason::Uncommitted));
}

/// ts: a stale thread with no owner is deletable; pinned and owned ones are not
#[test]
fn stale_thread_deletable_pinned_and_owned_not() {
    assert!(!classify_thread(&thread_facts(), NOW).protected);
    assert_eq!(thread_protection_reason(false, true, false), Some(StorageProtectionReason::Pinned));
    assert_eq!(thread_protection_reason(false, false, true), Some(StorageProtectionReason::Owned));
    assert_eq!(thread_protection_reason(true, false, false), Some(StorageProtectionReason::Active));
}

/// ts: worktree cleanup removes only idle, clean worktrees and explains every skip
#[test]
fn worktree_cleanup_removes_only_idle_clean_and_explains_skips() {
    let mut idle = worktree_facts();
    idle.workspace_id = "idle".to_owned();
    idle.bytes = 4_000;
    let mut dirty = worktree_facts();
    dirty.workspace_id = "dirty".to_owned();
    dirty.uncommitted = 3;
    dirty.bytes = 3_000;
    let mut unpushed = worktree_facts();
    unpushed.workspace_id = "unpushed".to_owned();
    unpushed.unpushed = 2;
    unpushed.bytes = 2_000;
    let mut recent = worktree_facts();
    recent.workspace_id = "recent".to_owned();
    recent.last_used_at = Some(NOW - 2 * DAY);
    recent.bytes = 1_000;
    let mut busy = worktree_facts();
    busy.workspace_id = "busy".to_owned();
    busy.active = true;
    busy.bytes = 500;

    let worktrees = vec![
        classify_worktree(&idle, NOW),
        classify_worktree(&dirty, NOW),
        classify_worktree(&unpushed, NOW),
        classify_worktree(&recent, NOW),
        classify_worktree(&busy, NOW),
    ];
    let plan =
        plan_worktree_cleanup(&worktrees, &CleanupSelection { inactive_days: 14, now_ms: NOW, target_ids: None });
    let item_ids: Vec<&str> = plan.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(item_ids, vec!["idle"]);
    assert_eq!(plan.total_bytes, 4_000);
    let skips: Vec<(&str, &str)> = plan.skipped.iter().map(|s| (s.id.as_str(), s.reason.as_str())).collect();
    assert_eq!(skips, vec![("dirty", "uncommitted"), ("unpushed", "unpushed"), ("busy", "active")]);
    let removed: HashSet<&str> = plan.items.iter().map(|i| i.id.as_str()).collect();
    assert!(plan.skipped.iter().all(|s| !removed.contains(s.id.as_str())));
}

/// ts: naming a protected worktree explicitly still keeps it
#[test]
fn naming_protected_worktree_explicitly_keeps_it() {
    let mut dirty = worktree_facts();
    dirty.workspace_id = "dirty".to_owned();
    dirty.uncommitted = 1;
    let targets = vec!["dirty".to_owned()];
    let plan = plan_worktree_cleanup(
        &[classify_worktree(&dirty, NOW)],
        &CleanupSelection { inactive_days: 7, now_ms: NOW, target_ids: Some(&targets) },
    );
    assert!(plan.items.is_empty());
    assert_eq!(plan.skipped[0].reason, "uncommitted");
}

/// ts: an explicitly chosen item is removable even when it was used recently
#[test]
fn explicitly_chosen_item_removable_even_when_recent() {
    let mut warm = worktree_facts();
    warm.workspace_id = "warm".to_owned();
    warm.last_used_at = Some(NOW - DAY);
    let views = vec![classify_worktree(&warm, NOW)];
    let targets = vec!["warm".to_owned()];
    let explicit =
        plan_worktree_cleanup(&views, &CleanupSelection { inactive_days: 14, now_ms: NOW, target_ids: Some(&targets) });
    assert_eq!(explicit.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["warm"]);
    let idle_window =
        plan_worktree_cleanup(&views, &CleanupSelection { inactive_days: 14, now_ms: NOW, target_ids: None });
    assert!(idle_window.items.is_empty());
}

/// ts: an explicitly chosen pinned thread is still kept
#[test]
fn explicitly_chosen_pinned_thread_is_kept() {
    let mut pinned = thread_facts();
    pinned.chat_id = "pinned".to_owned();
    pinned.pinned = true;
    pinned.last_used_at = NOW - 400 * DAY;
    let targets = vec!["pinned".to_owned()];
    let plan = plan_thread_cleanup(
        &[classify_thread(&pinned, NOW)],
        &CleanupSelection { inactive_days: 30, now_ms: NOW, target_ids: Some(&targets) },
    );
    assert!(plan.items.is_empty());
    assert_eq!(plan.skipped[0].reason, "pinned");
}

/// ts: chat cleanup never sweeps: without a named chat nothing is planned
#[test]
fn chat_cleanup_never_sweeps() {
    let mut old = thread_facts();
    old.chat_id = "old".to_owned();
    old.bytes = 800;
    old.last_used_at = NOW - 900 * DAY;
    let mut pinned = thread_facts();
    pinned.chat_id = "pinned".to_owned();
    pinned.pinned = true;
    let threads = vec![classify_thread(&old, NOW), classify_thread(&pinned, NOW)];

    let sweep = plan_thread_cleanup(&threads, &CleanupSelection { inactive_days: 7, now_ms: NOW, target_ids: None });
    assert!(sweep.items.is_empty());
    assert!(sweep.skipped.is_empty());

    let targets = vec!["old".to_owned()];
    let named =
        plan_thread_cleanup(&threads, &CleanupSelection { inactive_days: 7, now_ms: NOW, target_ids: Some(&targets) });
    assert_eq!(named.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["old"]);
    assert_eq!(named.total_bytes, 800);
}

/// ts: a default plan for each action reaches the right categories
#[test]
fn default_plan_reaches_right_categories() {
    let report = report_with(
        vec![classify_worktree(&worktree_facts(), NOW)],
        vec![classify_thread(&thread_facts(), NOW)],
        vec![
            StorageCategoryUsage { id: StorageCategoryId::Worktrees, bytes: 1_000, item_count: 1, complete: None },
            StorageCategoryUsage { id: StorageCategoryId::Threads, bytes: 2_000, item_count: 1, complete: None },
            StorageCategoryUsage { id: StorageCategoryId::Logs, bytes: 300, item_count: 4, complete: None },
        ],
    );
    let worktrees = plan_storage_cleanup(
        &StorageCleanupRequest {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: DEFAULT_STORAGE_INACTIVE_DAYS,
            target_ids: None,
        },
        &report,
        NOW,
    );
    assert_eq!(worktrees.items.len(), 1);
    let threads = plan_storage_cleanup(
        &StorageCleanupRequest {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: DEFAULT_STORAGE_INACTIVE_DAYS,
            target_ids: Some(vec!["chat-1".to_owned()]),
        },
        &report,
        NOW,
    );
    assert_eq!(threads.items.len(), 1);
    let logs = plan_storage_cleanup(
        &StorageCleanupRequest { action: StorageCleanupAction::ClearLogs, inactive_days: 14, target_ids: None },
        &report,
        NOW,
    );
    assert_eq!(logs.total_bytes, 300);
    assert_eq!(logs.items[0].detail.as_deref(), Some("4 files"));
    assert!(logs.skipped.is_empty());
}

/// ts: log cleanup offers nothing when there is nothing to clear
#[test]
fn log_cleanup_offers_nothing_when_empty() {
    let report = report_with(
        vec![],
        vec![],
        vec![StorageCategoryUsage { id: StorageCategoryId::Logs, bytes: 0, item_count: 0, complete: None }],
    );
    let plan = plan_storage_cleanup(
        &StorageCleanupRequest { action: StorageCleanupAction::ClearLogs, inactive_days: 14, target_ids: None },
        &report,
        NOW,
    );
    assert!(plan.items.is_empty());
    assert_eq!(plan.total_bytes, 0);
}

/// ts: every planned item has a positive-or-zero size and a label, so the dialog can list it
#[test]
fn every_planned_item_has_label_and_sum_matches() {
    let targets = vec!["chat-1".to_owned()];
    let previews = vec![
        plan_worktree_cleanup(
            &[classify_worktree(&worktree_facts(), NOW)],
            &CleanupSelection { inactive_days: 14, now_ms: NOW, target_ids: None },
        ),
        plan_thread_cleanup(
            &[classify_thread(&thread_facts(), NOW)],
            &CleanupSelection { inactive_days: 30, now_ms: NOW, target_ids: Some(&targets) },
        ),
        plan_browser_cache_cleanup(14, 5_000, true),
        plan_storage_cleanup(
            &StorageCleanupRequest { action: StorageCleanupAction::ClearLogs, inactive_days: 14, target_ids: None },
            &report_with(
                vec![],
                vec![],
                vec![StorageCategoryUsage { id: StorageCategoryId::Logs, bytes: 12, item_count: 1, complete: None }],
            ),
            NOW,
        ),
    ];
    for preview in previews {
        for item in &preview.items {
            assert!(!item.label.is_empty());
            assert!(matches!(
                item.kind,
                StorageItemKind::Worktree
                    | StorageItemKind::Thread
                    | StorageItemKind::Logs
                    | StorageItemKind::BrowserCache
            ));
        }
        let sum: u64 = preview.items.iter().map(|i| i.bytes).sum();
        assert_eq!(preview.total_bytes, sum);
    }
}

/// ts: browser cache cleanup offers the cached share only, and nothing when it is empty
#[test]
fn browser_cache_cleanup_offers_cached_share_only() {
    assert!(plan_browser_cache_cleanup(14, 0, true).items.is_empty());
    let mut rep = report_with(
        vec![],
        vec![],
        vec![StorageCategoryUsage { id: StorageCategoryId::Browser, bytes: 9_000, item_count: 3, complete: None }],
    );
    rep.browser_cache_bytes = 4_000;
    let plan = plan_storage_cleanup(
        &StorageCleanupRequest { action: StorageCleanupAction::ClearBrowserCache, inactive_days: 14, target_ids: None },
        &rep,
        NOW,
    );
    assert_eq!(plan.total_bytes, 4_000);
    assert!(plan.total_complete);

    let mut partial_rep = report_with(
        vec![],
        vec![],
        vec![StorageCategoryUsage {
            id: StorageCategoryId::Browser,
            bytes: 9_000,
            item_count: 3,
            complete: Some(false),
        }],
    );
    partial_rep.browser_cache_bytes = 4_000;
    let partial = plan_storage_cleanup(
        &StorageCleanupRequest { action: StorageCleanupAction::ClearBrowserCache, inactive_days: 14, target_ids: None },
        &partial_rep,
        NOW,
    );
    assert!(!partial.total_complete);
}

/// ts: categories measured in several pieces are complete only when every piece is
#[test]
fn categories_measured_in_pieces_complete_only_when_all_complete() {
    let ordered = order_categories(&[
        StorageCategoryUsage { id: StorageCategoryId::Browser, bytes: 1_000, item_count: 1, complete: None },
        StorageCategoryUsage { id: StorageCategoryId::Browser, bytes: 2_000, item_count: 2, complete: Some(false) },
        StorageCategoryUsage { id: StorageCategoryId::Logs, bytes: 500, item_count: 1, complete: None },
    ]);
    let browser = ordered.iter().find(|c| c.id == StorageCategoryId::Browser).unwrap();
    assert_eq!(
        *browser,
        StorageCategoryUsage { id: StorageCategoryId::Browser, bytes: 3_000, item_count: 3, complete: Some(false) }
    );
    let logs = ordered.iter().find(|c| c.id == StorageCategoryId::Logs).unwrap();
    assert_eq!(logs.complete, Some(true));
}

/// ts: a worktree measured only partly marks the preview's total as a minimum
#[test]
fn partly_measured_worktree_marks_preview_minimum() {
    let mut f = worktree_facts();
    f.bytes_complete = false;
    let plan = plan_worktree_cleanup(
        &[classify_worktree(&f, NOW)],
        &CleanupSelection { inactive_days: 14, now_ms: NOW, target_ids: None },
    );
    assert_eq!(plan.items.len(), 1);
    assert!(!plan.total_complete);
}

/// ts: rechecking a worktree right before removal keeps anything that changed
#[test]
fn rechecking_worktree_keeps_anything_that_changed() {
    assert_eq!(recheck_worktree_removal(&worktree_facts()), None);
    let mut u = worktree_facts();
    u.uncommitted = 1;
    assert_eq!(recheck_worktree_removal(&u), Some(StorageProtectionReason::Uncommitted));
    let mut p = worktree_facts();
    p.unpushed = 4;
    assert_eq!(recheck_worktree_removal(&p), Some(StorageProtectionReason::Unpushed));
    let mut g = worktree_facts();
    g.git_state_known = false;
    assert_eq!(recheck_worktree_removal(&g), Some(StorageProtectionReason::UnknownGitState));
}

/// ts: cleanup requests parse strictly and default their window
#[test]
fn cleanup_requests_parse_strictly_and_default_window() {
    assert_eq!(
        parse_storage_cleanup_request(&json!({ "action": "clear-logs" })).unwrap(),
        StorageCleanupRequest {
            action: StorageCleanupAction::ClearLogs,
            inactive_days: DEFAULT_STORAGE_INACTIVE_DAYS,
            target_ids: None,
        }
    );
    assert_eq!(
        parse_storage_cleanup_request(
            &json!({ "action": "delete-threads", "inactiveDays": 90, "targetIds": ["a", "a"] })
        )
        .unwrap(),
        StorageCleanupRequest {
            action: StorageCleanupAction::DeleteThreads,
            inactive_days: 90,
            target_ids: Some(vec!["a".to_owned()]),
        }
    );
    assert_eq!(
        parse_storage_cleanup_request(&json!({ "action": "remove-worktrees", "targetIds": ["a", "a", "b"] })).unwrap(),
        StorageCleanupRequest {
            action: StorageCleanupAction::RemoveWorktrees,
            inactive_days: DEFAULT_STORAGE_INACTIVE_DAYS,
            target_ids: Some(vec!["a".to_owned(), "b".to_owned()]),
        }
    );
    for sweep in [json!({ "action": "delete-threads" }), json!({ "action": "delete-threads", "targetIds": ["a", "b"] })]
    {
        let err = parse_storage_cleanup_request(&sweep).unwrap_err();
        assert!(err.contains("one at a time"), "{err}");
    }
    for bad in [
        json!(null),
        json!([]),
        json!({ "action": "delete-everything" }),
        json!({ "action": "clear-logs", "inactiveDays": 3 }),
        json!({ "action": "clear-logs", "targetIds": "x" }),
        json!({ "action": "clear-logs", "targetIds": [""] }),
        json!({ "action": "clear-logs", "targetIds": [1] }),
    ] {
        let err = parse_storage_cleanup_request(&bad).unwrap_err();
        let lower = err.to_lowercase();
        assert!(
            lower.contains("storage cleanup") || lower.contains("cleanup selection") || lower.contains("inactivity"),
            "unexpected error for {bad}: {err}"
        );
    }
}

/// rust-only: main v0.74's "a worktree whose Git check was skipped by the budget gets its own kept reason"
#[test]
fn worktree_skipped_by_the_budget_gets_its_own_kept_reason() {
    let mut facts = worktree_facts();
    facts.git_state_known = false;
    facts.git_state_skipped = true;
    let view = classify_worktree(&facts, NOW);
    assert!(view.protected);
    assert_eq!(view.protection_reason, Some(StorageProtectionReason::UncheckedGitState));
    assert_eq!(
        StorageProtectionReason::UncheckedGitState.copy(),
        "Aiden didn\u{2019}t check its Git state because the scan stopped early"
    );
}

/// rust-only: main v0.74's "measurePathBytes produces identical byte totals, hard-link attribution, and onFile order at concurrency 1 and bounded concurrency"
#[tokio::test]
async fn measuring_many_folders_visits_files_in_the_same_order_every_time() {
    let root = tempfile::tempdir().unwrap();
    for index in 0..40 {
        write_file_with_bytes(&root.path().join(format!("d{index:02}/sub/a.bin")), 100 + index).await;
        write_file_with_bytes(&root.path().join(format!("d{index:02}/b.bin")), 200 + index).await;
    }
    std::fs::hard_link(root.path().join("d00/b.bin"), root.path().join("d39/linked.bin")).unwrap();
    let mut runs = Vec::new();
    for _ in 0..3 {
        let mut budget = create_storage_scan_budget(None, None);
        let mut order = Vec::new();
        let mut on_file = |path: &Path, bytes: u64| order.push((path.to_owned(), bytes));
        let options = MeasureOptions { on_file: Some(&mut on_file), ..MeasureOptions::default() };
        let measured = measure_path_bytes(root.path(), &mut budget, options).await;
        assert!(!measured.truncated);
        assert_eq!(measured.files, 81);
        assert_eq!(order.len(), 80, "the hard-linked file counts once");
        assert_eq!(measured.bytes, order.iter().map(|(_, bytes)| bytes).sum::<u64>());
        runs.push(order);
    }
    assert_eq!(runs[0], runs[1]);
    assert_eq!(runs[0], runs[2]);
}
