//! Shared Settings → Storage types, protection rules, report assembly, and formatters.
//!
//! 1:1 port of `renderer/shared/storage.ts`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Every category, in the order the scan measures them (cheapest and most important first).
pub const STORAGE_CATEGORY_IDS: [StorageCategoryId; 9] = [
    StorageCategoryId::Threads,
    StorageCategoryId::Logs,
    StorageCategoryId::Artifacts,
    StorageCategoryId::Browser,
    StorageCategoryId::Models,
    StorageCategoryId::BotComputers,
    StorageCategoryId::Snapshots,
    StorageCategoryId::Other,
    StorageCategoryId::Worktrees,
];

/// Storage category identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorageCategoryId {
    Threads,
    Logs,
    Artifacts,
    Browser,
    Models,
    BotComputers,
    Snapshots,
    Other,
    Worktrees,
}

impl StorageCategoryId {
    /// Canonical kebab-case identifier matching TypeScript.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Threads => "threads",
            Self::Logs => "logs",
            Self::Artifacts => "artifacts",
            Self::Browser => "browser",
            Self::Models => "models",
            Self::BotComputers => "bot-computers",
            Self::Snapshots => "snapshots",
            Self::Other => "other",
            Self::Worktrees => "worktrees",
        }
    }
}

/// Settings section opened by a category's `Manage` action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StorageManageSection {
    #[serde(rename = "botComputers")]
    BotComputers,
    #[serde(rename = "voice")]
    Voice,
}

/// What the page offers on a category's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum StorageCategoryAction {
    ReviewWorktrees,
    ClearBrowserCache,
    ClearLogs,
    Manage { section: StorageManageSection },
}

/// Metadata describing one storage category row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageCategoryDefinition {
    pub id: StorageCategoryId,
    pub label: &'static str,
    pub description: &'static str,
    pub action: Option<StorageCategoryAction>,
}

/// All 9 storage categories in canonical scan order.
pub const STORAGE_CATEGORIES: [StorageCategoryDefinition; 9] = [
    StorageCategoryDefinition {
        id: StorageCategoryId::Threads,
        label: "Chats",
        description: "Chat history, the pictures in it, and Bots\u{2019} conversations and memory.",
        action: None,
    },
    StorageCategoryDefinition {
        id: StorageCategoryId::Logs,
        label: "Logs and diagnostics",
        description: "Diagnostic journal, crash reports and terminal scrollback.",
        action: Some(StorageCategoryAction::ClearLogs),
    },
    StorageCategoryDefinition {
        id: StorageCategoryId::Artifacts,
        label: "Artifacts and images",
        description: "Workspace artifacts, generated images and design projects.",
        action: None,
    },
    StorageCategoryDefinition {
        id: StorageCategoryId::Browser,
        label: "Browser data",
        description: "What the built-in browser and Bots\u{2019} browsers saved: sign-ins, site data and cached pages.",
        action: Some(StorageCategoryAction::ClearBrowserCache),
    },
    StorageCategoryDefinition {
        id: StorageCategoryId::Models,
        label: "Voice and helper models",
        description: "On-device speech and form-filling models Aiden downloaded.",
        action: Some(StorageCategoryAction::Manage { section: StorageManageSection::Voice }),
    },
    StorageCategoryDefinition {
        id: StorageCategoryId::BotComputers,
        label: "Bot computers",
        description: "The macOS base image and each Bot\u{2019}s own computer.",
        action: Some(StorageCategoryAction::Manage { section: StorageManageSection::BotComputers }),
    },
    StorageCategoryDefinition {
        id: StorageCategoryId::Snapshots,
        label: "Removed worktree snapshots",
        description: "Local snapshots captured when removing a worktree with changes, kept on disk for manual recovery only (no in-app restore).",
        action: None,
    },
    StorageCategoryDefinition {
        id: StorageCategoryId::Other,
        label: "Other app data",
        description: "Settings, paired devices, agent runtimes and Aiden\u{2019}s own caches.",
        action: None,
    },
    StorageCategoryDefinition {
        id: StorageCategoryId::Worktrees,
        label: "Worktrees",
        description: "Copies of your projects Aiden made for coding chats.",
        action: Some(StorageCategoryAction::ReviewWorktrees),
    },
];

/// Look up the static definition for a category id.
pub fn storage_category(id: StorageCategoryId) -> StorageCategoryDefinition {
    STORAGE_CATEGORIES.into_iter().find(|category| category.id == id).unwrap_or(STORAGE_CATEGORIES[7])
}

/// Measured usage for a single category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCategoryUsage {
    pub id: StorageCategoryId,
    pub bytes: u64,
    pub item_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub complete: Option<bool>,
}

/// Kind of removable item listed in a cleanup preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorageItemKind {
    Worktree,
    Thread,
    Logs,
    BrowserCache,
}

impl StorageItemKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Thread => "thread",
            Self::Logs => "logs",
            Self::BrowserCache => "browser-cache",
        }
    }
}

/// One removable thing a cleanup preview lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageItem {
    pub id: String,
    pub kind: StorageItemKind,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_complete: Option<bool>,
}

/// Why a worktree or chat may not be removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorageProtectionReason {
    UnknownGitState,
    UncheckedGitState,
    Active,
    Terminal,
    Changing,
    Uncommitted,
    Unpushed,
    Routine,
    UnknownRoutines,
    Pinned,
    Owned,
}

impl StorageProtectionReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownGitState => "unknown-git-state",
            Self::UncheckedGitState => "unchecked-git-state",
            Self::Active => "active",
            Self::Terminal => "terminal",
            Self::Changing => "changing",
            Self::Uncommitted => "uncommitted",
            Self::Unpushed => "unpushed",
            Self::Routine => "routine",
            Self::UnknownRoutines => "unknown-routines",
            Self::Pinned => "pinned",
            Self::Owned => "owned",
        }
    }

    pub const fn copy(self) -> &'static str {
        storage_protection_copy(self)
    }
}

/// Human-readable caption for a protection reason.
pub const fn storage_protection_copy(reason: StorageProtectionReason) -> &'static str {
    match reason {
        StorageProtectionReason::UnknownGitState => "Aiden couldn\u{2019}t read its Git state",
        StorageProtectionReason::UncheckedGitState => {
            "Aiden didn\u{2019}t check its Git state because the scan stopped early"
        }
        StorageProtectionReason::Active => "A chat is using it right now",
        StorageProtectionReason::Terminal => "A terminal is open in it",
        StorageProtectionReason::Changing => "Aiden is changing it right now",
        StorageProtectionReason::Uncommitted => "Has changes not committed to Git",
        StorageProtectionReason::Unpushed => "Has commits that aren\u{2019}t pushed",
        StorageProtectionReason::Routine => "A scheduled task runs here",
        StorageProtectionReason::UnknownRoutines => "Aiden couldn\u{2019}t check its scheduled tasks",
        StorageProtectionReason::Pinned => "Pinned in your Inbox",
        StorageProtectionReason::Owned => "Belongs to a Bot or Design project",
    }
}

/// Classified view of a managed worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageWorktreeView {
    pub workspace_id: String,
    pub name: String,
    pub branch: String,
    pub bytes: u64,
    pub bytes_complete: bool,
    pub last_used_at: Option<i64>,
    pub idle_days: Option<u64>,
    pub uncommitted: usize,
    pub unpushed: usize,
    pub protected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protection_reason: Option<StorageProtectionReason>,
}

/// Classified view of a chat thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageThreadView {
    pub chat_id: String,
    pub title: String,
    pub bytes: u64,
    pub bytes_complete: bool,
    pub image_count: usize,
    pub last_used_at: i64,
    pub idle_days: u64,
    pub protected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protection_reason: Option<StorageProtectionReason>,
}

/// Input facts used to classify a managed worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageWorktreeFacts {
    pub workspace_id: String,
    pub name: String,
    pub branch: String,
    pub bytes: u64,
    pub bytes_complete: bool,
    pub last_used_at: Option<i64>,
    pub uncommitted: usize,
    pub unpushed: usize,
    pub active: bool,
    pub terminal_open: bool,
    pub changing: bool,
    pub git_state_known: bool,
    /// The scan stopped before Git was asked, which is not a failed read.
    pub git_state_skipped: bool,
    pub routine_count: Option<usize>,
}

/// The first reason a worktree must be kept, or `None` when removing it loses nothing.
pub fn worktree_protection_reason(facts: &StorageWorktreeFacts) -> Option<StorageProtectionReason> {
    if !facts.git_state_known {
        return Some(if facts.git_state_skipped {
            StorageProtectionReason::UncheckedGitState
        } else {
            StorageProtectionReason::UnknownGitState
        });
    }
    let Some(routine_count) = facts.routine_count else {
        return Some(StorageProtectionReason::UnknownRoutines);
    };
    if facts.active {
        return Some(StorageProtectionReason::Active);
    }
    if facts.terminal_open {
        return Some(StorageProtectionReason::Terminal);
    }
    if facts.changing {
        return Some(StorageProtectionReason::Changing);
    }
    if facts.uncommitted > 0 {
        return Some(StorageProtectionReason::Uncommitted);
    }
    if facts.unpushed > 0 {
        return Some(StorageProtectionReason::Unpushed);
    }
    if routine_count > 0 {
        return Some(StorageProtectionReason::Routine);
    }
    None
}

/// Classify a managed worktree into its display/planning view.
pub fn classify_worktree(facts: &StorageWorktreeFacts, now_ms: i64) -> StorageWorktreeView {
    let reason = worktree_protection_reason(facts);
    StorageWorktreeView {
        workspace_id: facts.workspace_id.clone(),
        name: facts.name.clone(),
        branch: facts.branch.clone(),
        bytes: facts.bytes,
        bytes_complete: facts.bytes_complete,
        last_used_at: facts.last_used_at,
        idle_days: storage_idle_days(facts.last_used_at, now_ms),
        uncommitted: facts.uncommitted,
        unpushed: facts.unpushed,
        protected: reason.is_some(),
        protection_reason: reason,
    }
}

/// Input facts used to classify a chat thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageThreadFacts {
    pub chat_id: String,
    pub title: String,
    pub bytes: u64,
    pub bytes_complete: bool,
    pub image_count: usize,
    pub last_used_at: i64,
    pub active: bool,
    pub pinned: bool,
    pub owned: bool,
}

/// First reason a thread must be kept, or `None` if deletable.
pub const fn thread_protection_reason(active: bool, pinned: bool, owned: bool) -> Option<StorageProtectionReason> {
    if owned {
        return Some(StorageProtectionReason::Owned);
    }
    if active {
        return Some(StorageProtectionReason::Active);
    }
    if pinned {
        return Some(StorageProtectionReason::Pinned);
    }
    None
}

/// Classify a chat thread into its display/planning view.
pub fn classify_thread(facts: &StorageThreadFacts, now_ms: i64) -> StorageThreadView {
    let reason = thread_protection_reason(facts.active, facts.pinned, facts.owned);
    StorageThreadView {
        chat_id: facts.chat_id.clone(),
        title: facts.title.clone(),
        bytes: facts.bytes,
        bytes_complete: facts.bytes_complete,
        image_count: facts.image_count,
        last_used_at: facts.last_used_at,
        idle_days: storage_idle_days(Some(facts.last_used_at), now_ms).unwrap_or(0),
        protected: reason.is_some(),
        protection_reason: reason,
    }
}

/// Status of the background storage scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorageScanStatus {
    Idle,
    Scanning,
    Ready,
    Failed,
}

/// Metadata about the latest scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageScanState {
    pub status: StorageScanStatus,
    pub scanned_at: Option<i64>,
    pub error: Option<String>,
    pub truncated: bool,
}

/// Complete storage report for Settings → Storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageReport {
    pub total_bytes: u64,
    pub categories: Vec<StorageCategoryUsage>,
    pub worktrees: Vec<StorageWorktreeView>,
    pub threads: Vec<StorageThreadView>,
    pub browser_cache_bytes: u64,
    pub scan: StorageScanState,
}

/// Input bundle for [`assemble_storage_report`].
#[derive(Debug, Clone)]
pub struct StorageReportInput {
    pub categories: Vec<StorageCategoryUsage>,
    pub worktrees: Vec<StorageWorktreeView>,
    pub threads: Vec<StorageThreadView>,
    pub browser_cache_bytes: u64,
    pub scan: StorageScanState,
}

/// Assemble a report: sum categories and sort worktrees/threads largest-first (tie-break newest).
pub fn assemble_storage_report(input: StorageReportInput) -> StorageReport {
    let total_bytes = input.categories.iter().fold(0u64, |acc, c| acc.saturating_add(c.bytes));
    let mut worktrees = input.worktrees;
    worktrees.sort_by(|a, b| {
        b.bytes.cmp(&a.bytes).then_with(|| b.last_used_at.unwrap_or(0).cmp(&a.last_used_at.unwrap_or(0)))
    });
    let mut threads = input.threads;
    threads.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| b.last_used_at.cmp(&a.last_used_at)));
    StorageReport {
        total_bytes,
        categories: input.categories,
        worktrees,
        threads,
        browser_cache_bytes: input.browser_cache_bytes,
        scan: input.scan,
    }
}

/// Empty report with all 9 categories at 0 bytes so the bar has a stable shape.
pub fn empty_storage_report(scan: StorageScanState) -> StorageReport {
    assemble_storage_report(StorageReportInput {
        categories: STORAGE_CATEGORY_IDS
            .into_iter()
            .map(|id| StorageCategoryUsage { id, bytes: 0, item_count: 0, complete: None })
            .collect(),
        worktrees: Vec::new(),
        threads: Vec::new(),
        browser_cache_bytes: 0,
        scan,
    })
}

/// Cleanup action identifiers.
pub const STORAGE_CLEANUP_ACTIONS: [StorageCleanupAction; 4] = [
    StorageCleanupAction::RemoveWorktrees,
    StorageCleanupAction::DeleteThreads,
    StorageCleanupAction::ClearLogs,
    StorageCleanupAction::ClearBrowserCache,
];

/// Supported cleanup actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorageCleanupAction {
    RemoveWorktrees,
    DeleteThreads,
    ClearLogs,
    ClearBrowserCache,
}

impl StorageCleanupAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RemoveWorktrees => "remove-worktrees",
            Self::DeleteThreads => "delete-threads",
            Self::ClearLogs => "clear-logs",
            Self::ClearBrowserCache => "clear-browser-cache",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "remove-worktrees" => Some(Self::RemoveWorktrees),
            "delete-threads" => Some(Self::DeleteThreads),
            "clear-logs" => Some(Self::ClearLogs),
            "clear-browser-cache" => Some(Self::ClearBrowserCache),
            _ => None,
        }
    }
}

/// Inactivity thresholds offered for worktrees, in days.
pub const STORAGE_INACTIVE_DAYS: [u32; 4] = [7, 14, 30, 90];

/// Valid inactivity window in days.
pub type StorageInactiveDays = u32;

/// Default inactivity window (14 days).
pub const DEFAULT_STORAGE_INACTIVE_DAYS: StorageInactiveDays = 14;

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

pub fn is_storage_inactive_days(value: u32) -> bool {
    STORAGE_INACTIVE_DAYS.contains(&value)
}

pub fn is_storage_cleanup_action(value: &str) -> bool {
    StorageCleanupAction::parse(value).is_some()
}

/// Parsed cleanup request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanupRequest {
    pub action: StorageCleanupAction,
    pub inactive_days: StorageInactiveDays,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_ids: Option<Vec<String>>,
}

/// Strict parse of an IPC cleanup request; anything unexpected is rejected.
pub fn parse_storage_cleanup_request(value: &Value) -> Result<StorageCleanupRequest, String> {
    let Some(record) = value.as_object() else {
        return Err("Invalid storage cleanup request.".to_owned());
    };
    let action = record
        .get("action")
        .and_then(Value::as_str)
        .and_then(StorageCleanupAction::parse)
        .ok_or_else(|| "Unknown storage cleanup action.".to_owned())?;

    let inactive_days = match record.get("inactiveDays") {
        None | Some(Value::Null) => DEFAULT_STORAGE_INACTIVE_DAYS,
        // JSON has one number type: `14.0` is the same value as `14` (TS `includes`).
        Some(raw) => match raw.as_f64().and_then(|n| STORAGE_INACTIVE_DAYS.into_iter().find(|d| f64::from(*d) == n)) {
            Some(days) => days,
            None => return Err("Invalid inactivity window.".to_owned()),
        },
    };

    let target_ids = parse_target_ids(record.get("targetIds"))?;
    if action == StorageCleanupAction::DeleteThreads {
        match &target_ids {
            Some(ids) if ids.len() == 1 => {}
            _ => return Err("Chats are deleted one at a time.".to_owned()),
        }
    }

    Ok(StorageCleanupRequest { action, inactive_days, target_ids })
}

fn parse_target_ids(value: Option<&Value>) -> Result<Option<Vec<String>>, String> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let Some(arr) = raw.as_array() else {
        return Err("Invalid cleanup selection.".to_owned());
    };
    if arr.len() > 10_000 {
        return Err("Invalid cleanup selection.".to_owned());
    }
    let mut seen = HashSet::with_capacity(arr.len());
    let mut deduped = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(s) = entry.as_str() else {
            return Err("Invalid cleanup selection.".to_owned());
        };
        // TS measures `entry.length` in UTF-16 code units.
        if s.is_empty() || s.encode_utf16().count() > 256 {
            return Err("Invalid cleanup selection.".to_owned());
        }
        if seen.insert(s.to_owned()) {
            deduped.push(s.to_owned());
        }
    }
    Ok(Some(deduped))
}

/// An item intentionally left untouched by cleanup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanupSkipped {
    pub id: String,
    pub label: String,
    pub reason: String,
    pub bytes: u64,
}

/// Preview of what a cleanup action would remove and what it would keep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanupPreview {
    pub action: StorageCleanupAction,
    pub inactive_days: StorageInactiveDays,
    pub items: Vec<StorageItem>,
    pub skipped: Vec<StorageCleanupSkipped>,
    pub total_bytes: u64,
    pub total_complete: bool,
}

/// An item whose deletion failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanupFailure {
    pub id: String,
    pub label: String,
    pub reason: String,
}

/// Result of running a cleanup action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanupResult {
    pub removed: Vec<StorageItem>,
    pub skipped: Vec<StorageCleanupSkipped>,
    pub failed: Vec<StorageCleanupFailure>,
    pub freed_bytes: u64,
}

/// Whole days between `at` and `now`, floored at zero.
pub fn storage_idle_days(at: Option<i64>, now_ms: i64) -> Option<u64> {
    let at = at?;
    if at <= 0 {
        return None;
    }
    let diff = now_ms - at;
    if diff <= 0 {
        return Some(0);
    }
    Some((diff / DAY_MS) as u64)
}

/// Timestamp cutoff for `inactive_days` before `now_ms`.
pub fn storage_inactive_cutoff(inactive_days: u32, now_ms: i64) -> i64 {
    now_ms - i64::from(inactive_days) * DAY_MS
}

/// Decimal units, matching what macOS and download pages show.
pub fn format_storage_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 KB".to_owned();
    }
    if bytes < 1_000 {
        return format!("{bytes} B");
    }
    if bytes < 1_000_000 {
        let kb = (bytes as f64 / 1_000.0).round() as u64;
        return format!("{kb} KB");
    }
    if bytes < 1_000_000_000 {
        let mb = bytes as f64 / 1_000_000.0;
        if mb >= 100.0 {
            return format!("{} MB", mb.round() as u64);
        }
        return format!("{} MB", js_to_fixed(mb, 1));
    }
    let gb = bytes as f64 / 1_000_000_000.0;
    format!("{} GB", js_to_fixed(gb, 2))
}

/// `Number.prototype.toFixed` for a non-negative finite value: an exact tie
/// rounds up (Rust's formatter rounds an exact tie to even, so `2.25` would
/// print `2.2` where the TS page shows `2.3`).
fn js_to_fixed(value: f64, digits: usize) -> String {
    let rounded = format!("{value:.digits$}");
    if !value.is_finite() || value < 0.0 {
        return rounded;
    }
    // A double's exact decimal expansion has at most 1074 fractional digits.
    let exact = format!("{value:.1100}");
    let Some(dot) = exact.find('.') else {
        return rounded;
    };
    let tail = &exact[dot + 1 + digits..];
    let is_tie = tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0');
    if !is_tie {
        return rounded;
    }
    // Truncate to `digits` and add one unit in the last place.
    let mut kept: Vec<u8> = exact[..dot].bytes().chain(exact[dot + 1..dot + 1 + digits].bytes()).collect();
    let mut carry = true;
    for digit in kept.iter_mut().rev() {
        if !carry {
            break;
        }
        if *digit == b'9' {
            *digit = b'0';
        } else {
            *digit += 1;
            carry = false;
        }
    }
    if carry {
        kept.insert(0, b'1');
    }
    let int_len = kept.len() - digits;
    let int_part = String::from_utf8_lossy(&kept[..int_len]).into_owned();
    if digits == 0 {
        return int_part;
    }
    format!("{int_part}.{}", String::from_utf8_lossy(&kept[int_len..]))
}

/// A share of the total for one bar segment, in percent, rounded to 0.1.
pub fn storage_share_percent(bytes: u64, total_bytes: u64) -> f64 {
    if total_bytes == 0 || bytes == 0 {
        return 0.0;
    }
    let pct = ((bytes as f64 / total_bytes as f64) * 100.0).min(100.0);
    (pct * 10.0).round() / 10.0
}
