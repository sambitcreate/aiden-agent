//! Design mode availability, optimistic cache, broadcast reconciliation, pending entry handoff,
//! and per-chat cache clearing on confirmed off (`renderer/lib/design-mode.ts`).

use std::collections::BTreeMap;

use aiden_design_core::canvas_summary::DesignViewState;
use aiden_design_core::element_chips::DesignChip;
use aiden_ui::toast::{ToastKind, ToastSpec, ToastStack};

use crate::canvas_core::element_chip_store::ElementChipStore;

/// The Assistant workspace id, which cannot use design mode.
pub const ASSISTANT_WORKSPACE_ID: &str = "assistant";

/// Fallback error toast when changing design mode fails without a message.
pub const DESIGN_MODE_FAILED: &str = "Design mode could not be changed.";

/// Where a design mode change originated (`DesignModeSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignModeSource {
    Toggle,
    Shortcut,
    Slash,
    Card,
}

/// Capability slice needed for design mode availability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DesignModeCapabilities {
    pub design_mode: bool,
}

/// Chat metadata fields relevant to design mode availability and cache updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatDesignMeta {
    pub id: String,
    pub title: String,
    pub workspace_id: Option<String>,
    pub bot_id: Option<String>,
    pub owner_kind: Option<String>,
    pub design_mode: Option<bool>,
}

impl ChatDesignMeta {
    /// Convenience constructor for a plain project chat.
    pub fn project(id: impl Into<String>, title: impl Into<String>, workspace_id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            workspace_id: Some(workspace_id.into()),
            bot_id: None,
            owner_kind: None,
            design_mode: None,
        }
    }

    fn with_design_mode(&self, on: bool) -> Self {
        let mut next = self.clone();
        next.design_mode = if on { Some(true) } else { None };
        next
    }
}

/// Workspace metadata fields relevant to design mode availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceDesignMeta {
    pub id: String,
    pub name: String,
    pub folder_path: Option<String>,
    pub no_workspace: bool,
}

/// How the chat's workspace was resolved (`undefined` vs `null` vs `Workspace` in TS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceLookup<'a> {
    /// Workspace list has not loaded yet: do not hide design mode prematurely.
    Unloaded,
    /// Workspace list loaded, but this chat's workspace no longer exists.
    Missing,
    /// Resolved workspace entry.
    Loaded(&'a WorkspaceDesignMeta),
}

/// Persisted workspace id for a chat (`persistedChatWorkspaceId` in TS): empty/missing becomes
/// `"default"`.
pub fn persisted_chat_workspace_id(workspace_id: Option<&str>) -> &str {
    match workspace_id {
        Some(id) if !id.is_empty() => id,
        _ => "default",
    }
}

/// Whether this chat can open in design mode (`designModeAvailable` in `renderer/lib/design-mode.ts`).
pub fn design_mode_available(
    chat: Option<&ChatDesignMeta>,
    capabilities: DesignModeCapabilities,
    workspace: WorkspaceLookup<'_>,
) -> bool {
    if !capabilities.design_mode {
        return false;
    }
    let Some(chat) = chat else {
        return false;
    };
    if chat.bot_id.as_deref().is_some_and(|b| !b.is_empty()) || chat.owner_kind.is_some() {
        return false;
    }
    if persisted_chat_workspace_id(chat.workspace_id.as_deref()) == ASSISTANT_WORKSPACE_ID {
        return false;
    }
    match workspace {
        WorkspaceLookup::Unloaded => true,
        WorkspaceLookup::Missing => false,
        WorkspaceLookup::Loaded(ws) => ws.folder_path.as_deref().is_some_and(|p| !p.is_empty()) || ws.no_workspace,
    }
}

/// Controls passed to the top-bar toggle and `/design` (`DesignModeControls`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignModeControls {
    pub chat_id: String,
    pub on: bool,
}

/// A saved request created by [`DesignModeStore::set`] that the host settles asynchronously.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDesignModeSave {
    pub save_id: u64,
    pub chat_id: String,
    pub enabled: bool,
    pub source: DesignModeSource,
    pub previous: bool,
    change_seq: u64,
}

/// Outcome returned when settling a [`PendingDesignModeSave`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignModeSaveOutcome {
    /// Save succeeded with the persisted `ChatDesignMeta` (`design_mode` absent/false means off).
    Saved(Option<ChatDesignMeta>),
    /// Save was refused or failed with an error message.
    Error(String),
}

/// Per-page consistency result marker cleared when design mode is confirmed off (5a N2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsistencyCheckRecord {
    pub page_id: String,
    pub checked_frames: usize,
}

/// Window-wide store for design mode state, optimistic saves, cross-window broadcasts, pending
/// layout entries, canvas view snapshots, element chips, and consistency caches.
#[derive(Clone, Default)]
pub struct DesignModeStore {
    pub capabilities: DesignModeCapabilities,
    pub chats: BTreeMap<String, ChatDesignMeta>,
    pub sidebar_chats: Vec<ChatDesignMeta>,
    pub workspaces: Option<Vec<WorkspaceDesignMeta>>,
    pub chats_loaded: BTreeMap<String, bool>,
    changes_in_flight: BTreeMap<String, u64>,
    deferred_broadcasts: BTreeMap<String, bool>,
    pending_entries: BTreeMap<String, DesignModeSource>,
    canvas_views: BTreeMap<String, DesignViewState>,
    pending_saves: Vec<PendingDesignModeSave>,
    next_save_id: u64,
    pub chip_store: ElementChipStore,
    consistency_results: BTreeMap<(String, String), ConsistencyCheckRecord>,
    pub global_design_cache_clears: usize,
    pub toasts: ToastStack,
    now_ms: f64,
}

impl DesignModeStore {
    /// Creates a store with `design_mode` enabled or disabled and a fresh [`ElementChipStore`].
    pub fn new(design_mode_capability: bool) -> Self {
        Self::with_chip_store(design_mode_capability, ElementChipStore::new())
    }

    /// Creates a store sharing the canonical [`ElementChipStore`] handle.
    pub fn with_chip_store(design_mode_capability: bool, chip_store: ElementChipStore) -> Self {
        Self {
            capabilities: DesignModeCapabilities { design_mode: design_mode_capability },
            chip_store,
            ..Self::default()
        }
    }

    /// Sets the chat cache entry (`queryClient.setQueryData(queryKeys.chat(id), chat)`).
    pub fn set_chat(&mut self, chat: ChatDesignMeta) {
        self.chats_loaded.insert(chat.id.clone(), true);
        self.chats.insert(chat.id.clone(), chat);
    }

    /// Sets the sidebar chat list (`queryClient.setQueryData(queryKeys.chats, rows)`).
    pub fn set_sidebar_chats(&mut self, rows: Vec<ChatDesignMeta>) {
        self.sidebar_chats = rows;
    }

    /// Sets the loaded workspace list.
    pub fn set_workspaces(&mut self, workspaces: Option<Vec<WorkspaceDesignMeta>>) {
        self.workspaces = workspaces;
    }

    /// Looks up a chat from the open-chat cache, falling back to the sidebar list.
    pub fn chat(&self, chat_id: &str) -> Option<&ChatDesignMeta> {
        self.chats.get(chat_id).or_else(|| self.sidebar_chats.iter().find(|row| row.id == chat_id))
    }

    /// Looks up a chat's sidebar row (`listed(id)`).
    pub fn listed_chat(&self, chat_id: &str) -> Option<&ChatDesignMeta> {
        self.sidebar_chats.iter().find(|row| row.id == chat_id)
    }

    fn resolve_workspace(&self, chat: Option<&ChatDesignMeta>) -> WorkspaceLookup<'_> {
        let (Some(chat), Some(workspaces)) = (chat, self.workspaces.as_deref()) else {
            return WorkspaceLookup::Unloaded;
        };
        let id = persisted_chat_workspace_id(chat.workspace_id.as_deref());
        match workspaces.iter().find(|ws| ws.id == id) {
            Some(ws) => WorkspaceLookup::Loaded(ws),
            None => WorkspaceLookup::Missing,
        }
    }

    /// Whether design mode is available for `chat_id`.
    pub fn available(&self, chat_id: Option<&str>) -> bool {
        let Some(chat_id) = chat_id else {
            return false;
        };
        let chat = self.chat(chat_id);
        let ws = self.resolve_workspace(chat);
        design_mode_available(chat, self.capabilities, ws)
    }

    /// Whether design mode is currently on for `chat_id`.
    pub fn is_on(&self, chat_id: Option<&str>) -> bool {
        let Some(chat_id) = chat_id else {
            return false;
        };
        self.available(Some(chat_id)) && self.chat(chat_id).is_some_and(|c| c.design_mode == Some(true))
    }

    /// Whether initial layout state is settled for `chat_id`.
    pub fn settled(&self, chat_id: Option<&str>) -> bool {
        if !self.capabilities.design_mode {
            return true;
        }
        let Some(chat_id) = chat_id else {
            return true;
        };
        self.chat(chat_id).is_some() || self.chats_loaded.get(chat_id).copied().unwrap_or(false)
    }

    /// Controls for `chat_id` if design mode is available, else `None`.
    pub fn controls(&self, chat_id: Option<&str>) -> Option<DesignModeControls> {
        let chat_id = chat_id?;
        if !self.available(Some(chat_id)) {
            return None;
        }
        Some(DesignModeControls { chat_id: chat_id.to_owned(), on: self.is_on(Some(chat_id)) })
    }

    /// Controls scoped to `requested_chat_id` (`useDesignModeControls`): returns `None` when the
    /// provided controls belong to another chat.
    pub fn controls_for_bar(
        controls: Option<&DesignModeControls>,
        bar_chat_id: Option<&str>,
    ) -> Option<DesignModeControls> {
        let bar_chat_id = bar_chat_id?;
        let controls = controls?;
        (controls.chat_id == bar_chat_id).then(|| controls.clone())
    }

    /// Writes `on` to both the chat cache and every matching sidebar row without touching other fields.
    pub fn apply_design_mode_to_cache(&mut self, chat_id: &str, on: bool) {
        if let Some(current) = self.chats.get_mut(chat_id) {
            *current = current.with_design_mode(on);
        }
        for row in &mut self.sidebar_chats {
            if row.id == chat_id {
                *row = row.with_design_mode(on);
            }
        }
    }

    /// Notes an entry started outside `set` (such as Enter design mode on Aiden's consent card).
    pub fn note_pending_design_entry(&mut self, chat_id: &str, source: DesignModeSource) {
        self.pending_entries.insert(chat_id.to_owned(), source);
    }

    /// Forgets a noted entry that did not happen.
    pub fn forget_pending_design_entry(&mut self, chat_id: &str) {
        self.pending_entries.remove(chat_id);
    }

    /// Reads and clears the pending layout entry for `chat_id`.
    pub fn consume_pending_design_entry(&mut self, chat_id: &str) -> Option<DesignModeSource> {
        self.pending_entries.remove(chat_id)
    }

    /// Notes or clears the current canvas view snapshot for `chat_id`.
    pub fn note_design_canvas_view(&mut self, chat_id: &str, view: Option<DesignViewState>) {
        if let Some(view) = view {
            self.canvas_views.insert(chat_id.to_owned(), view);
        } else {
            self.canvas_views.remove(chat_id);
        }
    }

    /// Returns a cloned copy of the chat's current canvas view snapshot.
    pub fn design_canvas_view_for(&self, chat_id: &str) -> Option<DesignViewState> {
        self.canvas_views.get(chat_id).cloned()
    }

    /// Records a consistency check result for `(chat_id, page_id)` (5a N2).
    pub fn set_consistency_result(&mut self, chat_id: &str, page_id: &str, record: ConsistencyCheckRecord) {
        self.consistency_results.insert((chat_id.to_owned(), page_id.to_owned()), record);
    }

    /// Reads the stored consistency result for `(chat_id, page_id)`.
    pub fn consistency_result(&self, chat_id: &str, page_id: &str) -> Option<&ConsistencyCheckRecord> {
        self.consistency_results.get(&(chat_id.to_owned(), page_id.to_owned()))
    }

    /// Adds a queued chip for `chat_id` into the shared [`ElementChipStore`].
    pub fn add_chip(&mut self, chat_id: &str, workspace_id: &str, chip: DesignChip) {
        let _ = self.chip_store.add(chat_id, workspace_id, chip, None, None);
    }

    /// Runs whenever a confirmed design mode lands (save answer, broadcast, or deferred broadcast).
    fn design_mode_settled(&mut self, chat_id: &str, on: bool) {
        if !on {
            self.chip_store.clear(chat_id);
            self.consistency_results.retain(|(c, _), _| c != chat_id);
            self.global_design_cache_clears += 1;
        }
    }

    /// Optimistically sets design mode for `chat_id` and queues a [`PendingDesignModeSave`] for
    /// the host to settle via [`Self::settle_save`].
    pub fn set(&mut self, chat_id: &str, enabled: bool, source: DesignModeSource) -> Option<u64> {
        if !self.available(Some(chat_id)) {
            return None;
        }
        let previous = self.chat(chat_id).is_some_and(|c| c.design_mode == Some(true));
        if previous == enabled {
            return None;
        }
        if enabled {
            self.pending_entries.insert(chat_id.to_owned(), source);
        } else {
            self.pending_entries.remove(chat_id);
        }
        let change_seq = self.changes_in_flight.get(chat_id).copied().unwrap_or(0) + 1;
        self.changes_in_flight.insert(chat_id.to_owned(), change_seq);
        self.deferred_broadcasts.remove(chat_id);
        self.apply_design_mode_to_cache(chat_id, enabled);

        self.next_save_id += 1;
        let save_id = self.next_save_id;
        self.pending_saves.push(PendingDesignModeSave {
            save_id,
            chat_id: chat_id.to_owned(),
            enabled,
            source,
            previous,
            change_seq,
        });
        Some(save_id)
    }

    /// Optimistically toggles design mode for `chat_id`.
    pub fn toggle(&mut self, chat_id: &str, source: DesignModeSource) -> Option<u64> {
        let current_on = self.chat(chat_id).is_some_and(|c| c.design_mode == Some(true));
        self.set(chat_id, !current_on, source)
    }

    /// Lists pending in-flight saves.
    pub fn pending_saves(&self) -> &[PendingDesignModeSave] {
        &self.pending_saves
    }

    /// Settles a pending save initiated by [`Self::set`] or [`Self::toggle`].
    pub fn settle_save(&mut self, save_id: u64, outcome: DesignModeSaveOutcome) {
        let Some(pos) = self.pending_saves.iter().position(|s| s.save_id == save_id) else {
            return;
        };
        let save = self.pending_saves.remove(pos);
        let is_latest = self.changes_in_flight.get(&save.chat_id).copied() == Some(save.change_seq);
        if !is_latest {
            return;
        }
        match outcome {
            DesignModeSaveOutcome::Saved(Some(saved)) => {
                let on = saved.design_mode == Some(true);
                self.apply_design_mode_to_cache(&save.chat_id, on);
                self.design_mode_settled(&save.chat_id, on);
            }
            DesignModeSaveOutcome::Saved(None) => {}
            DesignModeSaveOutcome::Error(msg) => {
                self.apply_design_mode_to_cache(&save.chat_id, save.previous);
                let title = if msg.is_empty() { DESIGN_MODE_FAILED.to_owned() } else { msg };
                self.now_ms += 1.0;
                self.toasts.push(
                    ToastSpec { kind: ToastKind::Error, title, ..ToastSpec::default() },
                    48.0,
                    self.now_ms,
                );
            }
        }
        self.changes_in_flight.remove(&save.chat_id);
        if let Some(deferred) = self.deferred_broadcasts.remove(&save.chat_id) {
            self.apply_design_mode_to_cache(&save.chat_id, deferred);
            self.design_mode_settled(&save.chat_id, deferred);
        }
    }

    /// Applies a `chats:design-mode-changed` broadcast from another window (or main's echo).
    pub fn apply_broadcast(&mut self, chat_id: &str, design_mode: bool) {
        if !self.capabilities.design_mode {
            return;
        }
        if self.changes_in_flight.contains_key(chat_id) {
            self.deferred_broadcasts.insert(chat_id.to_owned(), design_mode);
            return;
        }
        self.apply_design_mode_to_cache(chat_id, design_mode);
        self.design_mode_settled(chat_id, design_mode);
    }

    /// Visible toast titles in the store's toaster.
    pub fn toast_titles(&self) -> Vec<String> {
        self.toasts.placements().into_iter().filter_map(|p| self.toasts.spec(p.id).map(|s| s.title.clone())).collect()
    }
}
