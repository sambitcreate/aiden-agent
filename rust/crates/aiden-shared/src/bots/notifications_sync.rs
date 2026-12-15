//! What the Bot notifications re-read (`renderer/lib/bot-notifications-sync.ts`).
//!
//! `bots:changed` is sent on every Bot session state change (`{ botId, session }`), so the common
//! case re-reads only that Bot's live summary. Any other change naming a Bot (a photo, an edit
//! from a phone, a routine) re-reads that Bot and the list; one naming no Bot re-reads
//! everything. A routine change also re-reads that Bot's Routines panel. `bots:attention`
//! re-reads that one Bot's summary.

use aiden_json::Value;

use super::local_pending::{PendingKeyValueStore, forget_bot_pending_changes};

/// A query cache entry's state.
#[derive(Debug, Clone, PartialEq)]
pub struct BotQueryState {
    /// Whether a refetch was requested.
    pub invalidated: bool,
    /// The cached data.
    pub data: Value,
}

/// The subset of the query cache the Bot notifications drive: prefix-keyed invalidation and
/// removal, as React Query's `invalidateQueries` / `removeQueries` work.
#[derive(Debug, Clone, Default)]
pub struct BotQueryCache {
    entries: Vec<(Vec<String>, BotQueryState)>,
    canonical_photos_generation: u64,
}

impl BotQueryCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// `setQueryData`: seed or replace one query's data.
    pub fn set_query_data(&mut self, key: &[&str], data: Value) {
        let key: Vec<String> = key.iter().map(|part| (*part).to_owned()).collect();
        if let Some((_, state)) = self.entries.iter_mut().find(|(existing, _)| *existing == key) {
            state.data = data;
        } else {
            self.entries.push((key, BotQueryState { invalidated: false, data }));
        }
    }

    /// `getQueryState`: the entry's state, or `None` when unseeded.
    pub fn query_state(&self, key: &[&str]) -> Option<&BotQueryState> {
        let key: Vec<String> = key.iter().map(|part| (*part).to_owned()).collect();
        self.entries.iter().find(|(existing, _)| *existing == key).map(|(_, state)| state)
    }

    /// Whether the query at `key` is invalidated (`None` when unseeded).
    pub fn is_invalidated(&self, key: &[&str]) -> Option<bool> {
        self.query_state(key).map(|state| state.invalidated)
    }

    /// `invalidateQueries({ queryKey })`: partial prefix match; returns how many entries matched.
    pub fn invalidate_queries(&mut self, key: &[&str]) -> usize {
        let prefix: Vec<String> = key.iter().map(|part| (*part).to_owned()).collect();
        let mut matched = 0;
        for (entry_key, state) in &mut self.entries {
            if entry_key.len() >= prefix.len() && entry_key[..prefix.len()] == prefix[..] {
                state.invalidated = true;
                matched += 1;
            }
        }
        matched
    }

    /// `removeQueries({ queryKey })`: partial prefix removal.
    pub fn remove_queries(&mut self, key: &[&str]) -> usize {
        let prefix: Vec<String> = key.iter().map(|part| (*part).to_owned()).collect();
        let before = self.entries.len();
        self.entries
            .retain(|(entry_key, _)| !(entry_key.len() >= prefix.len() && entry_key[..prefix.len()] == prefix[..]));
        before - self.entries.len()
    }

    /// How many times canonical Bot photos were invalidated.
    pub fn canonical_photos_generation(&self) -> u64 {
        self.canonical_photos_generation
    }

    /// `invalidateBotCanonicalPhotos`.
    pub fn invalidate_canonical_photos(&mut self) {
        self.canonical_photos_generation = self.canonical_photos_generation.wrapping_add(1);
    }
}

fn invalidate_for_bot_attention(cache: &mut BotQueryCache, payload: &Value) {
    let bot_id = payload.get("botId").and_then(Value::as_str).filter(|id| !id.is_empty());
    if let Some(bot_id) = bot_id {
        cache.invalidate_queries(&["bot-live-summary", bot_id]);
    }
}

/// `invalidateForBotsChanged`: keeps Bot queries and pending journals in step with a `bots:changed`
/// payload. `deleted: true` with a Bot id is the explicit host deletion receipt that fences late
/// callbacks.
pub fn invalidate_for_bots_changed(cache: &mut BotQueryCache, pending: &mut dyn PendingKeyValueStore, payload: &Value) {
    let bot_id = payload.get("botId").and_then(Value::as_str).filter(|id| !id.is_empty());

    if let Some(bot_id) = bot_id
        && payload.get("deleted") == Some(&Value::Bool(true))
    {
        forget_bot_pending_changes(pending, bot_id);
        cache.remove_queries(&["bot-open-work", bot_id]);
        cache.remove_queries(&["bot-routine-models", bot_id]);
    }
    if let Some(bot_id) = bot_id
        && payload.get("session").is_some()
    {
        cache.invalidate_queries(&["bot-live-summary", bot_id]);
        return;
    }
    cache.invalidate_canonical_photos();
    cache.invalidate_queries(&["bots"]);
    match bot_id {
        Some(bot_id) => {
            cache.invalidate_queries(&["bot", bot_id]);
            cache.invalidate_queries(&["bot-live-summary", bot_id]);
            cache.invalidate_queries(&["bot-telegram-binding", bot_id]);
            cache.invalidate_queries(&["bot-routine-models", bot_id]);
            cache.invalidate_queries(&["bot-routines", bot_id]);
        }
        None => {
            cache.invalidate_queries(&["bot"]);
            cache.invalidate_queries(&["bot-live-summary"]);
            cache.invalidate_queries(&["bot-telegram-binding"]);
            cache.invalidate_queries(&["bot-routine-models"]);
            cache.invalidate_queries(&["bot-routines"]);
            cache.invalidate_queries(&["settings"]);
        }
    }
    cache.invalidate_queries(&["bot-telegram-targets"]);
}

/// `invalidateForBotAttention`: re-read that one Bot's summary, never the whole list.
pub fn invalidate_for_bot_attention_payload(cache: &mut BotQueryCache, payload: &Value) {
    invalidate_for_bot_attention(cache, payload);
}

/// The query key helpers (`renderer/lib/queries.ts`).
pub mod keys {
    /// `queryKeys.bot(id)`.
    pub fn bot(id: &str) -> Vec<String> {
        vec!["bot".into(), id.into()]
    }
    /// `queryKeys.botLiveSummary(id)`.
    pub fn bot_live_summary(id: &str) -> Vec<String> {
        vec!["bot-live-summary".into(), id.into()]
    }
    /// `queryKeys.botRoutines(id)`.
    pub fn bot_routines(id: &str) -> Vec<String> {
        vec!["bot-routines".into(), id.into()]
    }
    /// `queryKeys.settings`.
    pub fn settings() -> Vec<String> {
        vec!["settings".into()]
    }
    /// `queryKeys.bots`.
    pub fn bots() -> Vec<String> {
        vec!["bots".into()]
    }
}
