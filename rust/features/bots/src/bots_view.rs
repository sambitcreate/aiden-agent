//! Bots routing, the Bot panel state, editor-save rebasing, the canonical photo cache and the
//! shared Bot query cache (`renderer/main/bots-view.tsx`, `renderer/main/bots/bot-page-search.ts`,
//! `renderer/main/bots/bot-panel-context.tsx`, `renderer/lib/bot-routes.ts`,
//! `renderer/lib/bot-canonical-photo-cache.ts`, `renderer/shared/bot-editor-save.ts`,
//! `renderer/shared/bots.ts`).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use serde_json::Value;

/// The crate's canonical `BotDefinition` (`renderer/shared/bots.ts`, shared with the create flow
/// and the desktop host).
pub use crate::bot_create_flow::BotDefinition;
/// `BotAvatarAppearance` (`renderer/shared/bots.ts`); the sprite's `BotAvatar` recipe.
pub use aiden_shared::bots::routes::{bot_chat_route_bot_id, bot_route_bot_id, host_bot_chat_route_key, is_bots_path};

pub use crate::sprite::{BotAvatar as BotAvatarAppearance, DEFAULT_BOT_AVATAR};

type CompletionCell<T> = Rc<RefCell<Option<Box<dyn FnOnce(T)>>>>;

/// A host callback completed later (or synchronously). Deterministic stand-in for an async IPC
/// reply: completing it never runs user code while the host call is still on the stack.
pub struct Completion<T> {
    inner: CompletionCell<T>,
}

impl<T> Clone for Completion<T> {
    fn clone(&self) -> Self {
        Self { inner: Rc::clone(&self.inner) }
    }
}

impl<T> Completion<T> {
    pub fn new(f: impl FnOnce(T) + 'static) -> Self {
        Self { inner: Rc::new(RefCell::new(Some(Box::new(f)))) }
    }

    /// Delivers the reply once; repeated calls are ignored.
    pub fn complete(&self, value: T) {
        let callback = self.inner.borrow_mut().take();
        if let Some(f) = callback {
            f(value);
        }
    }

    pub fn is_settled(&self) -> bool {
        self.inner.borrow().is_none()
    }
}

// ---------------------------------------------------------------------------
// Editor save drafts (`renderer/shared/bot-editor-save.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotEditorIdentityDraft {
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub avatar: BotAvatarAppearance,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotEditorAccessDraft {
    pub uses_full_access: bool,
    /// Full Access Web Search grant. Custom access grants Web through `other_capability_ids`.
    pub web_search_enabled: bool,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub vision_provider_id: Option<String>,
    pub vision_model_id: Option<String>,
    pub file_scope_ids: Vec<String>,
    pub shell_enabled: bool,
    pub connection_ids: Vec<String>,
    pub skill_ids: Vec<String>,
    pub other_capability_ids: Vec<String>,
}

fn same_avatar(left: &BotAvatarAppearance, right: &BotAvatarAppearance) -> bool {
    left.version == right.version && left.shape == right.shape && left.color == right.color
}

fn same_ids(left: &[String], right: &[String]) -> bool {
    left.len() == right.len() && left.iter().all(|id| right.contains(id))
}

/// Keep only fields the person changed; adopt unrelated authoritative edits.
pub fn rebase_bot_editor_identity_draft(
    draft: &BotEditorIdentityDraft,
    baseline: &BotEditorIdentityDraft,
    authoritative: &BotEditorIdentityDraft,
) -> BotEditorIdentityDraft {
    BotEditorIdentityDraft {
        name: if draft.name.trim() == baseline.name.trim() { authoritative.name.clone() } else { draft.name.clone() },
        description: if draft.description.trim() == baseline.description.trim() {
            authoritative.description.clone()
        } else {
            draft.description.clone()
        },
        instructions: if draft.instructions.trim() == baseline.instructions.trim() {
            authoritative.instructions.clone()
        } else {
            draft.instructions.clone()
        },
        avatar: if same_avatar(&draft.avatar, &baseline.avatar) {
            authoritative.avatar.clone()
        } else {
            draft.avatar.clone()
        },
    }
}

/// Three-way merge for access/model settings using the editor's original baseline.
pub fn rebase_bot_editor_access_draft(
    draft: &BotEditorAccessDraft,
    baseline: &BotEditorAccessDraft,
    authoritative: &BotEditorAccessDraft,
) -> BotEditorAccessDraft {
    // Provider and model form one binding. Keeping a user-edited model while adopting a
    // concurrently changed provider (or vice versa) can manufacture a pair that never existed in
    // either editor.
    let model_binding_changed = draft.provider_id != baseline.provider_id || draft.model_id != baseline.model_id;
    let vision_binding_changed =
        draft.vision_provider_id != baseline.vision_provider_id || draft.vision_model_id != baseline.vision_model_id;
    BotEditorAccessDraft {
        uses_full_access: if draft.uses_full_access == baseline.uses_full_access {
            authoritative.uses_full_access
        } else {
            draft.uses_full_access
        },
        web_search_enabled: if draft.web_search_enabled == baseline.web_search_enabled {
            authoritative.web_search_enabled
        } else {
            draft.web_search_enabled
        },
        provider_id: if model_binding_changed { draft.provider_id.clone() } else { authoritative.provider_id.clone() },
        model_id: if model_binding_changed { draft.model_id.clone() } else { authoritative.model_id.clone() },
        vision_provider_id: if vision_binding_changed {
            draft.vision_provider_id.clone()
        } else {
            authoritative.vision_provider_id.clone()
        },
        vision_model_id: if vision_binding_changed {
            draft.vision_model_id.clone()
        } else {
            authoritative.vision_model_id.clone()
        },
        file_scope_ids: if same_ids(&draft.file_scope_ids, &baseline.file_scope_ids) {
            authoritative.file_scope_ids.clone()
        } else {
            draft.file_scope_ids.clone()
        },
        shell_enabled: if draft.shell_enabled == baseline.shell_enabled {
            authoritative.shell_enabled
        } else {
            draft.shell_enabled
        },
        connection_ids: if same_ids(&draft.connection_ids, &baseline.connection_ids) {
            authoritative.connection_ids.clone()
        } else {
            draft.connection_ids.clone()
        },
        skill_ids: if same_ids(&draft.skill_ids, &baseline.skill_ids) {
            authoritative.skill_ids.clone()
        } else {
            draft.skill_ids.clone()
        },
        other_capability_ids: if same_ids(&draft.other_capability_ids, &baseline.other_capability_ids) {
            authoritative.other_capability_ids.clone()
        } else {
            draft.other_capability_ids.clone()
        },
    }
}

// ---------------------------------------------------------------------------
// Canonical photo cache (`renderer/lib/bot-canonical-photo-cache.ts`)
// ---------------------------------------------------------------------------

pub const BOT_CANONICAL_PHOTO_MAX_CONCURRENT: usize = 4;
pub const BOT_CANONICAL_PHOTO_CACHE_MAX_BYTES: usize = 32 * 1_048_576;
pub const BOT_CANONICAL_PHOTO_CACHE_MAX_ENTRIES: usize = 64;
pub const BOT_CANONICAL_PHOTO_MAX_BYTES: usize = 4 * 1_048_576;

/// `BotRendererCanonicalPhoto`: the revision and PNG data URL a Bot's canonical photo has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanonicalPhoto {
    pub asset_revision: String,
    pub data_url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhotoPriority {
    Visible,
    Selected,
}

impl PhotoPriority {
    fn rank(self) -> u8 {
        match self {
            Self::Visible => 0,
            Self::Selected => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanonicalPhotoLimits {
    pub max_concurrent: usize,
    pub max_bytes: usize,
    pub max_entries: usize,
}

impl Default for CanonicalPhotoLimits {
    fn default() -> Self {
        Self {
            max_concurrent: BOT_CANONICAL_PHOTO_MAX_CONCURRENT,
            max_bytes: BOT_CANONICAL_PHOTO_CACHE_MAX_BYTES,
            max_entries: BOT_CANONICAL_PHOTO_CACHE_MAX_ENTRIES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanonicalPhotoCacheStats {
    pub active: usize,
    pub queued: usize,
    pub entries: usize,
    pub bytes: usize,
}

type PhotoCompletionCell = Rc<RefCell<Option<Box<dyn FnOnce(Option<CanonicalPhoto>)>>>>;

/// Completion passed to a photo loader. Production hosts call it when the IPC read settles.
pub struct CanonicalPhotoCompletion {
    inner: PhotoCompletionCell,
}

impl Clone for CanonicalPhotoCompletion {
    fn clone(&self) -> Self {
        Self { inner: Rc::clone(&self.inner) }
    }
}

impl CanonicalPhotoCompletion {
    pub fn new(f: impl FnOnce(Option<CanonicalPhoto>) + 'static) -> Self {
        Self { inner: Rc::new(RefCell::new(Some(Box::new(f)))) }
    }

    pub fn complete(&self, value: Option<CanonicalPhoto>) {
        let callback = self.inner.borrow_mut().take();
        if let Some(f) = callback {
            f(value);
        }
    }
}

/// `decodedDataUrlBytes`.
pub fn decoded_data_url_bytes(value: &CanonicalPhoto) -> Option<usize> {
    let prefix = "data:image/png;base64,";
    let encoded = value.data_url.strip_prefix(prefix)?;
    if encoded.len() % 4 != 0 {
        return None;
    }
    let bytes = encoded.as_bytes();
    let mut padding = 0usize;
    let mut saw_padding = false;
    for (index, &byte) in bytes.iter().enumerate() {
        if byte == b'=' {
            saw_padding = true;
            padding += 1;
            if padding > 2 {
                return None;
            }
            if bytes[index + 1..].iter().any(|&next| next != b'=') {
                return None;
            }
        } else {
            if saw_padding {
                return None;
            }
            if !(byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/') {
                return None;
            }
        }
    }
    let total = (encoded.len() / 4) * 3;
    if padding > total {
        return None;
    }
    Some(total - padding)
}

#[derive(Clone)]
struct PhotoEntry {
    value: Option<CanonicalPhoto>,
    bytes: usize,
    last_used: u64,
}

#[derive(Clone)]
struct PhotoPending {
    bot_id: String,
    priority: PhotoPriority,
    epoch: u64,
}

struct PhotoSubscriber {
    id: u64,
    priority: PhotoPriority,
    listener: Rc<dyn Fn()>,
}

struct PhotoCacheState {
    entries: BTreeMap<String, PhotoEntry>,
    subscribers: BTreeMap<String, Vec<PhotoSubscriber>>,
    pending: Vec<PhotoPending>,
    active_bot_epochs: BTreeMap<String, u64>,
    active: usize,
    bytes: usize,
    clock: u64,
    epoch: u64,
    next_subscriber_id: u64,
    completed: VecDeque<(PhotoPending, Option<CanonicalPhoto>)>,
    draining: bool,
    drain_again: bool,
    idle_waiters: Vec<Rc<dyn Fn()>>,
}

type PhotoLoader = dyn Fn(&str, CanonicalPhotoCompletion);

struct PhotoCacheCore {
    loader: Rc<PhotoLoader>,
    limits: CanonicalPhotoLimits,
    state: RefCell<PhotoCacheState>,
}

/// The cache's snapshot: outer `None` is missing (`undefined`), `Some(None)` is a cached miss
/// (`null`), `Some(Some(photo))` is the canonical photo.
pub type PhotoSnapshot = Option<Option<CanonicalPhoto>>;

/// `BotCanonicalPhotoCache`: bounded concurrent reads, priority for the selected Bot, and an LRU
/// byte/entry-bounded store; dropping a Bot's last subscriber cancels its queued read.
#[derive(Clone)]
pub struct BotCanonicalPhotoCache {
    core: Rc<PhotoCacheCore>,
}

impl BotCanonicalPhotoCache {
    pub fn new(loader: impl Fn(&str, CanonicalPhotoCompletion) + 'static, limits: CanonicalPhotoLimits) -> Self {
        Self {
            core: Rc::new(PhotoCacheCore {
                loader: Rc::new(loader),
                limits,
                state: RefCell::new(PhotoCacheState {
                    entries: BTreeMap::new(),
                    subscribers: BTreeMap::new(),
                    pending: Vec::new(),
                    active_bot_epochs: BTreeMap::new(),
                    active: 0,
                    bytes: 0,
                    clock: 0,
                    epoch: 0,
                    next_subscriber_id: 1,
                    completed: VecDeque::new(),
                    draining: false,
                    drain_again: false,
                    idle_waiters: Vec::new(),
                }),
            }),
        }
    }

    pub fn with_default_limits(loader: impl Fn(&str, CanonicalPhotoCompletion) + 'static) -> Self {
        Self::new(loader, CanonicalPhotoLimits::default())
    }

    pub fn snapshot(&self, bot_id: &str) -> PhotoSnapshot {
        let mut state = self.core.state.borrow_mut();
        if !state.entries.contains_key(bot_id) {
            return None;
        }
        state.clock += 1;
        let clock = state.clock;
        let entry = state.entries.get_mut(bot_id)?;
        entry.last_used = clock;
        Some(entry.value.clone())
    }

    pub fn subscribe(
        &self,
        bot_id: &str,
        priority: PhotoPriority,
        listener: impl Fn() + 'static,
    ) -> CanonicalPhotoSubscription {
        let mut state = self.core.state.borrow_mut();
        let id = state.next_subscriber_id;
        state.next_subscriber_id += 1;
        state.subscribers.entry(bot_id.to_owned()).or_default().push(PhotoSubscriber {
            id,
            priority,
            listener: Rc::new(listener),
        });
        CanonicalPhotoSubscription {
            core: Rc::clone(&self.core),
            bot_id: bot_id.to_owned(),
            id,
            active: Rc::new(Cell::new(true)),
        }
    }

    pub fn request(&self, bot_id: &str, priority: PhotoPriority) {
        if self.core.state.borrow().entries.contains_key(bot_id) {
            let _ignored = self.snapshot(bot_id);
            return;
        }
        {
            let mut state = self.core.state.borrow_mut();
            if let Some(queued) = state.pending.iter_mut().find(|pending| pending.bot_id == bot_id) {
                if priority.rank() > queued.priority.rank() {
                    queued.priority = priority;
                }
                return;
            }
            // (the queued request is raised in place; its insertion order is kept)
            if state.active_bot_epochs.get(bot_id) == Some(&state.epoch) {
                return;
            }
            let epoch = state.epoch;
            state.pending.push(PhotoPending { bot_id: bot_id.to_owned(), priority, epoch });
        }
        self.drain();
    }

    pub fn invalidate_all(&self) {
        let active_subscribers: Vec<(String, PhotoPriority)> = {
            let mut state = self.core.state.borrow_mut();
            state.epoch += 1;
            state.entries.clear();
            state.pending.clear();
            state.bytes = 0;
            state
                .subscribers
                .iter()
                .map(|(bot_id, subscribers)| {
                    let priority = if subscribers.iter().any(|sub| sub.priority == PhotoPriority::Selected) {
                        PhotoPriority::Selected
                    } else {
                        PhotoPriority::Visible
                    };
                    (bot_id.clone(), priority)
                })
                .collect()
        };
        let listeners: Vec<Rc<dyn Fn()>> = {
            let state = self.core.state.borrow();
            state.subscribers.values().flatten().map(|sub| Rc::clone(&sub.listener)).collect()
        };
        for listener in listeners {
            listener();
        }
        for (bot_id, priority) in active_subscribers {
            self.request(&bot_id, priority);
        }
    }

    pub fn stats(&self) -> CanonicalPhotoCacheStats {
        let state = self.core.state.borrow();
        CanonicalPhotoCacheStats {
            active: state.active,
            queued: state.pending.len(),
            entries: state.entries.len(),
            bytes: state.bytes,
        }
    }

    /// Registers a callback for when no read is active or queued.
    pub fn on_idle(&self, waiter: impl Fn() + 'static) {
        self.core.state.borrow_mut().idle_waiters.push(Rc::new(waiter));
    }

    /// Processes every completed loader reply (which may start queued reads and settle more
    /// synchronous replies). Returns whether the cache is now idle.
    pub fn settle(&self) -> bool {
        self.pump();
        self.resolve_idle();
        let state = self.core.state.borrow();
        state.active == 0 && state.pending.is_empty()
    }

    pub fn is_idle(&self) -> bool {
        let state = self.core.state.borrow();
        state.active == 0 && state.pending.is_empty() && state.completed.is_empty()
    }

    /// Processes queued loader replies. Hosts whose loader completes asynchronously call this when
    /// a reply arrives; tests call it as their deterministic queue pump.
    pub fn pump(&self) {
        loop {
            let item = self.core.state.borrow_mut().completed.pop_front();
            let Some((pending, value)) = item else { break };
            let notify = self.publish(&pending, value);
            for bot_id in notify {
                self.notify_bot(&bot_id);
            }
            {
                let mut state = self.core.state.borrow_mut();
                if state.active_bot_epochs.get(&pending.bot_id) == Some(&pending.epoch) {
                    state.active_bot_epochs.remove(&pending.bot_id);
                }
                state.active = state.active.saturating_sub(1);
            }
            self.drain();
            self.resolve_idle();
        }
        self.resolve_idle();
    }

    fn drain(&self) {
        {
            let mut state = self.core.state.borrow_mut();
            if state.draining {
                state.drain_again = true;
                return;
            }
            state.draining = true;
        }
        loop {
            loop {
                let next = {
                    let mut state = self.core.state.borrow_mut();
                    if state.active >= self.core.limits.max_concurrent || state.pending.is_empty() {
                        None
                    } else {
                        let mut best = 0usize;
                        for index in 1..state.pending.len() {
                            if state.pending[index].priority.rank() > state.pending[best].priority.rank() {
                                best = index;
                            }
                        }
                        let next = state.pending.remove(best);
                        state.active += 1;
                        state.active_bot_epochs.insert(next.bot_id.clone(), next.epoch);
                        Some(next)
                    }
                };
                let Some(next) = next else { break };
                let weak = Rc::downgrade(&self.core);
                let pending = next.clone();
                let completion = CanonicalPhotoCompletion::new(move |value| {
                    if let Some(core) = weak.upgrade() {
                        core.state.borrow_mut().completed.push_back((pending.clone(), value));
                    }
                });
                (self.core.loader)(&next.bot_id, completion);
            }
            let mut state = self.core.state.borrow_mut();
            if state.drain_again {
                state.drain_again = false;
                continue;
            }
            state.draining = false;
            break;
        }
    }

    fn publish(&self, pending: &PhotoPending, value: Option<CanonicalPhoto>) -> Vec<String> {
        let mut notify = Vec::new();
        let mut state = self.core.state.borrow_mut();
        if pending.epoch != state.epoch {
            return notify;
        }
        let decoded_bytes = value.as_ref().and_then(decoded_data_url_bytes);
        let (accepted, bytes) = match (value, decoded_bytes) {
            (Some(photo), Some(bytes)) if bytes <= BOT_CANONICAL_PHOTO_MAX_BYTES => (Some(photo), bytes),
            _ => (None, 0),
        };
        let previous_bytes = state.entries.get(&pending.bot_id).map_or(0, |entry| entry.bytes);
        state.bytes = state.bytes.saturating_sub(previous_bytes);
        state.clock += 1;
        let last_used = state.clock;
        state.entries.insert(pending.bot_id.clone(), PhotoEntry { value: accepted, bytes, last_used });
        state.bytes += bytes;
        {
            let PhotoCacheState { entries, subscribers, bytes, .. } = &mut *state;
            Self::prune_locked(entries, subscribers, bytes, self.core.limits, &pending.bot_id, &mut notify);
        }
        notify.push(pending.bot_id.clone());
        notify
    }

    fn prune_locked(
        entries: &mut BTreeMap<String, PhotoEntry>,
        subscribers: &BTreeMap<String, Vec<PhotoSubscriber>>,
        bytes: &mut usize,
        limits: CanonicalPhotoLimits,
        protected_bot_id: &str,
        notify: &mut Vec<String>,
    ) {
        while *bytes > limits.max_bytes || entries.len() > limits.max_entries {
            let mut candidates: Vec<(String, bool, u64)> = entries
                .iter()
                .filter(|(bot_id, _)| bot_id.as_str() != protected_bot_id)
                .map(|(bot_id, entry)| {
                    let selected = subscribers
                        .get(bot_id)
                        .is_some_and(|subs| subs.iter().any(|sub| sub.priority == PhotoPriority::Selected));
                    (bot_id.clone(), selected, entry.last_used)
                })
                .collect();
            candidates.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.2.cmp(&right.2)));
            let Some((oldest_id, _, _)) = candidates.first().cloned() else {
                let too_big = entries.get(protected_bot_id).is_some_and(|only| only.bytes > limits.max_bytes);
                if too_big && let Some(removed) = entries.remove(protected_bot_id) {
                    *bytes = bytes.saturating_sub(removed.bytes);
                }
                break;
            };
            if let Some(removed) = entries.remove(&oldest_id) {
                *bytes = bytes.saturating_sub(removed.bytes);
                notify.push(oldest_id);
            }
        }
    }

    fn notify_bot(&self, bot_id: &str) {
        let listeners: Vec<Rc<dyn Fn()>> = {
            let state = self.core.state.borrow();
            state
                .subscribers
                .get(bot_id)
                .map(|subscribers| subscribers.iter().map(|sub| Rc::clone(&sub.listener)).collect())
                .unwrap_or_default()
        };
        for listener in listeners {
            listener();
        }
    }

    fn resolve_idle(&self) {
        let waiters = {
            let mut state = self.core.state.borrow_mut();
            if state.active != 0 || !state.pending.is_empty() {
                return;
            }
            std::mem::take(&mut state.idle_waiters)
        };
        for waiter in waiters {
            waiter();
        }
    }
}

/// The unsubscribe handle returned by [`BotCanonicalPhotoCache::subscribe`]; dropping it has the
/// same effect as calling [`Self::unsubscribe`].
pub struct CanonicalPhotoSubscription {
    core: Rc<PhotoCacheCore>,
    bot_id: String,
    id: u64,
    active: Rc<Cell<bool>>,
}

impl CanonicalPhotoSubscription {
    pub fn unsubscribe(&self) {
        if !self.active.replace(false) {
            return;
        }
        let idle_now = {
            let mut state = self.core.state.borrow_mut();
            let (empty, new_priority) = match state.subscribers.get_mut(&self.bot_id) {
                Some(subscribers) => {
                    subscribers.retain(|subscriber| subscriber.id != self.id);
                    if subscribers.is_empty() {
                        (true, None)
                    } else {
                        let selected = subscribers.iter().any(|sub| sub.priority == PhotoPriority::Selected);
                        (false, Some(if selected { PhotoPriority::Selected } else { PhotoPriority::Visible }))
                    }
                }
                None => (false, None),
            };
            if empty {
                state.subscribers.remove(&self.bot_id);
                state.pending.retain(|pending| pending.bot_id != self.bot_id);
            } else if let Some(priority) = new_priority
                && let Some(pending) = state.pending.iter_mut().find(|pending| pending.bot_id == self.bot_id)
            {
                pending.priority = priority;
            }
            state.active == 0 && state.pending.is_empty()
        };
        if idle_now {
            let waiters = {
                let mut state = self.core.state.borrow_mut();
                std::mem::take(&mut state.idle_waiters)
            };
            for waiter in waiters {
                waiter();
            }
        }
    }
}

impl Drop for CanonicalPhotoSubscription {
    fn drop(&mut self) {
        self.unsubscribe();
    }
}

/// `invalidateBotCanonicalPhotos` for a shared process-wide cache holder.
pub fn invalidate_bot_canonical_photos(cache: &BotCanonicalPhotoCache) {
    cache.invalidate_all();
}

// ---------------------------------------------------------------------------
// Routes (`renderer/lib/bot-routes.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotHistoryState {
    pub aiden_bot_list: Option<bool>,
    pub aiden_settings_anchor: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotRouteLocation {
    pub pathname: String,
    pub query: Vec<(String, String)>,
    pub state: BotHistoryState,
}

impl BotRouteLocation {
    pub fn at(pathname: impl Into<String>) -> Self {
        Self { pathname: pathname.into(), query: Vec::new(), state: BotHistoryState::default() }
    }

    pub fn parse(href: &str) -> Self {
        let without_fragment = href.split('#').next().unwrap_or(href);
        let (pathname, query_part) = match without_fragment.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (without_fragment, None),
        };
        let mut query = Vec::new();
        if let Some(query_part) = query_part {
            for pair in query_part.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                query.push((key.to_owned(), value.to_owned()));
            }
        }
        Self { pathname: pathname.to_owned(), query, state: BotHistoryState::default() }
    }

    pub fn with_state(mut self, state: BotHistoryState) -> Self {
        self.state = state;
        self
    }

    pub fn query_param(&self, name: &str) -> Option<&str> {
        self.query.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    pub fn search_str(&self) -> String {
        if self.query.is_empty() {
            return String::new();
        }
        let mut out = String::from("?");
        for (index, (key, value)) in self.query.iter().enumerate() {
            if index > 0 {
                out.push('&');
            }
            out.push_str(key);
            out.push('=');
            out.push_str(value);
        }
        out
    }

    pub fn href(&self) -> String {
        format!("{}{}", self.pathname, self.search_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotNavigation {
    pub pathname: String,
    pub query: Vec<(String, String)>,
    pub replace: bool,
    pub state: BotHistoryState,
}

impl BotNavigation {
    pub fn to(pathname: impl Into<String>) -> Self {
        Self { pathname: pathname.into(), query: Vec::new(), replace: false, state: BotHistoryState::default() }
    }

    pub fn with_query(mut self, query: Vec<(String, String)>) -> Self {
        self.query = query;
        self
    }

    pub fn replace(mut self, replace: bool) -> Self {
        self.replace = replace;
        self
    }

    pub fn with_state(mut self, state: BotHistoryState) -> Self {
        self.state = state;
        self
    }

    pub fn into_location(self) -> BotRouteLocation {
        BotRouteLocation { pathname: self.pathname, query: self.query, state: self.state }
    }
}

#[derive(Clone, Debug)]
pub struct BotRouterHistory {
    entries: Vec<BotRouteLocation>,
    index: usize,
}

impl BotRouterHistory {
    pub fn new(initial: BotRouteLocation) -> Self {
        Self { entries: vec![initial], index: 0 }
    }

    pub fn location(&self) -> &BotRouteLocation {
        &self.entries[self.index]
    }

    pub fn history_len(&self) -> usize {
        self.entries.len()
    }

    pub fn navigate(&mut self, navigation: &BotNavigation) {
        let location = navigation.clone().into_location();
        if navigation.replace {
            self.entries[self.index] = location;
        } else {
            if self.index + 1 < self.entries.len() {
                self.entries.truncate(self.index + 1);
            }
            self.entries.push(location);
            self.index = self.entries.len() - 1;
        }
    }

    pub fn href(&self) -> String {
        self.location().href()
    }
}

/// What `environment.toggle` acts on: the Bot panel in a Bot chat, nothing on other Bots pages,
/// else the workspace panel.
pub fn environment_toggle_target(pathname: &str) -> &'static str {
    if bot_chat_route_bot_id(pathname).is_some() {
        return "bot-panel";
    }
    if is_bots_path(pathname) {
        return "none";
    }
    "workspace"
}

/// The Bot's one conversation, addressed by Bot id only.
pub fn bot_chat_path(bot_id: &str) -> String {
    format!("/bots/{bot_id}/chat")
}

/// `botListLocation`: the Bot list, asked for.
pub fn bot_list_location() -> BotNavigation {
    BotNavigation::to("/bots").with_state(BotHistoryState { aiden_bot_list: Some(true), aiden_settings_anchor: None })
}

/// The history state a new history entry keeps (`nextBotListState`).
pub fn next_bot_list_state(
    current: Option<&BotHistoryState>,
    pathname: &str,
    state: BotHistoryState,
) -> BotHistoryState {
    if !is_bots_path(pathname) {
        if state.aiden_bot_list.is_none() {
            return state;
        }
        return BotHistoryState { aiden_bot_list: None, ..state };
    }
    if state.aiden_bot_list.is_some() {
        return state;
    }
    if current.and_then(|current| current.aiden_bot_list) == Some(true) {
        BotHistoryState { aiden_bot_list: Some(true), ..state }
    } else {
        state
    }
}

/// Whether the sidebar shows the Bot list rather than the workspace sidebar.
pub fn sidebar_shows_bot_list(pathname: &str, state: Option<&BotHistoryState>, inbox_view: bool) -> bool {
    if !is_bots_path(pathname) {
        return false;
    }
    !inbox_view || state.and_then(|state| state.aiden_bot_list) == Some(true)
}

thread_local! {
    static LAST_NON_BOT_HREF: RefCell<String> = RefCell::new("/".to_owned());
}

fn pathname_of(href: &str) -> &str {
    href.split(['?', '#']).next().unwrap_or(href)
}

/// Called on every resolved chat-shell navigation. Bots pages are never a back target.
pub fn remember_route(href: &str) {
    if !is_bots_path(pathname_of(href)) {
        LAST_NON_BOT_HREF.with(|last| *last.borrow_mut() = href.to_owned());
    }
}

/// Where `‹` in the Bots sidebar goes: the last page outside Bots this session, else `/`.
pub fn last_non_bot_route() -> String {
    LAST_NON_BOT_HREF.with(|last| last.borrow().clone())
}

/// The chat layout's Bots-page chrome rule (`renderer/main/chat-layout.tsx`): the workspace
/// terminal belongs to the chat column, so Bots roster pages (a `/bots...` path without a chat
/// param) hide it, and the terminal is never opened by a Bot roster.
#[derive(Clone, Copy, Debug)]
pub struct ChatLayoutChrome<'a> {
    pub pathname: &'a str,
    pub chat_id: Option<&'a str>,
    pub on_remote_host: bool,
    pub studio_surface: bool,
}

impl ChatLayoutChrome<'_> {
    pub fn bots_surface(&self) -> bool {
        is_bots_path(self.pathname)
    }

    pub fn terminal_drawer_visible(&self) -> bool {
        !(self.pathname == "/profile"
            || self.pathname == "/scheduled"
            || self.on_remote_host
            || self.studio_surface
            || (self.pathname.starts_with("/bots") && self.chat_id.is_none()))
    }
}

// ---------------------------------------------------------------------------
// Bot page targets (`renderer/main/bots/bot-page-search.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotSubpage {
    Profile,
    Instructions,
    Advanced,
    Memory,
    Interruptions,
    Learning,
    OpenWork,
    Allowed,
}

impl BotSubpage {
    pub const ALL: [BotSubpage; 8] = [
        Self::Profile,
        Self::Instructions,
        Self::Advanced,
        Self::Memory,
        Self::Interruptions,
        Self::Learning,
        Self::OpenWork,
        Self::Allowed,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Instructions => "instructions",
            Self::Advanced => "advanced",
            Self::Memory => "memory",
            Self::Interruptions => "interruptions",
            Self::Learning => "learning",
            Self::OpenWork => "open-work",
            Self::Allowed => "allowed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|page| page.as_str() == value)
    }
}

/// `parseBotPageSearch`: the per-Bot Chat activity page is gone; its old link opens Advanced.
pub fn parse_bot_page_search(page: Option<&str>) -> Option<BotSubpage> {
    if page == Some("chat-activity") {
        return Some(BotSubpage::Advanced);
    }
    page.and_then(BotSubpage::parse)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotPageKind {
    OpenWork,
    Learning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSectionKind {
    Approvals,
}

impl SettingsSectionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approvals => "approvals",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotPageTarget {
    Page(BotPageKind),
    Panel { tab: BotPanelTab, section: Option<BotAdvancedSection> },
    Settings { section: SettingsSectionKind },
}

/// Where a `/bots/$botId` link goes now.
pub fn bot_page_target(page: Option<BotSubpage>) -> BotPageTarget {
    match page {
        Some(BotSubpage::OpenWork) => BotPageTarget::Page(BotPageKind::OpenWork),
        Some(BotSubpage::Learning) => BotPageTarget::Page(BotPageKind::Learning),
        Some(BotSubpage::Memory) => BotPageTarget::Panel { tab: BotPanelTab::Memory, section: None },
        Some(BotSubpage::Instructions) => {
            BotPageTarget::Panel { tab: BotPanelTab::Advanced, section: Some(BotAdvancedSection::Instructions) }
        }
        Some(BotSubpage::Interruptions) => {
            BotPageTarget::Panel { tab: BotPanelTab::Advanced, section: Some(BotAdvancedSection::QuietHours) }
        }
        // The old "Allowed without asking" page is Settings → Approvals.
        Some(BotSubpage::Allowed) => BotPageTarget::Settings { section: SettingsSectionKind::Approvals },
        // Profile, Advanced and (through the parser) Chat activity.
        _ => BotPageTarget::Panel { tab: BotPanelTab::Advanced, section: None },
    }
}

/// `settingsLocation(section)` for the Settings sections a Bot link opens.
pub fn settings_location(section: SettingsSectionKind) -> BotNavigation {
    BotNavigation::to("/settings").with_query(vec![("section".to_owned(), section.as_str().to_owned())])
}

/// The panel `show` call and/or navigation an old `/bots/$botId?page=…` link causes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPageEffects {
    pub panel_show: Option<(BotPanelTab, BotPanelShowOptions)>,
    pub navigation: Option<BotNavigation>,
}

/// Where a `/bots/$botId` link goes now, as the effects `BotPage` runs on mount.
pub fn bot_page_effects(bot_id: &str, page: Option<&str>) -> BotPageEffects {
    let target = bot_page_target(parse_bot_page_search(page));
    match target {
        BotPageTarget::Page(_) => BotPageEffects { panel_show: None, navigation: None },
        BotPageTarget::Panel { tab, section } => BotPageEffects {
            panel_show: Some((tab, BotPanelShowOptions::for_bot(bot_id).with_section(section))),
            navigation: Some(BotNavigation::to(bot_chat_path(bot_id)).replace(true)),
        },
        BotPageTarget::Settings { section } => {
            BotPageEffects { panel_show: None, navigation: Some(settings_location(section)) }
        }
    }
}

// ---------------------------------------------------------------------------
// Bot side panel (`renderer/main/bots/bot-panel-context.tsx`)
// ---------------------------------------------------------------------------

/// The Bot side panel's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BotPanelTab {
    #[default]
    Activity,
    Files,
    Memory,
    Routines,
    Browser,
    Computer,
    Advanced,
}

impl BotPanelTab {
    pub const ALL: [BotPanelTab; 7] =
        [Self::Activity, Self::Files, Self::Memory, Self::Routines, Self::Browser, Self::Computer, Self::Advanced];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Files => "files",
            Self::Memory => "memory",
            Self::Routines => "routines",
            Self::Browser => "browser",
            Self::Computer => "computer",
            Self::Advanced => "advanced",
        }
    }

    /// The active view title (`openPanelTab`): the Advanced tab is titled Settings.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::Files => "Files",
            Self::Memory => "Memory",
            Self::Routines => "Routines",
            Self::Browser => "Browser",
            Self::Computer => "Computer",
            Self::Advanced => "Settings",
        }
    }

    pub fn parse(value: &str) -> Self {
        Self::ALL.into_iter().find(|tab| tab.as_str() == value).unwrap_or(Self::Activity)
    }
}

/// A spot in the Advanced tab a link can open: a dialog there, or the model section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotAdvancedSection {
    Instructions,
    QuietHours,
    Model,
}

impl BotAdvancedSection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Instructions => "instructions",
            Self::QuietHours => "quiet-hours",
            Self::Model => "model",
        }
    }

    /// The dialog a section request opens, or `None` for a plain section.
    pub const fn dialog_title(self) -> Option<&'static str> {
        match self {
            Self::Instructions => Some("Instructions"),
            Self::QuietHours => Some("Quiet hours"),
            Self::Model => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPanelSectionRequest {
    pub bot_id: String,
    pub section: BotAdvancedSection,
    pub key: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPanelFileRequest {
    pub bot_id: String,
    pub path: String,
    pub key: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotPanelShowOptions {
    pub bot_id: Option<String>,
    pub section: Option<BotAdvancedSection>,
    pub path: Option<String>,
}

impl BotPanelShowOptions {
    pub fn for_bot(bot_id: impl Into<String>) -> Self {
        Self { bot_id: Some(bot_id.into()), ..Self::default() }
    }

    pub fn with_section(mut self, section: Option<BotAdvancedSection>) -> Self {
        self.section = section;
        self
    }

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotPanelState {
    pub open: bool,
    pub tab: BotPanelTab,
    pub file_request: Option<BotPanelFileRequest>,
    pub section_request: Option<BotPanelSectionRequest>,
    pub focus_request: u64,
    pending_focus: bool,
    next_request_key: u64,
}

impl BotPanelState {
    pub fn new() -> Self {
        Self::default()
    }

    fn request_focus(&mut self) {
        self.pending_focus = true;
        self.focus_request += 1;
    }

    /// `show(tab, options)`.
    pub fn show(&mut self, tab: BotPanelTab, options: BotPanelShowOptions) {
        self.request_focus();
        let file_request = match (options.path, options.bot_id.clone()) {
            (Some(path), Some(bot_id)) => {
                self.next_request_key += 1;
                Some(BotPanelFileRequest { bot_id, path, key: self.next_request_key })
            }
            _ => None,
        };
        let section_request = match (options.section, options.bot_id) {
            (Some(section), Some(bot_id)) => {
                self.next_request_key += 1;
                Some(BotPanelSectionRequest { bot_id, section, key: self.next_request_key })
            }
            _ => None,
        };
        self.open = true;
        self.tab = tab;
        if file_request.is_some() {
            self.file_request = file_request;
        }
        if section_request.is_some() {
            self.section_request = section_request;
        }
    }

    /// `reveal`: open on `tab` without moving focus.
    pub fn reveal(&mut self, tab: BotPanelTab) {
        self.open = true;
        self.tab = tab;
    }

    pub fn set_tab(&mut self, tab: BotPanelTab) {
        if self.tab != tab {
            self.tab = tab;
        }
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.request_focus();
            self.open = true;
        }
    }

    pub fn close(&mut self) {
        self.pending_focus = false;
        if self.open {
            self.open = false;
        }
    }

    pub fn consume_focus_request(&mut self) -> bool {
        std::mem::take(&mut self.pending_focus)
    }

    /// The Bot panel's active view title (`openPanelTab`), or `None` while closed.
    pub fn active_view_title(&self) -> Option<&'static str> {
        self.open.then(|| self.tab.label())
    }

    /// The dialog an old link's section request shows while the panel is open, if any.
    pub fn open_dialog_title(&self) -> Option<&'static str> {
        if !self.open || self.tab != BotPanelTab::Advanced {
            return None;
        }
        self.section_request.as_ref().and_then(|request| request.section.dialog_title())
    }
}

// ---------------------------------------------------------------------------
// Query cache (`renderer/lib/queries.ts` keys the Bot surfaces touch)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedBotsList {
    pub bots: Vec<BotDefinition>,
    pub updated_at: i64,
}

fn key_path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

/// An in-memory query cache shaped like the React Query client the Bot surfaces use: cached Bots
/// lists with their `dataUpdatedAt`, arbitrary query data, and prefix removal.
#[derive(Clone, Debug, Default)]
pub struct BotQueryCache {
    bot_lists: BTreeMap<Vec<String>, CachedBotsList>,
    data: BTreeMap<Vec<String>, Value>,
    /// How many times the Bots queries were invalidated (a refetch was requested).
    pub bots_invalidations: u64,
}

impl BotQueryCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_bots_list(&mut self, key_parts: &[&str], bots: Vec<BotDefinition>, updated_at: i64) {
        self.bot_lists.insert(key_path(key_parts), CachedBotsList { bots, updated_at });
    }

    pub fn bots_list(&self, key_parts: &[&str]) -> Option<&CachedBotsList> {
        self.bot_lists.get(&key_path(key_parts))
    }

    pub fn bots_list_ids(&self, key_parts: &[&str]) -> Option<Vec<String>> {
        self.bots_list(key_parts).map(|list| list.bots.iter().map(|bot| bot.id.clone()).collect())
    }

    pub fn set_data(&mut self, key_parts: &[&str], value: Value) {
        self.data.insert(key_path(key_parts), value);
    }

    pub fn get_data(&self, key_parts: &[&str]) -> Option<&Value> {
        self.data.get(&key_path(key_parts))
    }

    /// `qc.removeQueries({ queryKey })`: removes every cached query whose key starts with `prefix`.
    pub fn remove_queries(&mut self, prefix: &[&str]) {
        let prefix = key_path(prefix);
        self.data.retain(|key, _| !key.starts_with(prefix.as_slice()));
        self.bot_lists.retain(|key, _| !key.starts_with(prefix.as_slice()));
    }

    /// `removeBotFromCache`: drops the Bot from every cached Bots list now.
    pub fn remove_bot_from_cache(&mut self, bot_id: &str) -> bool {
        let bots_prefix = vec!["bots".to_owned()];
        let mut removed = false;
        for (key, list) in self.bot_lists.iter_mut() {
            if !key.starts_with(bots_prefix.as_slice()) {
                continue;
            }
            let before = list.bots.len();
            list.bots.retain(|bot| bot.id != bot_id);
            if list.bots.len() != before {
                removed = true;
            }
        }
        removed
    }

    pub fn invalidate_bots(&mut self) {
        self.bots_invalidations += 1;
    }
}
