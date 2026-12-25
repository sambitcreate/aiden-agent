//! Bot memory domain (`main/services/bot-memory/*`).

pub mod compaction;
pub mod files;
pub mod prompt;
pub mod reach_out_claims;
pub mod recall;
pub mod review;
pub mod routing;
pub mod scan;
pub mod serve_import;
pub mod service;
pub mod store;
pub mod support;
pub mod tidy;
pub mod tool;
pub mod transcript;
pub mod types;

pub use scan::{BOT_MEMORY_BLOCKED_MESSAGE, MEMORY_SCAN_MAX_CHARS, MemoryScanResult, MemoryThreat, scan_memory_text};

pub use files::{
    BOT_MEMORY_DIRECTORY, BOT_MEMORY_TARGETS, EntryProblem, MemoryFiles, RawMemoryFile, ValidatedStore,
    bot_memory_directory, bot_memory_file, bot_memory_file_name, clean_entry_text, entry_problem, format_count,
    memory_entry_id, memory_limit, memory_revision, normalize_for_match, prefix_within, read_memory_file,
    read_memory_file_with, serialize_entries, split_entries, to_entries, used_chars, validate_entries,
};
pub use reach_out_claims::{BOT_MEMORY_REACH_OUT_CLAIM_ERROR, bot_memory_claims_no_reach_out};
pub use routing::{BOT_MEMORY_NOTES_ROUTE, BOT_MEMORY_USER_ROUTE};
pub use store::{
    BotMemoryApplyErrorCode, BotMemoryApplyOptions, BotMemoryApplyResult, BotMemoryEditOutcome, BotMemoryOperation,
    BotMemoryStore, FileBotMemoryStore, LoadedBotMemory, LoadedMemoryStore, LoadedStores, Located, MemoryFence,
    locate_entry, memory_view, store_view,
};
pub use types::{
    BOT_MEMORY_CHANNEL_CHANGED, BOT_MEMORY_CHANNEL_EDIT, BOT_MEMORY_CHANNEL_GET, BOT_MEMORY_ENTRY_DELIMITER,
    BOT_MEMORY_LIMITS, BOT_MEMORY_REVIEW_ENTRY_KIND, BotMemoryChangedEvent, BotMemoryEdit, BotMemoryEditErrorCode,
    BotMemoryEditInput, BotMemoryEditResult, BotMemoryEntry, BotMemoryError, BotMemoryLimits, BotMemoryReviewEntryData,
    BotMemorySource, BotMemoryStoreView, BotMemoryTarget, BotMemoryView,
};
