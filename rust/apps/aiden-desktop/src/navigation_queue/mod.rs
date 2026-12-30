//! Zero-debounce held-key navigation coalescing, deferred route side effects, and O(1)
//! workspace/worktree indexing for `aiden-desktop` (Wave 2, W2-3).
//!
//! - **Held-key coalescing ([`ChatNavQueue`]):** fresh single key taps (`!tx.key_repeat()`) open
//!   the target route synchronously (`0 ms` perceived latency). Held-key auto-repeats
//!   (`tx.key_repeat()`) advance a lightweight virtual cursor against the displayed sidebar chats
//!   or history stack and schedule a single flush before the current frame presents via
//!   `tx.live_only()` + `tx.request_poll()`.
//! - **Deferred non-visual side effects ([`PendingChatSideEffects`]):** visible route switches
//!   (transcript, title, composer, sidebar highlight) always land immediately; non-visual
//!   background fan-out (Git status/branch probe, PR chip refresh, read-marker flush, background
//!   diff reload) is armed as [`PendingChatSideEffects::ArmedImmediate`] (`wake_after(ZERO)` after
//!   first paint) for fresh taps/clicks and [`PendingChatSideEffects::Armed`] (`100 ms` settle)
//!   for held-key repeats, cancelling stale work on the next step, Escape, or chat deletion.
//! - **Workspace / managed-worktree O(1) index:** `workspaces_by_id` and `managed_worktree_ids`
//!   are rebuilt on `reload_workspaces()` (and kept in sync on add/remove) so hot lookups in
//!   `worktree_delete`, `hosts/mod`, `hosts/shell`, and `app` avoid linear scans over 300+
//!   worktrees.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use aiden_feature_composer::WorkspaceEntry;
use aiden_shell_core::route::Route;
use rune::Tx;

use crate::app::App;

/// Settle delay (ms) before held-key repeat navigation fires deferred background side effects.
pub const HELD_KEY_SETTLE_MS: i64 = 100;

/// How a route navigation was triggered, determining whether non-visual side effects defer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTrigger {
    /// Direct programmatic navigation without a Rune `Tx` (launch restore, tests without pump):
    /// runs synchronously so callers never wait on an unwoken timer.
    Direct,
    /// Fresh user click or single key tap (`!tx.key_repeat()`): switches visible state at once and
    /// defers non-visual fan-out until after first paint (`wake_after(Duration::ZERO)`).
    Immediate,
    /// Held-key auto-repeat flush: switches visible state once per frame and coalesces non-visual
    /// fan-out behind a [`HELD_KEY_SETTLE_MS`] settle deadline.
    HeldRepeat,
}

/// Pending navigation coalesced across held-key auto-repeats within one frame batch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ChatNavQueue {
    #[default]
    Idle,
    Queued {
        target: Route,
        /// Target history index when coalescing `navigate.back` / `navigate.forward`.
        history_index: Option<usize>,
    },
}

impl ChatNavQueue {
    /// Whether a held-key navigation target is currently queued.
    #[must_use]
    pub fn is_queued(&self) -> bool {
        matches!(self, Self::Queued { .. })
    }

    /// The queued route target, if any.
    #[must_use]
    pub fn target(&self) -> Option<&Route> {
        match self {
            Self::Idle => None,
            Self::Queued { target, .. } => Some(target),
        }
    }
}

/// Deferred non-visual post-navigation fan-out for a chat route (Git status/branch probe,
/// PR chip refresh, read-marker flush, background diff reload).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PendingChatSideEffects {
    #[default]
    Idle,
    /// Fresh tap/click: fires on the next tick after first paint (`tx.wake_after(Duration::ZERO)`).
    ArmedImmediate { chat_id: String, due_ms: i64 },
    /// Held-key repeat: coalesces across steps until `due_ms` (`now + 100 ms`), cancelling stale work.
    Armed { chat_id: String, due_ms: i64 },
}

impl PendingChatSideEffects {
    /// The chat id whose deferred side effects are armed, if any.
    #[must_use]
    pub fn chat_id(&self) -> Option<&str> {
        match self {
            Self::Idle => None,
            Self::ArmedImmediate { chat_id, .. } | Self::Armed { chat_id, .. } => Some(chat_id.as_str()),
        }
    }

    /// Whether side effects are currently armed and waiting to fire.
    #[must_use]
    pub fn is_armed(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// Which navigation the window is on: it changes whenever a person or the app goes somewhere, or
/// asks to, even when the route stays the same. Work started for one navigation compares it to
/// know it was superseded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavIntent {
    requests: u64,
    route_opens: usize,
}

/// Handle to the running Rune main window, used by OS deep-link handlers to unhide/open/raise
/// the window when an `aiden://` link arrives while hidden or closed on macOS.
#[derive(Default)]
pub(crate) struct MainWindowHandle {
    handle: Option<rune::AppHandle<App>>,
    open_requests: usize,
}

impl std::fmt::Debug for MainWindowHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MainWindowHandle")
            .field("attached", &self.handle.is_some())
            .field("open_requests", &self.open_requests)
            .finish()
    }
}

impl MainWindowHandle {
    pub(crate) fn set(&mut self, handle: rune::AppHandle<App>) {
        self.handle = Some(handle);
    }

    pub(crate) fn bring_forward(&mut self) {
        if let Some(handle) = &self.handle {
            handle.unhide_app();
            handle.open();
            handle.wake();
            self.open_requests += 1;
        }
    }

    /// Lets the window take the focus with a token the desktop gave Aiden for it (Wayland).
    pub(crate) fn activate(&self, token: String) {
        if let Some(handle) = &self.handle {
            handle.activate(token);
        }
    }

    /// Whether the window is minimized, or `None` before the app runs in a window.
    pub(crate) fn minimized(&self) -> Option<bool> {
        self.handle.as_ref().map(|handle| handle.is_minimized().unwrap_or(false))
    }

    /// Whether the person closed the window while the app runs on.
    pub(crate) fn closed(&self) -> bool {
        self.handle.as_ref().is_some_and(|handle| !handle.is_visible())
    }

    #[must_use]
    pub fn open_requests(&self) -> usize {
        self.open_requests
    }
}

/// Cohesive navigation coalescing, deferred side-effect, and workspace O(1) index state on [`App`].
#[derive(Debug, Default)]
pub struct NavigationState {
    pub queue: ChatNavQueue,
    pub side_effects: PendingChatSideEffects,
    /// When `ArmedImmediate` is armed inside an event handler, skip the same-frame follow-up poll
    /// so the switched chat paints first, then fire immediately on the `Duration::ZERO` wake.
    wait_first_paint: bool,
    /// Navigations asked for, including ones that went nowhere (see [`NavIntent`]).
    requests: u64,
    /// O(1) lookup from workspace id to index inside `App::workspaces`.
    pub workspaces_by_id: HashMap<String, usize>,
    /// O(1) membership set of Aiden-managed worktree workspace ids.
    pub managed_worktree_ids: HashSet<String>,
    /// Count of committed route opens (observability for coalescing tests).
    pub route_opens: usize,
    /// Count of settled deferred side-effect waves executed (observability for coalescing tests).
    pub side_effect_waves: usize,
    /// Last `stores.local` `Arc` synced into `design_pane` (verified via `Weak::upgrade` + `Arc::ptr_eq`).
    pub(crate) design_workspaces_local: Option<std::sync::Weak<aiden_json::Value>>,
    /// Strict `aiden://chat/<id>` deep-link launch queue & dispatch coordinator.
    pub deep_link: aiden_shell_core::app_navigation::DeepLinkCoordinator,
    /// Open chat id for which [`crate::singleton::deep_link::MISSING_WORKSPACE_TOAST`] was already shown.
    pub(crate) reported_missing_workspace_chat: Option<String>,
    /// Main window handle for unhiding/opening on incoming OS `aiden://` links.
    pub(crate) main_window: MainWindowHandle,
    /// Raw cold-start `argv` deep-link candidate, consumed once if Rune also forwards it via `on_open_url`.
    pub(crate) cold_start_link_dedup: Option<String>,
}

impl NavigationState {
    /// The navigation the window is on now.
    #[must_use]
    pub fn intent(&self) -> NavIntent {
        NavIntent { requests: self.requests, route_opens: self.route_opens }
    }

    /// Whether non-visual side effects are currently deferred for the active chat.
    #[must_use]
    pub fn is_deferring_side_effects(&self) -> bool {
        self.side_effects.is_armed() || self.queue.is_queued()
    }

    /// Arms deferred side effects for `chat_id` according to `trigger` and schedules a Rune wake.
    pub fn arm_side_effects(&mut self, chat_id: String, trigger: NavTrigger, now_ms: i64, tx: &mut Tx) {
        match trigger {
            NavTrigger::Direct => {
                self.side_effects = PendingChatSideEffects::Idle;
                self.wait_first_paint = false;
            }
            NavTrigger::Immediate => {
                self.side_effects = PendingChatSideEffects::ArmedImmediate { chat_id, due_ms: now_ms };
                self.wait_first_paint = true;
                tx.wake_after(Duration::ZERO);
            }
            NavTrigger::HeldRepeat => {
                self.side_effects =
                    PendingChatSideEffects::Armed { chat_id, due_ms: now_ms.saturating_add(HELD_KEY_SETTLE_MS) };
                self.wait_first_paint = false;
                tx.wake_after(Duration::from_millis(HELD_KEY_SETTLE_MS as u64));
            }
        }
    }

    /// Cancels any pending held-key navigation and deferred side effects. Returns `(had_nav, had_fx)`.
    pub fn cancel_pending(&mut self) -> (bool, bool) {
        self.requests = self.requests.wrapping_add(1);
        let had_nav = !matches!(std::mem::take(&mut self.queue), ChatNavQueue::Idle);
        let had_fx = !matches!(std::mem::take(&mut self.side_effects), PendingChatSideEffects::Idle);
        self.wait_first_paint = false;
        (had_nav, had_fx)
    }

    /// Cancels queued navigation or pending side effects targeting `chat_id` (e.g. on chat delete).
    pub fn cancel_for_chat(&mut self, chat_id: &str) {
        if matches!(&self.queue, ChatNavQueue::Queued { target: Route::Chat { chat_id: id }, .. } if id == chat_id) {
            self.queue = ChatNavQueue::Idle;
        }
        if self.side_effects.chat_id() == Some(chat_id) {
            self.side_effects = PendingChatSideEffects::Idle;
            self.wait_first_paint = false;
        }
    }

    /// Rebuilds the O(1) workspace and managed-worktree indices from `workspaces`.
    pub fn rebuild_workspaces(&mut self, workspaces: &[WorkspaceEntry]) {
        self.workspaces_by_id.clear();
        self.managed_worktree_ids.clear();
        self.workspaces_by_id.reserve(workspaces.len());
        for (idx, ws) in workspaces.iter().enumerate() {
            self.workspaces_by_id.insert(ws.id.clone(), idx);
            if ws.managed_worktree {
                self.managed_worktree_ids.insert(ws.id.clone());
            }
        }
    }

    /// Records a newly appended workspace at `idx` in O(1).
    pub fn index_workspace_added(&mut self, idx: usize, ws: &WorkspaceEntry) {
        self.workspaces_by_id.insert(ws.id.clone(), idx);
        if ws.managed_worktree {
            self.managed_worktree_ids.insert(ws.id.clone());
        }
    }

    /// Removes `workspace_id` and re-indexes shifted indices after removal from `workspaces`.
    pub fn index_workspace_removed(&mut self, workspace_id: &str, workspaces: &[WorkspaceEntry]) {
        self.workspaces_by_id.remove(workspace_id);
        self.managed_worktree_ids.remove(workspace_id);
        if self.workspaces_by_id.len() != workspaces.len() {
            self.rebuild_workspaces(workspaces);
            return;
        }
        for (idx, ws) in workspaces.iter().enumerate() {
            self.workspaces_by_id.insert(ws.id.clone(), idx);
        }
    }

    /// O(1) lookup by id against `workspaces`, falling back only if `workspaces` was mutated
    /// directly without calling [`Self::rebuild_workspaces`] (e.g. direct test fixtures).
    #[must_use]
    pub fn workspace_by_id<'a>(&self, workspaces: &'a [WorkspaceEntry], id: &str) -> Option<&'a WorkspaceEntry> {
        if self.workspaces_by_id.len() == workspaces.len() {
            let idx = *self.workspaces_by_id.get(id)?;
            if let Some(entry) = workspaces.get(idx)
                && entry.id == id
            {
                return Some(entry);
            }
        }
        workspaces.iter().find(|w| w.id == id)
    }

    /// O(1) check for whether `workspace_id` is an Aiden-managed worktree, verifying the live
    /// entry's id and flag at the indexed slot (so even in-place flag flips stay accurate) and
    /// falling back only if `workspaces` was mutated directly without calling
    /// [`Self::rebuild_workspaces`].
    #[must_use]
    pub fn is_managed_worktree(&self, workspaces: &[WorkspaceEntry], workspace_id: &str) -> bool {
        if self.workspaces_by_id.len() == workspaces.len() {
            if let Some(&idx) = self.workspaces_by_id.get(workspace_id)
                && let Some(entry) = workspaces.get(idx)
                && entry.id == workspace_id
            {
                return entry.managed_worktree;
            }
            if !self.workspaces_by_id.contains_key(workspace_id) && !self.managed_worktree_ids.contains(workspace_id) {
                return false;
            }
        }
        workspaces.iter().any(|w| w.id == workspace_id && w.managed_worktree)
    }
}

/// Sidebar auto-expansion tracking kept on [`App`] (moved into a cohesive struct to keep
/// `App`'s field count within the structural ceiling).
#[derive(Debug, Default)]
pub(crate) struct SidebarExpansion {
    pub for_draft: Option<String>,
    pub initialized: bool,
}

impl App {
    /// Rebuilds the O(1) workspace and managed-worktree indices from `self.workspaces`.
    pub fn rebuild_workspace_index(&mut self) {
        self.navigation.rebuild_workspaces(&self.workspaces);
    }

    /// O(1) workspace lookup by id (falls back to a linear scan only if `self.workspaces` was
    /// mutated directly without calling [`Self::rebuild_workspace_index`]).
    #[must_use]
    pub fn workspace_by_id(&self, id: &str) -> Option<&WorkspaceEntry> {
        self.navigation.workspace_by_id(&self.workspaces, id)
    }

    /// O(1) managed-worktree membership check by workspace id.
    #[must_use]
    pub fn is_managed_worktree_id(&self, workspace_id: &str) -> bool {
        self.navigation.is_managed_worktree(&self.workspaces, workspace_id)
    }

    /// Syncs `self.sidebar.workspaces` from `self.workspaces` only when entries differ.
    pub(crate) fn sync_sidebar_workspaces(&mut self) {
        let same = self.sidebar.workspaces.len() == self.workspaces.len()
            && self.sidebar.workspaces.iter().zip(&self.workspaces).all(|(sw, w)| {
                sw.id == w.id
                    && sw.name == w.name
                    && sw.folder_path == w.folder_path
                    && sw.worktree_branch == w.worktree_branch
                    && sw.no_workspace == w.no_workspace
                    && sw.created_at == w.created_at as f64
            });
        if !same {
            self.sidebar.workspaces = self
                .workspaces
                .iter()
                .map(|w| aiden_shell_core::sidebar::SidebarWorkspace {
                    id: w.id.clone(),
                    name: w.name.clone(),
                    folder_path: w.folder_path.clone(),
                    worktree_branch: w.worktree_branch.clone(),
                    no_workspace: w.no_workspace,
                    created_at: w.created_at as f64,
                    updated_at: w.created_at as f64,
                })
                .collect();
        }
    }

    /// Whether `design_pane` already holds the exact same workspace list and `stores.local` `Arc`.
    pub(crate) fn design_workspaces_unchanged(&self, local: Option<&std::sync::Arc<aiden_json::Value>>) -> bool {
        let same_local = match (local, &self.navigation.design_workspaces_local) {
            (Some(doc), Some(prev)) => prev.upgrade().is_some_and(|p| std::sync::Arc::ptr_eq(&p, doc)),
            _ => false,
        };
        same_local
            && self.design_pane.mode_store.workspaces.as_deref().is_some_and(|list| {
                list.len() == self.workspaces.len()
                    && list.iter().zip(&self.workspaces).all(|(d, w)| {
                        d.id == w.id
                            && d.name == w.name
                            && d.folder_path == w.folder_path
                            && d.no_workspace == w.no_workspace
                    })
            })
    }

    /// `chat-sidebar.tsx`: a draft opened from anywhere shows its workspace expanded, and the
    /// first active chat's workspace starts expanded. Both only add, so a person can still
    /// collapse either afterwards.
    pub(crate) fn expand_active_workspaces(&mut self, open: Option<&str>) {
        let mut added = false;
        let draft = if open.is_none() && matches!(self.route(), Route::Home) {
            self.composer_snap.active_workspace_id.as_deref().map(|id| crate::workspaces::sidebar_group_id(self, id))
        } else {
            None
        };
        if draft != self.sidebar_expansion.for_draft {
            if let Some(id) = &draft {
                added |= self.shell.expanded.insert(id.clone());
            }
            self.sidebar_expansion.for_draft = draft;
        }
        if !self.sidebar_expansion.initialized {
            let active = match open {
                Some(id) => self.sidebar.chats.iter().find(|c| c.id == id).map(|c| c.workspace_id.clone()),
                None => self.composer_snap.active_workspace_id.clone(),
            }
            .map(|id| crate::workspaces::sidebar_group_id(self, &id));
            if let Some(id) = active.filter(|id| !id.is_empty()) {
                added |= self.shell.expanded.insert(id);
                self.sidebar_expansion.initialized = true;
            }
        }
        // The web stores every change to the set, not only a person's own toggles.
        if added {
            let ids = self.shell.expanded.iter().cloned().collect::<Vec<_>>().join(",");
            crate::ui_state::persist(self, "aiden-agent.sidebar.v1:expandedWorkspaceIds", &ids);
        }
    }
}

/// Virtual chat cursor used when stepping through `displayed_chats` across held-key repeats.
pub fn virtual_chat_id(s: &App) -> Option<&str> {
    match &s.navigation.queue {
        ChatNavQueue::Queued { target: Route::Chat { chat_id }, .. } => Some(chat_id.as_str()),
        ChatNavQueue::Queued { .. } => None,
        ChatNavQueue::Idle => s.open_chat_id(),
    }
}

/// Queues a held-key repeat chat step (`tx.key_repeat() == true`) without opening intermediate
/// routes, calling `tx.live_only()` + `tx.request_poll()` to flush once before frame presentation.
pub fn queue_chat_step(s: &mut App, target_chat_id: String, tx: &mut Tx) {
    s.navigation.requests = s.navigation.requests.wrapping_add(1);
    s.navigation.queue = ChatNavQueue::Queued { target: Route::Chat { chat_id: target_chat_id }, history_index: None };
    s.navigation.side_effects = PendingChatSideEffects::Idle;
    s.navigation.wait_first_paint = false;
    tx.live_only();
    tx.request_poll();
}

/// Queues a held-key repeat history traversal (`navigate.back` / `navigate.forward`), stepping a
/// lightweight virtual index without running intermediate route transitions.
pub fn queue_history_step(s: &mut App, direction: i32, tx: &mut Tx) {
    if s.history.is_empty() {
        return;
    }
    let current = match s.navigation.queue {
        ChatNavQueue::Queued { history_index: Some(idx), .. } => idx,
        _ => s.history_index,
    };
    let next = current as isize + direction as isize;
    if next < 0 || next as usize >= s.history.len() {
        return;
    }
    let next = next as usize;
    let Some(target) = s.history.get(next).cloned() else { return };
    s.navigation.requests = s.navigation.requests.wrapping_add(1);
    s.navigation.queue = ChatNavQueue::Queued { target, history_index: Some(next) };
    s.navigation.side_effects = PendingChatSideEffects::Idle;
    s.navigation.wait_first_paint = false;
    tx.live_only();
    tx.request_poll();
}

/// Navigates to `route` from a Rune input handler (`tx`), immediately switching visible UI and
/// arming deferred non-visual side effects for chat routes.
pub fn navigate_from_tx(s: &mut App, route: Route, trigger: NavTrigger, tx: &mut Tx) {
    s.navigation.requests = s.navigation.requests.wrapping_add(1);
    s.navigation.queue = ChatNavQueue::Idle;
    let before = s.route().clone();
    let target_chat = match &route {
        Route::Chat { chat_id } if !s.is_chat_deleted(chat_id) => Some(chat_id.clone()),
        _ => None,
    };
    if let Some(chat_id) = target_chat.as_ref()
        && before != route
    {
        let now = s.now();
        s.navigation.arm_side_effects(chat_id.clone(), trigger, now, tx);
    } else {
        s.navigation.side_effects = PendingChatSideEffects::Idle;
        s.navigation.wait_first_paint = false;
    }
    s.navigate_inner(route, false);
    if *s.route() == before {
        // Navigation was a no-op or held by a blocker: do not leave stale side effects armed.
        s.navigation.side_effects = PendingChatSideEffects::Idle;
        s.navigation.wait_first_paint = false;
    }
}

/// Traverses browser-style route history from a Rune input handler (`tx`), deferring non-visual
/// chat side effects according to `trigger`.
pub fn traverse_from_tx(s: &mut App, direction: i32, trigger: NavTrigger, tx: &mut Tx) {
    s.navigation.queue = ChatNavQueue::Idle;
    if s.held_by_open_work() {
        return;
    }
    s.navigation.requests = s.navigation.requests.wrapping_add(1);
    let next_idx = s.history_index as isize + direction as isize;
    let next_chat = (next_idx >= 0).then(|| s.history.get(next_idx as usize)).flatten().and_then(|r| match r {
        Route::Chat { chat_id } if !s.is_chat_deleted(chat_id) => Some(chat_id.clone()),
        _ => None,
    });
    let before_idx = s.history_index;
    if let Some(chat_id) = next_chat {
        let now = s.now();
        s.navigation.arm_side_effects(chat_id, trigger, now, tx);
    } else {
        s.navigation.side_effects = PendingChatSideEffects::Idle;
        s.navigation.wait_first_paint = false;
    }
    s.traverse_history(direction);
    if s.history_index == before_idx {
        s.navigation.side_effects = PendingChatSideEffects::Idle;
        s.navigation.wait_first_paint = false;
    }
}

/// Cancels any pending held-key navigation or deferred side effects on Escape. Returns `true`
/// only when an unflushed queued navigation was cancelled (so Escape stays free for dialogs/stop
/// when only background side effects were armed).
pub fn handle_escape(s: &mut App) -> bool {
    let (had_nav, _had_fx) = s.navigation.cancel_pending();
    had_nav
}

/// Runs inside `app::poll`: flushes any coalesced held-key navigation target once before the
/// frame presents, and fires settled deferred non-visual chat side effects once their deadline
/// elapses.
pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = aiden_feature_transcript::mermaid::poll(s, tx);
    match std::mem::take(&mut s.navigation.queue) {
        ChatNavQueue::Idle => {}
        ChatNavQueue::Queued { target, history_index } => {
            if let Some(target_idx) = history_index {
                let delta = target_idx as i32 - s.history_index as i32;
                if delta != 0 {
                    traverse_from_tx(s, delta, NavTrigger::HeldRepeat, tx);
                    changed = true;
                }
            } else {
                navigate_from_tx(s, target, NavTrigger::HeldRepeat, tx);
                changed = true;
            }
            return changed;
        }
    }

    let now = s.now();
    changed
        | match s.navigation.side_effects.clone() {
            PendingChatSideEffects::Idle => false,
            PendingChatSideEffects::ArmedImmediate { chat_id, due_ms } => {
                if s.open_chat_id() != Some(chat_id.as_str()) {
                    s.navigation.side_effects = PendingChatSideEffects::Idle;
                    s.navigation.wait_first_paint = false;
                    return changed;
                }
                if s.navigation.wait_first_paint {
                    s.navigation.wait_first_paint = false;
                    tx.wake_after(Duration::ZERO);
                    return changed;
                }
                if now < due_ms {
                    let rem = (due_ms - now).max(1) as u64;
                    tx.wake_after(Duration::from_millis(rem));
                    return changed;
                }
                fire_deferred_side_effects(s, tx)
            }
            PendingChatSideEffects::Armed { chat_id, due_ms } => {
                if s.open_chat_id() != Some(chat_id.as_str()) {
                    s.navigation.side_effects = PendingChatSideEffects::Idle;
                    return changed;
                }
                if now < due_ms {
                    let rem = (due_ms - now).max(1) as u64;
                    tx.wake_after(Duration::from_millis(rem));
                    return changed;
                }
                fire_deferred_side_effects(s, tx)
            }
        }
}

/// Executes the single coalesced wave of non-visual post-navigation side effects (Git status and
/// branch probe, PR chip refresh); clearing `side_effects` to `Idle` also unblocks the
/// read-marker flush and background diff/Git polls later in the same `app::poll` pass.
/// Returns `true` only when visible UI state actually changed.
fn fire_deferred_side_effects(s: &mut App, _tx: &mut Tx) -> bool {
    s.navigation.side_effects = PendingChatSideEffects::Idle;
    s.navigation.wait_first_paint = false;
    s.navigation.side_effect_waves += 1;
    let docked_before = s.shell.docked_right_panel;
    let top_ws_before = s.top.workspace.clone();
    let env_before = (
        s.environment_ui.open_tabs.clone(),
        s.environment_ui.active_tab,
        s.environment_ui.review_subtab,
        s.environment_ui.git_probe.is_repo,
        s.environment_ui.git_probe.branch.clone(),
    );
    let pr_before = (
        s.github_pr.links.clone(),
        s.github_pr.current.clone(),
        s.github_pr.remote_can_host,
        s.github_pr.branch_can_open,
        s.github_pr.chip_announcement.clone(),
        s.github_pr.sidebar.clone(),
    );
    s.sync_environment_ui();
    crate::github_pr::sync_sidebar_pull_requests(s);
    let top_ws_changed = match (&top_ws_before, &s.top.workspace) {
        (Some(a), Some(b)) => {
            a.access != b.access
                || a.git.as_ref().map(|g| (g.is_repo, g.branch.as_deref(), g.detached))
                    != b.git.as_ref().map(|g| (g.is_repo, g.branch.as_deref(), g.detached))
        }
        (None, None) => false,
        _ => true,
    };
    docked_before != s.shell.docked_right_panel
        || top_ws_changed
        || env_before
            != (
                s.environment_ui.open_tabs.clone(),
                s.environment_ui.active_tab,
                s.environment_ui.review_subtab,
                s.environment_ui.git_probe.is_repo,
                s.environment_ui.git_probe.branch.clone(),
            )
        || pr_before
            != (
                s.github_pr.links.clone(),
                s.github_pr.current.clone(),
                s.github_pr.remote_can_host,
                s.github_pr.branch_can_open,
                s.github_pr.chip_announcement.clone(),
                s.github_pr.sidebar.clone(),
            )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: &str, managed_worktree: bool) -> WorkspaceEntry {
        WorkspaceEntry {
            id: id.to_owned(),
            name: id.to_owned(),
            folder_path: Some(format!("/tmp/{id}")),
            created_at: 0,
            scratch: false,
            no_workspace: false,
            managed_worktree,
            worktree_branch: managed_worktree.then(|| format!("aiden/{id}")),
        }
    }

    #[test]
    fn workspace_index_matches_linear_scan_on_300_worktrees_and_updates_on_add_remove() {
        let mut list: Vec<WorkspaceEntry> = (0..300).map(|i| ws(&format!("ws-{i:03}"), i % 2 == 0)).collect();
        let mut nav = NavigationState::default();
        nav.rebuild_workspaces(&list);
        assert_eq!(nav.workspaces_by_id.len(), 300);
        assert_eq!(nav.managed_worktree_ids.len(), 150);

        for i in 0..300 {
            let id = format!("ws-{i:03}");
            let linear_managed = list.iter().any(|w| w.id == id && w.managed_worktree);
            assert_eq!(nav.is_managed_worktree(&list, &id), linear_managed, "id={id}");
            assert_eq!(nav.workspace_by_id(&list, &id).map(|w| w.id.as_str()), Some(id.as_str()));
        }
        assert!(!nav.is_managed_worktree(&list, "ws-missing"));
        assert!(nav.workspace_by_id(&list, "ws-missing").is_none());

        // Incremental add.
        let added = ws("ws-300", true);
        list.push(added.clone());
        nav.index_workspace_added(list.len() - 1, &added);
        assert!(nav.is_managed_worktree(&list, "ws-300"));
        assert_eq!(nav.workspace_by_id(&list, "ws-300").map(|w| w.id.as_str()), Some("ws-300"));

        // Removal re-indexes shifted slots cleanly.
        list.remove(10);
        nav.index_workspace_removed("ws-010", &list);
        assert!(!nav.is_managed_worktree(&list, "ws-010"));
        assert!(nav.workspace_by_id(&list, "ws-010").is_none());
        assert_eq!(nav.workspace_by_id(&list, "ws-300").map(|w| w.id.as_str()), Some("ws-300"));

        // In-place flag flip without length change still returns live state in O(1).
        list[0].managed_worktree = false;
        assert!(!nav.is_managed_worktree(&list, "ws-000"));
        list[0].managed_worktree = true;
        assert!(nav.is_managed_worktree(&list, "ws-000"));

        // Direct test mutation without rebuild still falls back safely.
        list.retain(|w| w.id == "ws-000");
        assert!(nav.is_managed_worktree(&list, "ws-000"));
        assert!(!nav.is_managed_worktree(&list, "ws-002"));
        assert!(nav.workspace_by_id(&list, "ws-002").is_none());
    }

    #[test]
    fn pending_side_effects_cancel_on_escape_and_chat_delete() {
        let mut nav = NavigationState {
            queue: ChatNavQueue::Queued { target: Route::Chat { chat_id: "c-2".to_owned() }, history_index: None },
            side_effects: PendingChatSideEffects::Armed { chat_id: "c-2".to_owned(), due_ms: 200 },
            ..NavigationState::default()
        };
        assert!(nav.is_deferring_side_effects());

        // Deleting an unrelated chat preserves the pending queue/side effects.
        nav.cancel_for_chat("c-99");
        assert!(nav.queue.is_queued());
        assert!(nav.side_effects.is_armed());

        // Deleting the target chat cancels both.
        nav.cancel_for_chat("c-2");
        assert!(!nav.queue.is_queued());
        assert!(!nav.side_effects.is_armed());

        // Escape cancels pending queue and side effects.
        nav.queue = ChatNavQueue::Queued { target: Route::Chat { chat_id: "c-3".to_owned() }, history_index: None };
        nav.side_effects = PendingChatSideEffects::ArmedImmediate { chat_id: "c-3".to_owned(), due_ms: 100 };
        assert_eq!(nav.cancel_pending(), (true, true));
        assert!(!nav.is_deferring_side_effects());
    }
}
