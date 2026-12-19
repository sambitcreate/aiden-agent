//! `compaction-precompute.ts`: background compaction summaries, at most one per chat.
//!
//! When an attended chat's turn ends close to its compaction trigger, the coordinator writes the
//! summary in the background on the chat's cached prefix. The summary stays usable while the chat
//! is only appended to. When compaction is due, the coordinator stores it with everything after
//! the messages it covers as the kept tail. Anything else discards it, and one still being written
//! when compaction is due is cancelled, so a turn never waits for one.
//!
//! Entries live in memory only. Each run is bounded by a timeout, the registry by a chat count.

use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_agent_core::CancelSignal;
use aiden_generation_core::contracts::{SpendingPort, UsageOwner};
use futures_util::future::BoxFuture;
use indexmap::IndexMap;

use crate::engine::CompactionResult;

const MAX_CHATS: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// `CompactionPrecomputeSnapshot`: what the chat looked like when its summary was started.
#[derive(Debug, Clone, PartialEq)]
pub struct PrecomputeSnapshot {
    /// The journal branch's entry ids, oldest first; a later branch must start with them.
    pub branch_ids: Vec<String>,
    /// Hash of the context messages the summary covers.
    pub context_key: String,
    /// How many context messages it covers.
    pub context_length: usize,
    /// The model the summary is written by.
    pub model_key: String,
    /// Hash of the memory fact lines the chat could be told.
    pub memory_key: String,
    /// Tokens the request sends besides its messages (system prompt and tools).
    pub overhead_tokens: f64,
}

struct Entry {
    run: u64,
    snapshot: PrecomputeSnapshot,
    signal: CancelSignal,
    result: Option<CompactionResult>,
}

#[derive(Default)]
struct Registry {
    entries: IndexMap<String, Entry>,
    runs: u64,
}

impl Registry {
    fn drop_entry(&mut self, chat_key: &str) -> Option<Entry> {
        let entry = self.entries.shift_remove(chat_key)?;
        entry.signal.cancel();
        Some(entry)
    }
}

/// `CompactionPrecomputes`. Clones share one registry.
#[derive(Clone)]
pub struct CompactionPrecomputes {
    registry: Arc<Mutex<Registry>>,
    max_chats: usize,
    timeout: Duration,
}

impl Default for CompactionPrecomputes {
    fn default() -> Self {
        Self::new(MAX_CHATS, TIMEOUT)
    }
}

impl CompactionPrecomputes {
    /// `createCompactionPrecomputes({ maxChats, timeoutMs })`.
    pub fn new(max_chats: usize, timeout: Duration) -> Self {
        Self { registry: Arc::default(), max_chats, timeout }
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts `run` for the chat, cancelling and replacing the chat's earlier entry.
    pub fn start<F>(&self, chat_key: &str, snapshot: PrecomputeSnapshot, run: F)
    where
        F: FnOnce(CancelSignal) -> BoxFuture<'static, Option<CompactionResult>>,
    {
        let signal = CancelSignal::new();
        let id = {
            let mut registry = self.lock();
            registry.drop_entry(chat_key);
            registry.runs += 1;
            let id = registry.runs;
            let entry = Entry { run: id, snapshot, signal: signal.clone(), result: None };
            registry.entries.insert(chat_key.to_owned(), entry);
            while registry.entries.len() > self.max_chats {
                let Some(oldest) = registry.entries.keys().next().cloned() else { break };
                registry.drop_entry(&oldest);
            }
            id
        };
        let (this, chat_key, work) = (self.clone(), chat_key.to_owned(), run(signal.clone()));
        tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                () = signal.cancelled() => None,
                done = tokio::time::timeout(this.timeout, work) => done.ok().flatten(),
            };
            let mut registry = this.lock();
            let Some(entry) = registry.entries.get_mut(&chat_key).filter(|entry| entry.run == id) else { return };
            match result {
                Some(result) => entry.result = Some(result),
                None => drop(registry.drop_entry(&chat_key)),
            }
        });
    }

    /// The snapshot of the chat's entry, written or still being written.
    pub fn current(&self, chat_key: &str) -> Option<PrecomputeSnapshot> {
        self.lock().entries.get(chat_key).map(|entry| entry.snapshot.clone())
    }

    /// Removes the chat's entry and returns it when its summary is finished. One still being
    /// written is cancelled.
    pub fn take(&self, chat_key: &str) -> Option<(PrecomputeSnapshot, CompactionResult)> {
        let entry = self.lock().drop_entry(chat_key)?;
        Some((entry.snapshot, entry.result?))
    }

    /// Cancels and drops the chat's entry: the chat stopped, moved, was deleted or compacted.
    pub fn discard(&self, chat_key: &str) {
        self.lock().drop_entry(chat_key);
    }

    /// Whether the chat has an entry, written or still being written.
    pub fn has(&self, chat_key: &str) -> bool {
        self.lock().entries.contains_key(chat_key)
    }

    /// Whether the chat has a summary being written.
    pub fn running(&self, chat_key: &str) -> bool {
        self.lock().entries.get(chat_key).is_some_and(|entry| entry.result.is_none())
    }
}

/// `chatCompactionPrecomputes`: one registry per process, for the desktop's attended chats.
pub fn chat_compaction_precomputes() -> &'static CompactionPrecomputes {
    static REGISTRY: LazyLock<CompactionPrecomputes> = LazyLock::new(CompactionPrecomputes::default);
    &REGISTRY
}

/// `chatPromptPrefixCompacted(chatId)` (`chat-prompt-cache-state.ts`): a completed compaction
/// rewrote the chat's prefix, so no side call continues the old request and no summary written
/// for it is applied.
pub fn chat_prompt_prefix_compacted(chat_id: &str) {
    aiden_agent_runtime::side_call_prefix::chat_prompt_prefix_compacted(chat_id);
    chat_compaction_precomputes().discard(chat_id);
}

/// `chatPromptGenerationStopped(chatId)`: the person stopped the chat's turn, and no background
/// summary outlives it.
pub fn chat_prompt_generation_stopped(chat_id: &str) {
    chat_compaction_precomputes().discard(chat_id);
}

/// `forgetChatPromptCacheState(chatId)`: the chat was deleted or its context profile dropped.
pub fn forget_chat_prompt_cache_state(chat_id: &str) {
    aiden_agent_runtime::side_call_prefix::forget_chat_prompt_cache_state(chat_id);
    chat_compaction_precomputes().discard(chat_id);
}

/// `precomputeWithinSpendingLimit(spending, owner)`: whether the chat's spending limit leaves room
/// for a background summary. A check that fails counts as no room.
pub fn precompute_within_spending_limit(spending: &dyn SpendingPort, owner: &UsageOwner) -> bool {
    matches!(spending.refusal(owner), Ok(None))
}

/// Whether a summary may start now: the chat is attended and generating, and under its limit.
pub type PrecomputeAllowed = Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>;

/// `PiCompactionCoordinatorOptions.precompute`.
#[derive(Clone)]
pub struct PrecomputeOptions {
    /// Where the chat's summary is kept.
    pub registry: CompactionPrecomputes,
    /// The chat.
    pub chat_key: String,
    /// Whether one may start now.
    pub allowed: PrecomputeAllowed,
    /// Share of the trigger at which one starts.
    pub fraction: f64,
}

impl PrecomputeOptions {
    /// The share of the trigger a chat's summary starts at by default.
    pub const DEFAULT_FRACTION: f64 = 0.8;
}
