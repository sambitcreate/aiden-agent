//! The Bots sidebar's per-device preferences (`renderer/lib/bot-sidebar-preferences.ts`,
//! `renderer/main/bots/use-bot-sidebar-preferences.ts`): which Bot is pinned, when each Bot's
//! chat was last open on this Mac, and the newest reply seen in it. Not part of BotDefinition,
//! never synced to phones. `since` is when the record began, so Bots never viewed here are not
//! all unread after an update.
//!
//! Unread compares a Bot's newest reply with the newest reply seen in its chat, both as main
//! timed them. Main times a reply when it starts streaming, so a view time from this window's
//! clock would hide a reply that started before the person left and finished after.

use std::collections::HashMap;
use std::rc::Rc;

pub use aiden_shared::bots::sidebar_preferences::{
    BOT_LAST_VIEWED_LIMIT, BOT_SIDEBAR_PREFERENCES_KEY, BotSidebarPreferences, is_bot_unread, last_viewed_bot_id,
    parse_bot_sidebar_preferences, serialize_bot_sidebar_preferences, with_bot_reply_seen, with_bot_viewed,
    with_pinned_bot, without_bot, without_missing_bots,
};

/// A per-window view of the sidebar preferences, kept in step across windows by storage events.
/// Storage can be missing or throw: the sidebar then works for this session only.
pub trait SidebarPreferencesStorage {
    fn get_item(&self, key: &str) -> Option<String>;
    fn set_item(&self, key: &str, value: &str) -> Result<(), String>;
}

/// The in-session fallback when a host storage refuses writes.
struct NoStorage;
impl SidebarPreferencesStorage for NoStorage {
    fn get_item(&self, _key: &str) -> Option<String> {
        None
    }
    fn set_item(&self, _key: &str, _value: &str) -> Result<(), String> {
        Err("storage unavailable".to_owned())
    }
}

type Listener = Rc<dyn Fn()>;

/// The shared store behind `useBotSidebarPreferences` and `botSidebarPreferenceActions`.
pub struct BotSidebarPreferencesStore {
    storage: Rc<dyn SidebarPreferencesStorage>,
    now: Rc<dyn Fn() -> i64>,
    listeners: HashMap<u64, Listener>,
    next_id: u64,
    cache: Option<(Option<String>, BotSidebarPreferences)>,
    /// Whether storage may hold something the cache hasn't read.
    stale: bool,
}

impl BotSidebarPreferencesStore {
    /// A store over `storage` and a clock.
    pub fn new(storage: Rc<dyn SidebarPreferencesStorage>, now: Rc<dyn Fn() -> i64>) -> Self {
        Self { storage, now, listeners: HashMap::new(), next_id: 1, cache: None, stale: true }
    }

    /// A store with no storage (session-only).
    pub fn session_only(now: Rc<dyn Fn() -> i64>) -> Self {
        Self::new(Rc::new(NoStorage), now)
    }

    fn read_raw(&self) -> Option<String> {
        self.storage.get_item(BOT_SIDEBAR_PREFERENCES_KEY)
    }

    /// `snapshot`: reads storage again only after a storage event, or while nothing is subscribed.
    pub fn snapshot(&mut self) -> BotSidebarPreferences {
        if let Some((_, value)) = &self.cache
            && !self.stale
            && !self.listeners.is_empty()
        {
            return value.clone();
        }
        let raw = self.read_raw();
        let needs_parse = match &self.cache {
            Some((cached_raw, _)) => cached_raw != &raw,
            None => true,
        };
        if needs_parse {
            let value = parse_bot_sidebar_preferences(raw.as_deref(), (self.now)());
            self.cache = Some((raw, value));
        }
        self.stale = false;
        self.cache.as_ref().map(|(_, v)| v.clone()).unwrap_or_else(|| parse_bot_sidebar_preferences(None, (self.now)()))
    }

    fn persist(&self, preferences: &BotSidebarPreferences) {
        let _ignored =
            self.storage.set_item(BOT_SIDEBAR_PREFERENCES_KEY, &serialize_bot_sidebar_preferences(preferences));
    }

    /// Writes the record once when none is stored, so `since` sticks across launches.
    pub fn persist_if_missing(&mut self) {
        let current = self.snapshot();
        if self.read_raw().is_some() {
            return;
        }
        self.persist(&current);
        self.cache = Some((self.read_raw(), current));
    }

    fn update(&mut self, change: impl FnOnce(&BotSidebarPreferences) -> BotSidebarPreferences) -> bool {
        let current = self.snapshot();
        let next = change(&current);
        if next == current {
            return false;
        }
        self.persist(&next);
        self.cache = Some((self.read_raw(), next));
        for listener in self.listeners.values() {
            listener();
        }
        true
    }

    /// Subscribes `listener`; returns its id. The first subscriber marks the cache stale because
    /// storage may have changed while nothing listened.
    pub fn subscribe(&mut self, listener: impl Fn() + 'static) -> u64 {
        if self.listeners.is_empty() {
            self.stale = true;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.listeners.insert(id, Rc::new(listener));
        id
    }

    pub fn unsubscribe(&mut self, id: u64) {
        self.listeners.remove(&id);
    }

    /// A `storage` event from another window (`key` None is a full clear).
    pub fn storage_event(&mut self, key: Option<&str>) {
        if let Some(key) = key
            && key != BOT_SIDEBAR_PREFERENCES_KEY
        {
            return;
        }
        self.stale = true;
        for listener in self.listeners.values() {
            listener();
        }
    }

    /// `togglePin`: pins the Bot, or unpins it when it is the pinned one.
    pub fn toggle_pin(&mut self, bot_id: &str) -> bool {
        self.update(|current| {
            let next = (current.pinned_bot_id.as_deref() != Some(bot_id)).then_some(bot_id);
            with_pinned_bot(current, next)
        })
    }

    /// `markViewed`: the chat was open now, showing replies up to `reply_at`.
    pub fn mark_viewed(&mut self, bot_id: &str, reply_at: Option<i64>) -> bool {
        let now = (self.now)();
        self.update(|current| with_bot_viewed(current, bot_id, now, reply_at))
    }

    /// `markReplySeen`.
    pub fn mark_reply_seen(&mut self, bot_id: &str, reply_at: Option<i64>) -> bool {
        self.update(|current| with_bot_reply_seen(current, bot_id, reply_at))
    }

    /// `prune`.
    pub fn prune(&mut self, live_ids: &std::collections::HashSet<String>) -> bool {
        self.update(|current| without_missing_bots(current, live_ids))
    }

    /// `forget`.
    pub fn forget(&mut self, bot_id: &str) -> bool {
        self.update(|current| without_bot(current, bot_id))
    }

    /// `useBotSidebarPreferences`: subscribes, writes the start record once, returns the snapshot.
    pub fn mount(&mut self, listener: impl Fn() + 'static) -> BotSidebarPreferences {
        self.mount_subscribed(listener).0
    }

    /// [`Self::mount`] also returning the subscription id so a caller can unmount.
    pub fn mount_subscribed(&mut self, listener: impl Fn() + 'static) -> (BotSidebarPreferences, u64) {
        let id = self.subscribe(listener);
        self.persist_if_missing();
        let snapshot = self.snapshot();
        (snapshot, id)
    }

    /// `useBotSidebarPreferencesWhen`: the preferences only while enabled; until then it reads
    /// nothing, subscribes to nothing and writes no record.
    pub fn preferences_when(
        &mut self,
        enabled: bool,
        listener: Option<impl Fn() + 'static>,
    ) -> Option<BotSidebarPreferences> {
        if !enabled {
            return None;
        }
        if let Some(listener) = listener {
            let _ignored = self.subscribe(listener);
        }
        self.persist_if_missing();
        Some(self.snapshot())
    }

    /// [`Self::preferences_when`] returning the subscription id while enabled, so the caller can
    /// unsubscribe when it disables or unmounts.
    pub fn preferences_when_watched(
        &mut self,
        enabled: bool,
        listener: Option<Box<dyn Fn()>>,
    ) -> Option<(BotSidebarPreferences, Option<u64>)> {
        if !enabled {
            return None;
        }
        let id = listener.map(|listener| self.subscribe(listener));
        self.persist_if_missing();
        Some((self.snapshot(), id))
    }
}
