//! Bot live view IPC handlers (`bots:live:subscribe`, `bots:live:unsubscribe`, `bots:live:summary`).
//! Port of `main/handlers/bot-live.ts`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use async_trait::async_trait;

use crate::ipc::{DetachListener, IpcResult};

/// Push event channel for live Bot updates.
pub const BOT_LIVE_EVENT_CHANNEL: &str = "bots:live:event";
pub const BOT_LIVE_SUBSCRIBE_CHANNEL: &str = "bots:live:subscribe";
pub const BOT_LIVE_UNSUBSCRIBE_CHANNEL: &str = "bots:live:unsubscribe";
pub const BOT_LIVE_SUMMARY_CHANNEL: &str = "bots:live:summary";

const INACTIVE: &str = "The application document changed.";
const REVOKED: &str = "This window no longer shows that Bot.";

/// What decides whether a document shows a Bot's chat in front of the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotChatFrontInput {
    pub focused_web_contents_id: Option<i64>,
    pub owner_web_contents_id: i64,
    pub visible: bool,
    pub minimized: bool,
    pub idle_state: String,
    pub is_bubble_overlay: bool,
    pub open_bubble_bot_id: Option<String>,
}

/// Focused, on screen, someone used the Mac recently, and for an overlay, this Bot's mini chat is the open one.
pub fn is_bot_chat_in_front(bot_id: &str, input: &BotChatFrontInput) -> bool {
    if input.focused_web_contents_id != Some(input.owner_web_contents_id) {
        return false;
    }
    if !input.visible || input.minimized {
        return false;
    }
    if input.is_bubble_overlay && input.open_bubble_bot_id.as_deref() != Some(bot_id) {
        return false;
    }
    input.idle_state == "active"
}

/// The renderer document that made a live-view request.
pub trait BotLiveOwner: Send + Sync {
    fn key(&self) -> &str;
    fn is_destroyed(&self) -> bool;
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> DetachListener;
    fn send(&self, channel: &'static str, event: Value);
    fn in_front(&self, _bot_id: &str) -> bool {
        false
    }
    fn may_follow(&self, _bot_id: &str) -> bool {
        true
    }
}

/// Sink passed to `BotLiveProjectionPort::subscribe`.
pub type BotLiveSinkFn = Arc<dyn Fn(Value) -> IpcResult<()> + Send + Sync>;

/// Unsubscribe handle returned by `BotLiveProjectionPort::subscribe`.
pub type BotLiveUnsubscribe = Arc<dyn Fn() + Send + Sync>;

/// Subscription returned by `BotLiveProjectionPort::subscribe`.
pub struct BotLiveSubscription {
    pub snapshot: Value,
    pub unsubscribe: BotLiveUnsubscribe,
}

/// Host port over `BotLiveProjection`.
#[async_trait]
pub trait BotLiveProjectionPort: Send + Sync {
    async fn subscribe(&self, bot_id: &str, sink: BotLiveSinkFn) -> IpcResult<BotLiveSubscription>;
    async fn summary(&self, bot_id: &str) -> IpcResult<Value>;
}

#[derive(Default)]
struct LiveState {
    /// owner key -> bot_id -> (subscription_id, unsubscribe)
    subscriptions: HashMap<String, HashMap<String, (u64, BotLiveUnsubscribe)>>,
    owners: HashMap<String, Arc<dyn BotLiveOwner>>,
    wanted: HashMap<String, HashMap<String, u64>>,
    watched: HashMap<String, DetachListener>,
    next_request: u64,
}

type ParseBotIdFn = Arc<dyn Fn(&Value) -> IpcResult<String> + Send + Sync>;

/// Live-view handler coordinator (`registerBotLiveHandlers`).
#[derive(Clone)]
pub struct BotLiveHandlers {
    projection: Arc<dyn BotLiveProjectionPort>,
    parse_bot_id: ParseBotIdFn,
    state: Arc<Mutex<LiveState>>,
}

impl BotLiveHandlers {
    pub fn new(
        projection: Arc<dyn BotLiveProjectionPort>,
        parse_bot_id: impl Fn(&Value) -> IpcResult<String> + Send + Sync + 'static,
    ) -> Self {
        Self { projection, parse_bot_id: Arc::new(parse_bot_id), state: Arc::new(Mutex::new(LiveState::default())) }
    }

    fn release_inner(state: &Arc<Mutex<LiveState>>, owner_key: &str, bot_id: Option<&str>) {
        let to_unsub: Vec<BotLiveUnsubscribe> = {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(reqs) = guard.wanted.get_mut(owner_key) {
                match bot_id {
                    None => reqs.clear(),
                    Some(id) => {
                        reqs.remove(id);
                    }
                }
                if reqs.is_empty() {
                    guard.wanted.remove(owner_key);
                }
            }
            let mut removed = Vec::new();
            if let Some(by_bot) = guard.subscriptions.get_mut(owner_key) {
                match bot_id {
                    None => {
                        for (_, (_, unsub)) in by_bot.drain() {
                            removed.push(unsub);
                        }
                    }
                    Some(id) => {
                        if let Some((_, unsub)) = by_bot.remove(id) {
                            removed.push(unsub);
                        }
                    }
                }
                if by_bot.is_empty() {
                    guard.subscriptions.remove(owner_key);
                    guard.owners.remove(owner_key);
                }
            }
            removed
        };
        for unsub in to_unsub {
            unsub();
        }
    }

    /// `bots:live:subscribe(botId)`.
    pub async fn subscribe(&self, owner: Arc<dyn BotLiveOwner>, raw_bot_id: &Value) -> IpcResult<Value> {
        if owner.is_destroyed() {
            return Err(INACTIVE.to_owned());
        }
        let bot_id = (self.parse_bot_id)(raw_bot_id)?;
        let owner_key = owner.key().to_owned();

        let needs_watch = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            !guard.watched.contains_key(&owner_key)
        };
        if needs_watch {
            let state_for_inv = self.state.clone();
            let key_for_inv = owner_key.clone();
            let detach = owner.on_invalidated(Box::new(move || {
                {
                    let mut guard = state_for_inv.lock().unwrap_or_else(|e| e.into_inner());
                    guard.watched.remove(&key_for_inv);
                }
                Self::release_inner(&state_for_inv, &key_for_inv, None);
            }));
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.watched.entry(owner_key.clone()).or_insert(detach);
        }

        Self::release_inner(&self.state, &owner_key, Some(&bot_id));
        let request_id = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.next_request += 1;
            let req = guard.next_request;
            guard.wanted.entry(owner_key.clone()).or_default().insert(bot_id.clone(), req);
            req
        };

        if !owner.may_follow(&bot_id) {
            return Err(REVOKED.to_owned());
        }

        let revoked = Arc::new(AtomicBool::new(false));
        let sink_owner = owner.clone();
        let sink_bot_id = bot_id.clone();
        let sink_owner_key = owner_key.clone();
        let sink_revoked = revoked.clone();
        let sink_state = self.state.clone();
        let runtime = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
        let sink: BotLiveSinkFn = Arc::new(move |live_event| {
            if sink_owner.is_destroyed() {
                return Err(INACTIVE.to_owned());
            }
            if sink_revoked.load(Ordering::SeqCst) {
                return Ok(());
            }
            if !sink_owner.may_follow(&sink_bot_id) {
                sink_revoked.store(true, Ordering::SeqCst);
                let state = sink_state.clone();
                let key = sink_owner_key.clone();
                let bid = sink_bot_id.clone();
                // The projection may still hold its own lock while it sends, so ending the feed here
                // could deadlock. Release it after this send returns (TS: `queueMicrotask`).
                let release = move || {
                    let still_this_feed = {
                        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.subscriptions.get(&key).and_then(|m| m.get(&bid)).is_some_and(|(id, _)| *id == request_id)
                    };
                    if still_this_feed {
                        Self::release_inner(&state, &key, Some(&bid));
                    }
                };
                runtime.spawn(async move { release() });
                return Ok(());
            }
            sink_owner.send(BOT_LIVE_EVENT_CHANNEL, live_event);
            Ok(())
        });

        let subscription = self.projection.subscribe(&bot_id, sink).await?;

        if owner.is_destroyed() {
            (subscription.unsubscribe)();
            return Err(INACTIVE.to_owned());
        }
        if revoked.load(Ordering::SeqCst) || !owner.may_follow(&bot_id) {
            (subscription.unsubscribe)();
            return Err(REVOKED.to_owned());
        }

        let still_wanted = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.wanted.get(&owner_key).and_then(|m| m.get(&bot_id)).copied() == Some(request_id)
        };
        if !still_wanted {
            (subscription.unsubscribe)();
            return Ok(subscription.snapshot);
        }

        let replaced = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev = guard
                .subscriptions
                .entry(owner_key.clone())
                .or_default()
                .insert(bot_id, (request_id, subscription.unsubscribe));
            guard.owners.insert(owner_key, owner);
            prev.map(|(_, u)| u)
        };
        if let Some(prev) = replaced {
            prev();
        }
        Ok(subscription.snapshot)
    }

    /// `bots:live:unsubscribe(botId)`.
    pub fn unsubscribe(&self, owner: &dyn BotLiveOwner, raw_bot_id: &Value) -> IpcResult<()> {
        let bot_id = (self.parse_bot_id)(raw_bot_id)?;
        Self::release_inner(&self.state, owner.key(), Some(&bot_id));
        Ok(())
    }

    /// `bots:live:summary(botId)`.
    pub async fn summary(&self, owner: &dyn BotLiveOwner, raw_bot_id: &Value) -> IpcResult<Value> {
        if owner.is_destroyed() {
            return Err(INACTIVE.to_owned());
        }
        let bot_id = (self.parse_bot_id)(raw_bot_id)?;
        self.projection.summary(&bot_id).await
    }

    /// Whether a document showing this Bot's chat is in front of the person now.
    pub fn shown_in_front(&self, bot_id: &str) -> bool {
        let owners: Vec<Arc<dyn BotLiveOwner>> = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .subscriptions
                .iter()
                .filter(|(_, by_bot)| by_bot.contains_key(bot_id))
                .filter_map(|(key, _)| guard.owners.get(key).cloned())
                .collect()
        };
        for owner in owners {
            if !owner.is_destroyed() && owner.in_front(bot_id) {
                return true;
            }
        }
        false
    }
}
