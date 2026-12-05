//! One per-window view of the stored sidebar preferences (TS `renderer/lib/use-sidebar-view.ts`).
//!
//! Writes merge per field over what is stored now, so a window changing one setting never
//! resets another window's change. Storage may be missing or refuse writes: the sidebar then
//! works for this session only. Other windows' writes arrive through [`SidebarPreferencesStore::on_storage_event`].

use std::rc::Rc;

use super::prefs::{
    SidebarPreferences, SidebarPreferencesPatch, parse_sidebar_preferences_default, serialize_sidebar_preferences,
};
use crate::storage::KeyValueStorage;

/// TS `SIDEBAR_PREFERENCES_KEY`.
pub const SIDEBAR_PREFERENCES_KEY: &str = "aiden-agent.sidebar.v1";

/// A listener handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidebarListenerId(u64);

type Listener = Box<dyn FnMut()>;
type OtherWindowListener = Box<dyn FnMut(&SidebarPreferences)>;

/// The store.
pub struct SidebarPreferencesStore {
    storage: Option<Rc<dyn KeyValueStorage>>,
    cache: Option<(Option<String>, SidebarPreferences)>,
    stale: bool,
    listeners: Vec<(SidebarListenerId, Listener)>,
    other_window: Vec<(SidebarListenerId, OtherWindowListener)>,
    next_id: u64,
}

impl std::fmt::Debug for SidebarPreferencesStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SidebarPreferencesStore")
            .field("cache", &self.cache)
            .field("stale", &self.stale)
            .finish_non_exhaustive()
    }
}

impl SidebarPreferencesStore {
    /// A store over `storage` (none: session only).
    #[must_use]
    pub fn new(storage: Option<Rc<dyn KeyValueStorage>>) -> Self {
        Self { storage, cache: None, stale: true, listeners: Vec::new(), other_window: Vec::new(), next_id: 0 }
    }

    fn read_raw(&self) -> Option<String> {
        self.storage.as_ref().and_then(|s| s.get_item(SIDEBAR_PREFERENCES_KEY).ok().flatten())
    }

    /// TS `readSidebarPreferences` / the snapshot every hook reads.
    pub fn read(&mut self) -> SidebarPreferences {
        if let Some((_, value)) = &self.cache
            && !self.stale
            && !self.listeners.is_empty()
        {
            return value.clone();
        }
        let raw = self.read_raw();
        if self.cache.as_ref().is_none_or(|(cached, _)| *cached != raw) {
            self.cache = Some((raw.clone(), parse_sidebar_preferences_default(raw.as_deref(), None)));
        }
        self.stale = false;
        self.cache.as_ref().map(|(_, v)| v.clone()).unwrap_or_default()
    }

    fn id(&mut self) -> SidebarListenerId {
        self.next_id += 1;
        SidebarListenerId(self.next_id)
    }

    /// Subscribe a view of the store (TS `useSyncExternalStore` subscribe): called on this
    /// window's writes and on other windows' storage events.
    pub fn subscribe(&mut self, listener: impl FnMut() + 'static) -> SidebarListenerId {
        if self.listeners.is_empty() {
            self.stale = true;
        }
        let id = self.id();
        self.listeners.push((id, Box::new(listener)));
        id
    }

    /// TS `useSidebarPreferencesFromOtherWindows`: called only for other windows' writes.
    pub fn subscribe_other_windows(
        &mut self,
        listener: impl FnMut(&SidebarPreferences) + 'static,
    ) -> SidebarListenerId {
        let id = self.id();
        self.other_window.push((id, Box::new(listener)));
        id
    }

    /// Remove a listener of either kind.
    pub fn unsubscribe(&mut self, id: SidebarListenerId) {
        self.listeners.retain(|(l, _)| *l != id);
        self.other_window.retain(|(l, _)| *l != id);
    }

    /// TS `writeSidebarPreferences`.
    pub fn write(&mut self, patch: &SidebarPreferencesPatch, valid_local_project_ids: Option<&[String]>) {
        self.stale = true;
        let current = self.read();
        let next = parse_sidebar_preferences_default(
            Some(&serialize_sidebar_preferences(&current.merged(patch))),
            valid_local_project_ids,
        );
        let serialized = serialize_sidebar_preferences(&next);
        if serialized == serialize_sidebar_preferences(&current) {
            return;
        }
        if let Some(storage) = &self.storage {
            // Per-device convenience only: a refused write keeps the change for this session.
            storage.set_item(SIDEBAR_PREFERENCES_KEY, &serialized).ok();
        }
        self.cache = Some((self.read_raw(), next));
        for (_, listener) in &mut self.listeners {
            listener();
        }
    }

    /// A `storage` event from another window (`key` `None` means storage was cleared).
    pub fn on_storage_event(&mut self, key: Option<&str>) {
        if key.is_some_and(|k| k != SIDEBAR_PREFERENCES_KEY) {
            return;
        }
        self.stale = true;
        for (_, listener) in &mut self.listeners {
            listener();
        }
        if !self.other_window.is_empty() {
            let snapshot = self.read();
            for (_, listener) in &mut self.other_window {
                listener(&snapshot);
            }
        }
    }

    /// TS `useSidebarView().setView`.
    pub fn set_view(&mut self, view: super::organize::SidebarView) {
        self.write(&SidebarPreferencesPatch { view: Some(view), ..Default::default() }, None);
    }

    /// TS `useWorkingShelfCollapsed().setCollapsed`.
    pub fn set_working_shelf_collapsed(&mut self, collapsed: bool) {
        self.write(&SidebarPreferencesPatch { working_shelf_collapsed: Some(collapsed), ..Default::default() }, None);
    }

    /// TS `useInboxDockBadge().setEnabled`.
    pub fn set_dock_badge(&mut self, enabled: bool) {
        self.write(&SidebarPreferencesPatch { dock_badge: Some(enabled), ..Default::default() }, None);
    }
}
