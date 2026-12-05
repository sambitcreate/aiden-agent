//! Port of `renderer/lib/use-model-selection.ts`: the app's model for new chats, persisted in
//! window storage (a UI preference, not routed state). Defaults once when nothing is saved but
//! never silently reroutes an existing selection; a chat with messages keeps its own model.
//!
//! The module-level state of the TS file (storage, the change event, the revision counter, the
//! active chat target) lives in one [`ModelSelectionStore`] per window; `localStorage` and the
//! `settings:set` IPC are injected.

use aiden_json::Value;
use aiden_shared::generation_thinking::is_generation_thinking_level;
use aiden_shared::model_visibility::{first_visible_model_for_provider, is_model_hidden};

use crate::model_picker_data::is_usable;
use crate::types::Provider;

pub const PROVIDER_KEY: &str = "aiden-agent.providerId";
pub const MODEL_KEY: &str = "aiden-agent.model";
/// The new-chat model's own reasoning effort; absent: the model's saved level.
pub const THINKING_LEVEL_KEY: &str = "aiden-agent.thinkingLevel";

/// `ModelSelection`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelSelection {
    pub provider_id: String,
    pub model: String,
    /// The effort picked with this model (an Agent Slider stop).
    pub thinking_level: Option<String>,
}

impl ModelSelection {
    pub fn new(provider_id: &str, model: &str) -> Self {
        Self { provider_id: provider_id.to_owned(), model: model.to_owned(), thinking_level: None }
    }

    pub fn with_level(mut self, level: &str) -> Self {
        self.thinking_level = Some(level.to_owned());
        self
    }
}

/// `localStorage` as this module uses it.
pub trait SelectionStorage {
    fn get_item(&self, key: &str) -> Option<String>;
    fn set_item(&mut self, key: &str, value: &str);
    fn remove_item(&mut self, key: &str);
}

/// An in-memory [`SelectionStorage`].
#[derive(Debug, Clone, Default)]
pub struct MemorySelectionStorage(pub std::collections::BTreeMap<String, String>);

impl SelectionStorage for MemorySelectionStorage {
    fn get_item(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_item(&mut self, key: &str, value: &str) {
        self.0.insert(key.to_owned(), value.to_owned());
    }

    fn remove_item(&mut self, key: &str) {
        self.0.remove(key);
    }
}

/// The host's copy of the new-chat pick (`settings:set` patch); a pick without a level clears
/// the host's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostNewChatPatch {
    pub last_provider_id: String,
    pub last_model: String,
    pub last_thinking_level: Option<String>,
}

impl HostNewChatPatch {
    fn from_selection(selection: &ModelSelection) -> Self {
        Self {
            last_provider_id: selection.provider_id.clone(),
            last_model: selection.model.clone(),
            last_thinking_level: selection.thinking_level.clone(),
        }
    }
}

/// The host settings fields [`ModelSelectionStore::mirror_new_chat_model_to_host`] compares.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostNewChatModel {
    pub last_provider_id: Option<String>,
    pub last_model: Option<String>,
    pub last_thinking_level: Option<String>,
}

/// `ActiveChatModelTarget`: the open chat whose own model a change elsewhere (the command
/// palette) changes instead of the new-chat model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveChatModelTarget {
    pub chat_id: String,
    pub selection: ModelSelection,
}

type Listener = Box<dyn FnMut(&ModelSelection)>;
type HostSink = Box<dyn FnMut(HostNewChatPatch)>;

/// A subscription to selection changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subscription(u64);

/// A registered active chat target; pass it back to leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetRegistration(u64);

/// One window's model-selection state.
pub struct ModelSelectionStore {
    storage: Box<dyn SelectionStorage>,
    host: HostSink,
    revision: u64,
    listeners: Vec<(u64, Listener)>,
    next_id: u64,
    target: Option<(u64, ActiveChatModelTarget)>,
}

impl ModelSelectionStore {
    /// A store over `storage` that keeps the host's copy current through `host`
    /// (`settings:set` with [`HostNewChatPatch`]; failures are the sink's to ignore).
    pub fn new(storage: Box<dyn SelectionStorage>, host: impl FnMut(HostNewChatPatch) + 'static) -> Self {
        Self { storage, host: Box::new(host), revision: 0, listeners: Vec::new(), next_id: 0, target: None }
    }

    /// The storage (to inspect in tests or migrate).
    pub fn storage(&self) -> &dyn SelectionStorage {
        self.storage.as_ref()
    }

    /// Write storage directly, as another window would (follow with [`Self::storage_event`]).
    pub fn storage_mut(&mut self) -> &mut dyn SelectionStorage {
        self.storage.as_mut()
    }

    fn read_thinking_level(&self) -> Option<String> {
        self.storage.get_item(THINKING_LEVEL_KEY).filter(|l| is_generation_thinking_level(l))
    }

    /// `readModelSelection`.
    pub fn read_model_selection(&self) -> ModelSelection {
        ModelSelection {
            provider_id: self.storage.get_item(PROVIDER_KEY).unwrap_or_default(),
            model: self.storage.get_item(MODEL_KEY).unwrap_or_default(),
            thinking_level: self.read_thinking_level(),
        }
    }

    /// `readModelSelectionRevision`: rejects stale async model choices.
    pub fn read_model_selection_revision(&self) -> u64 {
        self.revision
    }

    /// `subscribeModelSelection`.
    pub fn subscribe(&mut self, listener: impl FnMut(&ModelSelection) + 'static) -> Subscription {
        self.next_id += 1;
        self.listeners.push((self.next_id, Box::new(listener)));
        Subscription(self.next_id)
    }

    /// The unsubscribe function.
    pub fn unsubscribe(&mut self, subscription: Subscription) {
        self.listeners.retain(|(id, _)| *id != subscription.0);
    }

    fn notify(&mut self) {
        let selection = self.read_model_selection();
        for (_, listener) in &mut self.listeners {
            listener(&selection);
        }
    }

    /// A cross-window `storage` event for `key` (`None`: storage cleared).
    pub fn storage_event(&mut self, key: Option<&str>) {
        if key.is_none_or(|k| k == PROVIDER_KEY || k == MODEL_KEY || k == THINKING_LEVEL_KEY) {
            self.revision += 1;
            self.notify();
        }
    }

    /// The window regained focus.
    pub fn focus(&mut self) {
        self.notify();
    }

    /// `persistModelSelection`: a level belongs to the model it was picked with, so leaving it
    /// out clears it. The host's copy follows when the pick changed.
    pub fn persist_model_selection(&mut self, provider_id: &str, model: &str, thinking_level: Option<&str>) {
        let previous = self.read_model_selection();
        self.storage.set_item(PROVIDER_KEY, provider_id);
        self.storage.set_item(MODEL_KEY, model);
        match thinking_level {
            Some(level) => self.storage.set_item(THINKING_LEVEL_KEY, level),
            None => self.storage.remove_item(THINKING_LEVEL_KEY),
        }
        self.revision += 1;
        self.notify();
        if !provider_id.is_empty()
            && !model.is_empty()
            && (previous.provider_id != provider_id
                || previous.model != model
                || previous.thinking_level.as_deref() != thinking_level)
        {
            (self.host)(HostNewChatPatch {
                last_provider_id: provider_id.to_owned(),
                last_model: model.to_owned(),
                last_thinking_level: thinking_level.map(str::to_owned),
            });
        }
    }

    /// `mirrorNewChatModelToHost`, called once the host's settings answered: the patch to write
    /// so the host matches this window's pick, if any. The pick is read now, so one made while
    /// the host read was pending wins.
    pub fn mirror_new_chat_model_to_host(&self, host: &HostNewChatModel) -> Option<HostNewChatPatch> {
        let selection = self.read_model_selection();
        if selection.provider_id.is_empty() || selection.model.is_empty() {
            return None;
        }
        if host.last_provider_id.as_deref() == Some(selection.provider_id.as_str())
            && host.last_model.as_deref() == Some(selection.model.as_str())
            && host.last_thinking_level == selection.thinking_level
        {
            return None;
        }
        Some(HostNewChatPatch::from_selection(&selection))
    }

    /// `subscribeHostNewChatModel`'s handler for `settings:new-chat-model-changed`.
    pub fn host_new_chat_model_changed(&mut self, payload: Option<&Value>) {
        let Some(payload) = payload.and_then(Value::as_object) else { return };
        let (Some(provider_id), Some(model)) =
            (payload.get("providerId").and_then(Value::as_str), payload.get("model").and_then(Value::as_str))
        else {
            return;
        };
        if provider_id.is_empty() || model.is_empty() {
            return;
        }
        let current = self.read_model_selection();
        if current.provider_id == provider_id && current.model == model {
            return;
        }
        let (provider_id, model) = (provider_id.to_owned(), model.to_owned());
        self.persist_model_selection(&provider_id, &model, None);
    }

    /// `setActiveChatModelTarget`.
    pub fn set_active_chat_model_target(&mut self, target: ActiveChatModelTarget) -> TargetRegistration {
        self.next_id += 1;
        self.target = Some((self.next_id, target));
        TargetRegistration(self.next_id)
    }

    /// The unregister returned by `setActiveChatModelTarget`: a no-op once another chat took over.
    pub fn leave_active_chat_model_target(&mut self, registration: TargetRegistration) {
        if self.target.as_ref().is_some_and(|(id, _)| *id == registration.0) {
            self.target = None;
        }
    }

    /// `readActiveChatModelTarget`.
    pub fn read_active_chat_model_target(&self) -> Option<&ActiveChatModelTarget> {
        self.target.as_ref().map(|(_, t)| t)
    }

    /// The hook's initial-default effect: once providers load and visibility is authoritative,
    /// choose and persist a usable visible model only when nothing is saved.
    pub fn choose_initial_default(
        &mut self,
        providers: Option<&[Provider]>,
        hidden: Option<&Value>,
        visibility_loaded: bool,
    ) -> Option<ModelSelection> {
        if providers.is_none_or(<[Provider]>::is_empty) {
            return None;
        }
        let current = self.read_model_selection();
        if !current.provider_id.is_empty() || !current.model.is_empty() {
            return None;
        }
        let next = initial_visible_model_selection(&ModelSelection::default(), providers, hidden, visibility_loaded)?;
        self.persist_model_selection(&next.provider_id, &next.model, None);
        Some(next)
    }
}

/// `isModelSelectionAvailable`: the pair still names a usable listed model.
pub fn is_model_selection_available(selection: &ModelSelection, providers: Option<&[Provider]>) -> bool {
    providers
        .and_then(|ps| ps.iter().find(|p| p.id == selection.provider_id))
        .is_some_and(|p| is_usable(p) && p.models.contains(&selection.model))
}

/// `isModelSelectionReadyForNewWork`: existing chats may keep hidden models; empty chats may not.
pub fn is_model_selection_ready_for_new_work(
    selection: &ModelSelection,
    providers: Option<&[Provider]>,
    hidden: Option<&Value>,
    has_messages: bool,
) -> bool {
    is_model_selection_available(selection, providers)
        && (has_messages || !is_model_hidden(hidden, &selection.provider_id, &selection.model))
}

/// `resolveVisibleModelSelection`.
pub fn resolve_visible_model_selection(
    selection: &ModelSelection,
    providers: Option<&[Provider]>,
    hidden: Option<&Value>,
) -> Option<ModelSelection> {
    if is_model_selection_available(selection, providers)
        && !is_model_hidden(hidden, &selection.provider_id, &selection.model)
    {
        return Some(selection.clone());
    }
    for provider in providers.unwrap_or_default() {
        if !is_usable(provider) {
            continue;
        }
        let preferred = [provider.default_model.as_deref()];
        if let Some(model) = first_visible_model_for_provider(hidden, &provider.id, &provider.models, &preferred) {
            return Some(ModelSelection::new(&provider.id, model));
        }
    }
    None
}

/// `initialVisibleModelSelection`: never a default before visibility is authoritative.
pub fn initial_visible_model_selection(
    selection: &ModelSelection,
    providers: Option<&[Provider]>,
    hidden: Option<&Value>,
    visibility_loaded: bool,
) -> Option<ModelSelection> {
    if !visibility_loaded {
        return None;
    }
    resolve_visible_model_selection(selection, providers, hidden)
}

/// A chat's recorded model (`{ providerId?, model?, thinkingLevel? }`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatModel {
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
}

/// `chatModelSelection`: a chat that owns its model (has messages) answers with its own pair and
/// level; otherwise the new-chat model.
pub fn chat_model_selection(
    chat: Option<&ChatModel>,
    chat_owns_model: bool,
    app_selection: &ModelSelection,
) -> ModelSelection {
    if chat_owns_model
        && let Some(chat) = chat
        && let (Some(provider_id), Some(model)) = (chat.provider_id.as_deref(), chat.model.as_deref())
        && !provider_id.is_empty()
        && !model.is_empty()
    {
        return ModelSelection {
            provider_id: provider_id.to_owned(),
            model: model.to_owned(),
            thinking_level: chat.thinking_level.clone().filter(|l| !l.is_empty()),
        };
    }
    app_selection.clone()
}
