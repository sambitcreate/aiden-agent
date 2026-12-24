//! Desktop Settings → Storage: profile directory inventory.
//!
//! 1:1 port of `main/services/storage-profile-inventory.ts`.

use std::sync::OnceLock;

use regex::Regex;

use crate::shared::StorageCategoryId;

/// Top-level profile entries, by the category the page shows them under.
pub const STORAGE_PROFILE_LAYOUT: &[(&str, StorageCategoryId)] = &[
    // Worktrees and their local deletion-time archival snapshots (manual recovery only).
    ("worktrees", StorageCategoryId::Worktrees),
    ("worktree-snapshots", StorageCategoryId::Snapshots),
    // Chats: transcripts, their image files, private per-chat runtime stores, and
    // Bots' conversations and memory.
    ("chats", StorageCategoryId::Threads),
    ("pi-compaction-sessions", StorageCategoryId::Threads),
    ("pi-runtime-effects.json", StorageCategoryId::Threads),
    ("pi-runtime-effects-v1.sqlite", StorageCategoryId::Threads),
    ("pi-runtime-effects-v1.sqlite-wal", StorageCategoryId::Threads),
    ("pi-runtime-effects-v1.sqlite-shm", StorageCategoryId::Threads),
    ("pi-verification-receipts.json", StorageCategoryId::Threads),
    ("pi-verification-evidence.json", StorageCategoryId::Threads),
    ("pi-verification-evidence-v2.json", StorageCategoryId::Threads),
    ("pi-verification-evidence-blobs", StorageCategoryId::Threads),
    ("subagent-runs", StorageCategoryId::Threads),
    ("subagent-runs-v2", StorageCategoryId::Threads),
    ("tool-output-spills.json", StorageCategoryId::Threads),
    ("tool-output-spills-v2.json", StorageCategoryId::Threads),
    ("tool-output-spills-blobs", StorageCategoryId::Threads),
    ("display-image-artifacts.json", StorageCategoryId::Threads),
    ("display-image-artifacts-v2.json", StorageCategoryId::Threads),
    ("display-image-artifacts-blobs", StorageCategoryId::Threads),
    ("generative-ui-artifacts.json", StorageCategoryId::Threads),
    ("generative-ui-artifacts-v2.json", StorageCategoryId::Threads),
    ("generative-ui-artifacts-blobs", StorageCategoryId::Threads),
    ("generative-ui-artifact-heights.json", StorageCategoryId::Threads),
    ("mcp-apps", StorageCategoryId::Threads),
    ("chat-pull-requests", StorageCategoryId::Threads),
    ("chat-folders", StorageCategoryId::Threads),
    ("follow-through", StorageCategoryId::Threads),
    ("interrupted-waits.json", StorageCategoryId::Threads),
    ("chat-triage.json", StorageCategoryId::Threads),
    ("chat-read-markers.json", StorageCategoryId::Threads),
    ("media-limits.json", StorageCategoryId::Threads),
    ("first-message-worktrees.json", StorageCategoryId::Threads),
    ("bots", StorageCategoryId::Threads),
    ("memory", StorageCategoryId::Threads),
    // Long-lived generated output.
    ("workspace-artifacts", StorageCategoryId::Artifacts),
    ("create-images", StorageCategoryId::Artifacts),
    ("studio-assets", StorageCategoryId::Artifacts),
    ("design-projects", StorageCategoryId::Artifacts),
    // App output the person can always live without.
    ("logs", StorageCategoryId::Logs),
    ("Crashpad", StorageCategoryId::Logs),
    ("terminal-history", StorageCategoryId::Logs),
    // Browser profiles, recordings, and Chromium caches.
    ("Partitions", StorageCategoryId::Browser),
    ("browser", StorageCategoryId::Browser),
    ("Cache", StorageCategoryId::Browser),
    ("Code Cache", StorageCategoryId::Browser),
    ("GPUCache", StorageCategoryId::Browser),
    // Downloaded models and Bot computers.
    ("voice-models", StorageCategoryId::Models),
    ("parakeet-models", StorageCategoryId::Models),
    ("form-fill-model", StorageCategoryId::Models),
    ("bot-computers", StorageCategoryId::BotComputers),
];

/// Map a top-level profile entry name to its storage category (defaulting to `Other`).
pub fn storage_category_for_entry(name: &str) -> StorageCategoryId {
    STORAGE_PROFILE_LAYOUT.iter().find(|(entry, _)| *entry == name).map_or(StorageCategoryId::Other, |(_, id)| *id)
}

/// Chromium cache folders inside a browser profile that Clear cache empties.
pub const BROWSER_CACHE_DIRECTORY_NAMES: &[&str] = &["Cache", "Code Cache", "GPUCache"];

/// Whether `name` is one of the Chromium cache directories cleared by Clear cache.
pub fn is_browser_cache_directory_name(name: &str) -> bool {
    BROWSER_CACHE_DIRECTORY_NAMES.contains(&name)
}

/// The browser partitions Aiden creates (`persist:aiden-browser-*` or `persist:aiden-bot-*`).
pub fn aiden_browser_partition_name(directory_name: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(r"^aiden-(?:browser|bot)-[A-Za-z0-9_~-]{1,200}$").expect("valid partition regex")
    });
    re.is_match(directory_name).then(|| format!("persist:{directory_name}"))
}
