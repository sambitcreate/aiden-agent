//! What returning to a chat with an expired prompt cache does (`renderer/lib/expired-cache-return.ts`).
//!
//! A return is opening the chat, bringing the window back, or starting to type, and it counts
//! only once the cache has lapsed, so expiry while the user sits idle never compacts. pi-vcc
//! compacts locally for free, so a return compacts on its own. LLM compaction spends model
//! tokens, so a return only offers it. Either happens at most once per cache window, keyed by the
//! request that last used the cache.

use std::collections::HashMap;

use indexmap::IndexMap;

use crate::context_pressure::ChatContextPressure;

/// Below this projected history size a return never compacts or asks to
/// (`EXPIRED_CACHE_COMPACTION_MIN_TOKENS`).
pub const EXPIRED_CACHE_COMPACTION_MIN_TOKENS: f64 = 100_000.0;
/// A return starts an automatic compaction only if the chat settles this soon after it
/// (`EXPIRED_CACHE_RETURN_GRACE_MS`).
pub const EXPIRED_CACHE_RETURN_GRACE_MS: f64 = 30_000.0;
/// The storage key of the answered windows (`HANDLED_STORAGE_KEY`).
pub const HANDLED_STORAGE_KEY: &str = "aiden.expired-cache-returns.v1";
const HANDLED_LIMIT: usize = 200;

/// The automatic compaction engine (`CompactionEngine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnEngine {
    /// Local, free compaction: a return runs it.
    Vcc,
    /// Model-written compaction: a return offers it.
    Llm,
}

/// What a decision reads (`ExpiredCacheInput`).
#[derive(Debug, Clone, Copy)]
pub struct ExpiredCacheInput<'a> {
    /// The chat's reading without the composer draft, which compaction cannot shrink.
    pub pressure: Option<&'a ChatContextPressure>,
    /// The automatic engine.
    pub engine: ReturnEngine,
    /// Nothing is running, queued, held, recorded or being sent in this chat.
    pub idle: bool,
    /// Now (epoch ms).
    pub now: f64,
}

/// When the chat's prompt cache lapses, or `None` when no lifetime is known (`promptCacheExpiresAt`).
pub fn prompt_cache_expires_at(pressure: Option<&ChatContextPressure>) -> Option<f64> {
    let cache = pressure?.prompt_cache.as_ref()?;
    Some(cache.last_request_at + cache.ttl_ms)
}

/// The expired cache window a return at `returned_at` would rebuild, keyed by the request that
/// last used the cache. A chat the runtime already compacts before its next request is left to that.
fn expired_window(pressure: Option<&ChatContextPressure>, returned_at: f64) -> Option<f64> {
    let expires_at = prompt_cache_expires_at(pressure)?;
    let pressure = pressure?;
    if returned_at < expires_at
        || pressure.should_compact
        || pressure.compressible_history_messages == 0.0
        || pressure.context_tokens < EXPIRED_CACHE_COMPACTION_MIN_TOKENS
    {
        return None;
    }
    pressure.prompt_cache.as_ref().map(|cache| cache.last_request_at)
}

/// The answered windows by chat id, oldest first.
pub type HandledReturns = IndexMap<String, f64>;

/// Where the answered windows live between launches (`HandledStore`).
pub trait HandledStore {
    /// The saved windows by chat id.
    fn load(&self) -> IndexMap<String, f64>;
    /// Saves them; best-effort, so without storage a restart may offer the same window again.
    fn save(&mut self, handled: &IndexMap<String, f64>);
}

/// The saved windows of a storage value; anything unreadable is empty.
pub fn parse_handled(raw: Option<&str>) -> IndexMap<String, f64> {
    let Some(serde_json::Value::Object(map)) = raw.and_then(|raw| serde_json::from_str(raw).ok()) else {
        return IndexMap::new();
    };
    map.into_iter()
        .filter_map(|(id, at)| {
            let at = at.as_f64()?;
            (at.fract() == 0.0 && at.abs() <= 9_007_199_254_740_991.0).then_some((id, at))
        })
        .collect()
}

/// The storage value for `handled`.
pub fn format_handled(handled: &IndexMap<String, f64>) -> String {
    let map: serde_json::Map<String, serde_json::Value> =
        handled.iter().map(|(id, at)| (id.clone(), serde_json::Value::from(*at as i64))).collect();
    serde_json::Value::Object(map).to_string()
}

/// Decides what returning to a chat with an expired prompt cache does (`ExpiredCacheReturns`).
pub struct ExpiredCacheReturns<S: HandledStore> {
    store: S,
    returned_at: HashMap<String, f64>,
    handled: Option<IndexMap<String, f64>>,
}

impl<S: HandledStore> ExpiredCacheReturns<S> {
    /// A tracker over `store`, which is read on first use.
    pub fn new(store: S) -> Self {
        Self { store, returned_at: HashMap::new(), handled: None }
    }

    /// The user came back to this chat.
    pub fn returned(&mut self, chat_id: &str, now: f64) {
        self.returned_at.insert(chat_id.to_owned(), now);
    }

    /// Whether to start a pi-vcc compaction now. Uses up the return when it says yes; the
    /// compaction itself settles the window once it has run, so one that never started is
    /// retried on the next return.
    pub fn take_automatic(&mut self, chat_id: &str, input: ExpiredCacheInput<'_>) -> bool {
        if input.engine != ReturnEngine::Vcc || !input.idle {
            return false;
        }
        let Some(&returned_at) = self.returned_at.get(chat_id) else { return false };
        if input.now - returned_at > EXPIRED_CACHE_RETURN_GRACE_MS || !self.open(chat_id, input.pressure, returned_at) {
            return false;
        }
        self.returned_at.remove(chat_id);
        true
    }

    /// The tokens the next message resends when the "Compact first?" offer for LLM compaction
    /// stands (`input.now` is not read: an offer waits as long as the return does).
    pub fn offer(&mut self, chat_id: &str, input: ExpiredCacheInput<'_>) -> Option<f64> {
        if input.engine != ReturnEngine::Llm || !input.idle {
            return None;
        }
        let returned_at = *self.returned_at.get(chat_id)?;
        self.open(chat_id, input.pressure, returned_at).then(|| input.pressure.map(|p| p.context_tokens)).flatten()
    }

    /// The expired window is answered: the user accepted or dismissed the offer, or a compaction
    /// ran after the cache lapsed. A compaction while the cache is still warm leaves the coming
    /// expiry to its own return.
    pub fn settle(&mut self, chat_id: &str, pressure: Option<&ChatContextPressure>, now: f64) {
        let Some(expires_at) = prompt_cache_expires_at(pressure) else { return };
        let Some(window) = pressure.and_then(|p| p.prompt_cache.as_ref()).map(|c| c.last_request_at) else { return };
        if now < expires_at {
            return;
        }
        self.returned_at.remove(chat_id);
        let handled = self.handled.get_or_insert_with(|| self.store.load());
        handled.shift_remove(chat_id);
        handled.insert(chat_id.to_owned(), window);
        // Keep the most recently handled chats.
        while handled.len() > HANDLED_LIMIT {
            handled.shift_remove_index(0);
        }
        self.store.save(handled);
    }

    fn open(&mut self, chat_id: &str, pressure: Option<&ChatContextPressure>, returned_at: f64) -> bool {
        let Some(window) = expired_window(pressure, returned_at) else { return false };
        self.handled.get_or_insert_with(|| self.store.load()).get(chat_id) != Some(&window)
    }
}
