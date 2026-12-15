//! Shared Bot memory contracts: `renderer/shared/bot-memory.ts` and the store/service
//! result shapes from `main/services/bot-memory/{store,service}.ts`.

/// Character and entry limits for one Bot's memory (`BOT_MEMORY_LIMITS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotMemoryLimits {
    /// `memoryChars`.
    pub memory_chars: usize,
    /// `userChars`.
    pub user_chars: usize,
    /// `entryChars`.
    pub entry_chars: usize,
    /// `maxEntries`.
    pub max_entries: usize,
}

/// `BOT_MEMORY_LIMITS`.
pub const BOT_MEMORY_LIMITS: BotMemoryLimits =
    BotMemoryLimits { memory_chars: 4_400, user_chars: 2_750, entry_chars: 500, max_entries: 64 };

/// `BOT_MEMORY_ENTRY_DELIMITER`.
pub const BOT_MEMORY_ENTRY_DELIMITER: &str = "\n§\n";

/// `BOT_MEMORY_REVIEW_ENTRY_KIND`.
pub const BOT_MEMORY_REVIEW_ENTRY_KIND: &str = "aiden.memory-review";

/// `BOT_MEMORY_CHANNELS.get`.
pub const BOT_MEMORY_CHANNEL_GET: &str = "bots:memory:get";
/// `BOT_MEMORY_CHANNELS.edit`.
pub const BOT_MEMORY_CHANNEL_EDIT: &str = "bots:memory:edit";
/// `BOT_MEMORY_CHANNELS.changed`.
pub const BOT_MEMORY_CHANNEL_CHANGED: &str = "bots:memory:changed";

/// Which memory store a fact belongs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotMemoryTarget {
    /// `MEMORY.md`: the Bot's own notes.
    Memory,
    /// `USER.md`: what the Bot knows about the person.
    User,
}

impl BotMemoryTarget {
    /// Both stores in TS order: `BOT_MEMORY_TARGETS`.
    pub const ALL: [Self; 2] = [Self::Memory, Self::User];

    /// The TS string (`"memory"` / `"user"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::User => "user",
        }
    }

    /// Parse `"memory"` / `"user"`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "memory" => Some(Self::Memory),
            "user" => Some(Self::User),
            _ => None,
        }
    }
}

/// `BotMemorySource`: where a memory write came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotMemorySource {
    /// An attended turn's `bot_memory` call.
    Turn,
    /// Background review.
    Review,
    /// Compaction flush.
    Compaction,
}

impl BotMemorySource {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Turn => "turn",
            Self::Review => "review",
            Self::Compaction => "compaction",
        }
    }
}

/// `BotMemoryReviewEntryData`: the data of an `aiden.memory-review` entry.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BotMemoryReviewEntryData {
    /// `review` or `compaction`.
    pub source: BotMemorySource,
    /// Entries added.
    pub added: usize,
    /// Stores written to.
    pub targets: Vec<BotMemoryTarget>,
    /// True for a failed review, and absent otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

impl BotMemoryReviewEntryData {
    /// A successful marker.
    pub fn new(source: BotMemorySource, added: usize, targets: Vec<BotMemoryTarget>) -> Self {
        Self { source, added, targets, failed: false }
    }

    /// A failed review marker.
    pub fn failed() -> Self {
        Self { source: BotMemorySource::Review, added: 0, targets: Vec::new(), failed: true }
    }
}

/// `BotMemoryEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMemoryEntry {
    /// First 16 hex of sha256(target + "\0" + text).
    pub id: String,
    /// Entry text.
    pub text: String,
}

/// `BotMemoryStoreView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMemoryStoreView {
    /// Entries in file order.
    pub entries: Vec<BotMemoryEntry>,
    /// Serialized characters used.
    pub used_chars: usize,
    /// Budget for this store.
    pub limit_chars: usize,
    /// Whether usage is over the budget.
    pub over_budget: bool,
}

/// `BotMemoryView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMemoryView {
    /// The Bot id.
    pub bot_id: String,
    /// First 16 hex of sha256 over both files.
    pub revision: String,
    /// False when a file could not be read/decoded.
    pub readable: bool,
    /// `MEMORY.md`.
    pub memory: BotMemoryStoreView,
    /// `USER.md`.
    pub user: BotMemoryStoreView,
    /// Epoch ms of the newest write, or `None` when nothing was ever saved.
    pub updated_at: Option<i64>,
}

impl BotMemoryView {
    /// The view of one store.
    pub fn store(&self, target: BotMemoryTarget) -> &BotMemoryStoreView {
        match target {
            BotMemoryTarget::Memory => &self.memory,
            BotMemoryTarget::User => &self.user,
        }
    }
}

/// `BotMemoryEdit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotMemoryEdit {
    /// Replace an entry's text by entry id.
    Replace {
        /// Store edited.
        target: BotMemoryTarget,
        /// Entry id.
        entry_id: String,
        /// New text.
        text: String,
    },
    /// Remove an entry by id.
    Remove {
        /// Store edited.
        target: BotMemoryTarget,
        /// Entry id.
        entry_id: String,
    },
    /// Erase both stores.
    Clear,
}

/// `BotMemoryEditInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMemoryEditInput {
    /// The Bot id.
    pub bot_id: String,
    /// The edit.
    pub edit: BotMemoryEdit,
}

impl BotMemoryEditInput {
    /// Convenience constructor.
    pub fn new(bot_id: impl Into<String>, edit: BotMemoryEdit) -> Self {
        Self { bot_id: bot_id.into(), edit }
    }
}

/// `BotMemoryEditErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotMemoryEditErrorCode {
    /// No entry under that id.
    EntryNotFound,
    /// Edit would exceed the budget or entry cap.
    OverBudget,
    /// Entry matched the threat scan.
    Blocked,
    /// Text or state invalid.
    Invalid,
}

impl BotMemoryEditErrorCode {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EntryNotFound => "entry_not_found",
            Self::OverBudget => "over_budget",
            Self::Blocked => "blocked",
            Self::Invalid => "invalid",
        }
    }
}

/// `BotMemoryEditResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMemoryEditResult {
    /// Whether the edit succeeded.
    pub ok: bool,
    /// Failure code when `!ok`.
    pub code: Option<BotMemoryEditErrorCode>,
    /// Failure message when `!ok`.
    pub message: Option<String>,
    /// The view after the operation.
    pub view: BotMemoryView,
}

/// `BotMemoryChangedEvent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMemoryChangedEvent {
    /// The Bot id.
    pub bot_id: String,
    /// The new revision.
    pub revision: String,
}

/// A Bot memory failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotMemoryError {
    /// `BotMemoryDeletedError`: the Bot is gone or being deleted.
    #[error("This Bot no longer exists.")]
    Deleted {
        /// The Bot id.
        bot_id: String,
    },
    /// Invalid Bot id.
    #[error("{0}")]
    InvalidBot(String),
    /// A store I/O failure.
    #[error("{0}")]
    Store(String),
    /// The memory was unreadable.
    #[error("Memory couldn't be read. The person can erase it from the Bot's Profile.")]
    Unreadable,
    /// A model failure.
    #[error("{0}")]
    Model(String),
    /// The run was cancelled.
    #[error("{0}")]
    Cancelled(String),
    /// The authority behind a review or flush was revoked or changed.
    #[error("The Bot's access changed during the memory review.")]
    AuthorityLost {
        /// What the run had already saved.
        added: usize,
        /// Targets already saved to.
        targets: Vec<BotMemoryTarget>,
        /// Why the authority no longer holds.
        reason: String,
    },
    /// A tool failure.
    #[error("{0}")]
    Tool(String),
}

impl BotMemoryError {
    /// The cancellation message used by the review scheduler (`CANCELLED`).
    pub fn review_cancelled() -> Self {
        Self::Cancelled("The memory review was cancelled.".to_owned())
    }
}
