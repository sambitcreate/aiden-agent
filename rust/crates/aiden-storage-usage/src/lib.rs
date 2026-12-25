//! Settings → Storage: profile inventory, budgeted disk measurement, safety
//! classification, cleanup planning, and background scan/cleanup service.
//!
//! Ports `renderer/shared/storage.ts`, `main/services/storage-profile-inventory.ts`,
//! `main/services/storage-usage-core.ts`, and `main/services/storage-usage.ts`.

#![forbid(unsafe_code)]

pub mod core;
pub mod inventory;
pub mod service;
pub mod shared;

pub use core::{
    CleanupSelection, DEFAULT_STORAGE_SCAN_LIMITS, MeasureOptions, MeasuredPath, StorageScanBudget,
    StorageScanBudgetLimits, create_storage_scan_budget, disk_bytes, measure_path_bytes, order_categories,
    plan_browser_cache_cleanup, plan_log_cleanup, plan_storage_cleanup, plan_thread_cleanup, plan_worktree_cleanup,
    recheck_worktree_removal,
};
pub use inventory::{
    BROWSER_CACHE_DIRECTORY_NAMES, STORAGE_PROFILE_LAYOUT, aiden_browser_partition_name,
    is_browser_cache_directory_name, storage_category_for_entry,
};
pub use service::{
    STORAGE_SCAN_STALE_MS, StorageBroadcastEvent, StorageBroadcastKind, StorageChatMeta, StorageCleanupScope,
    StorageItemInUseError, StorageManagedWorktree, StorageServiceDependencies, StorageServiceError,
    StorageUsageService, StorageWorkspace, ThreadPinState, WorktreeGitState, WorktreeGitStateTarget,
    create_storage_usage_service, image_hashes,
};
pub use shared::{
    DEFAULT_STORAGE_INACTIVE_DAYS, STORAGE_CATEGORIES, STORAGE_CATEGORY_IDS, STORAGE_CLEANUP_ACTIONS,
    STORAGE_INACTIVE_DAYS, StorageCategoryAction, StorageCategoryDefinition, StorageCategoryId, StorageCategoryUsage,
    StorageCleanupAction, StorageCleanupFailure, StorageCleanupPreview, StorageCleanupRequest, StorageCleanupResult,
    StorageCleanupSkipped, StorageInactiveDays, StorageItem, StorageItemKind, StorageProtectionReason, StorageReport,
    StorageReportInput, StorageScanState, StorageScanStatus, StorageThreadFacts, StorageThreadView,
    StorageWorktreeFacts, StorageWorktreeView, assemble_storage_report, classify_thread, classify_worktree,
    empty_storage_report, format_storage_bytes, is_storage_cleanup_action, is_storage_inactive_days,
    parse_storage_cleanup_request, storage_category, storage_idle_days, storage_inactive_cutoff,
    storage_protection_copy, storage_share_percent, thread_protection_reason, worktree_protection_reason,
};
