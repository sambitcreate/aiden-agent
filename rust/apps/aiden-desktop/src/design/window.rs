//! Per-window Design Mode pane (`DesktopDesignPane`) composing [`DesignCanvasShell`],
//! [`DesignModeStore`], [`DesignAppChipState`], [`DesignViewState`], and the shared
//! [`ElementChipStore`] & [`SharedNodeStores`], ready for Wave I3-C2 to mount in `App` & `view.rs`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};
use aiden_design_canvas::canvas_tools::handlers::DesignWorkspacePermission;
use aiden_design_core::canvas_summary::DesignViewState;
use aiden_design_core::comments::{design_comments_block, queued_comments};
use aiden_design_core::design_app::{DesignAppStatus, DesignAppsSnapshot as CoreAppsSnapshot};
use aiden_design_core::schema::empty_design_canvas;
use aiden_feature_composer::{
    ComposerHost, DesignCommentBlockFn, DesignCommentSendToken, DesignCommentTray, DesignCrop, DesignTrayComment,
    MarkDesignCommentsResult, settle_design_comment_save_by_id,
};
use aiden_feature_design_mode::app_chrome::app_chip::{
    ChipViewHandlers, DesignAppChipState, DesignAppsSnapshotCache, design_app_chip_view,
};
use aiden_feature_design_mode::app_chrome::app_consent::{
    DesignAppConsentStore, DesignAppProblemToastsState, consent_not_now_key,
};
use aiden_feature_design_mode::app_chrome::app_logs::{DesignAppLogsState, LogDrawerKind};
use aiden_feature_design_mode::app_chrome::app_sheets::ConnectAttempt;
use aiden_feature_design_mode::app_chrome::design_mode::{
    ChatDesignMeta, DesignModeSource, DesignModeStore, WorkspaceDesignMeta,
};
use aiden_feature_design_mode::app_chrome::mode_consent::{DesignModeConsentRequest, DesignModeConsentStore};
use aiden_feature_design_mode::app_chrome::top_bar::{DesignModeToggleHandler, design_mode_toggle_view};
use aiden_feature_design_mode::app_chrome::types::{DesignAppsUiSnapshot, DesignPane, DesignPaneState};
use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CanvasFocusRequest;
use aiden_feature_design_mode::canvas_core::design_board_client::DesignBoardClientCache;
use aiden_feature_design_mode::canvas_core::element_chip_store::{ElementChipStore, PeekedDesignChips};
use aiden_feature_design_mode::canvas_shell::design_canvas_state::{
    CommentSendUndoToken, DesignCanvasShell, PANEL_STORAGE_KEY, canvas_key_from_rune,
};
use aiden_feature_design_mode::canvas_shell::design_canvas_view::{
    HasDesignCanvasShell, design_canvas_view_with, handle_design_canvas_global_key,
};
use aiden_feature_design_mode::canvas_shell::ipc::DesignCanvasIpc;
use aiden_feature_design_mode::frame_helpers::frame_snapshots::SnapshotScheme;
use aiden_feature_design_mode::inspect::{DesignInspectState, FrameTokenCache, KeptMeasuresState};
use aiden_feature_design_mode::nodes::shared::SharedNodeStores;
use aiden_feature_design_mode::panels::element_chips::DesignElementChipsState;
use aiden_feature_design_mode::panels::layout::DesignPane as LayoutDesignPane;
use aiden_feature_design_mode::panels::tweaks_panel::{TWEAK_FOLDERS_STORAGE_KEY, TWEAKS_FLOAT_STORAGE_KEY};
use aiden_keymap::KeyboardPlatform;
use aiden_ui::layers::LayerStack;
use aiden_ui::toast::ToastKind;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, KeyEvent, Tx, row};

use aiden_browser::engine::BrowserEngine;

use crate::design::ipc::{DesignUiEvent, DesignWakeFn, DesktopDesignCanvasIpc};
use crate::design::page_host::DesignPageHost;
use crate::design::runtime::{DesignChatRecord, DesignHostRequest, DesignWorkspaceRecord, DesktopDesignRuntime};

/// Host-level side effects emitted by [`DesktopDesignPane::drain_events`] for `App::poll`.
#[derive(Debug, Clone)]
pub enum DesignPaneHostEffect {
    /// Canvas or runtime asked to toggle design mode on `chat_id`.
    SetDesignModeRequested { chat_id: String, enabled: bool },
    /// Canvas delegated `⌘F` / `Ctrl+F` to chat find.
    ChatFindRequested { command: String },
    /// User requested downloading a JSON backup of the canvas document.
    DownloadBackupRequested { json: String },
    /// A pending `mark_comments_sent` save settled for `save_id`.
    CommentSaveSettled { save_id: u64, token: Option<DesignCommentSendToken> },
    /// Canvas requested copying plain text to the host clipboard.
    CopyClipboardRequested { text: String },
    /// Canvas requested opening a URL in the system browser.
    OpenUrlRequested { url: String },
    /// Live design app snapshot changed for `workspace_id` (feeds Browser panel Local servers).
    AppsSnapshotUpdated { workspace_id: String, apps: Vec<DesignAppStatus> },
    /// A message for the window's toaster from a design-mode store.
    Toast { kind: ToastKind, title: String, description: Option<String> },
    /// The Connect sheet's `designApp:connect` settled.
    ConnectSettled { attempt: ConnectAttempt, result: Box<Result<DesignAppStatus, String>> },
    /// Host UI dialog or clipboard-image request from a canvas handler.
    HostRequest(DesignHostRequest),
}

/// Top-level per-window Design Mode pane controller and view host.
pub struct DesktopDesignPane {
    runtime: Arc<DesktopDesignRuntime>,
    ipc: Rc<RefCell<DesktopDesignCanvasIpc>>,
    event_rx: mpsc::Receiver<DesignUiEvent>,
    pub shell: DesignCanvasShell,
    pub mode_store: DesignModeStore,
    pub app_chip: DesignAppChipState,
    pub app_consent_store: DesignAppConsentStore,
    pub app_problem_toasts: DesignAppProblemToastsState,
    pub mode_consent_store: DesignModeConsentStore,
    pub logs_drawer: DesignAppLogsState,
    pub apps_cache: DesignAppsSnapshotCache,
    pub board_cache: DesignBoardClientCache,
    pub view_state: Option<DesignViewState>,
    pub element_chips: ElementChipStore,
    pub shared_stores: SharedNodeStores,
    pub stacked_panes: BTreeMap<String, LayoutDesignPane>,
    /// What the Environment panel and Quick View showed before design mode, given back on exit.
    pub saved_workbench: Option<crate::environment_ui::SavedWorkbench>,
    /// Last active design-mode state seen by workbench suspension (`useDesignWorkbenchSuspension`).
    pub last_design_active: bool,
    storage: BTreeMap<String, String>,
    /// What of the canvas's storage is on disk.
    saved_storage: BTreeMap<String, String>,
    next_comment_token_id: u64,
    comment_tokens: BTreeMap<u64, CommentSendUndoToken>,
    /// Comments marked sent whose canvas save the send waits for: the marks, and the save.
    pending_comment_saves: BTreeMap<u64, (CommentSendUndoToken, u64)>,
    pending_connect_scan_id: u64,
    logs_poll_in_flight: bool,
    /// The engine pages inside the canvas's live frames.
    pub pages: DesignPageHost,
    /// The canvas is mounted on screen for the open chat (its presence counts for live apps).
    canvas_active: bool,
    /// The app's clock at the last [`Self::sync_canvas_host`].
    now_ms: u64,
    /// The canvas region's size in the last layout, read by the view.
    pub canvas_size_seen: std::cell::Cell<Option<(f64, f64)>>,
    /// Whether the window has focus, for the shell that replaces this one too.
    window_focused: bool,
    /// The chat and canvas panes are stacked in the last layout, read by the view.
    pub stacked_seen: std::cell::Cell<bool>,
}

impl DesktopDesignPane {
    /// Creates a new per-window Design Mode pane backed by the shared [`DesktopDesignRuntime`].
    pub fn new(runtime: Arc<DesktopDesignRuntime>, sender_id: impl Into<String>, wake: Option<DesignWakeFn>) -> Self {
        let design_mode = runtime.design_mode_enabled();
        let design_live = runtime.design_live_enabled();
        let element_chips = runtime.element_chips.clone();
        let pages = DesignPageHost::new(Arc::clone(&runtime.page_broker), wake.clone());
        let (ipc, event_rx) = DesktopDesignCanvasIpc::new(Arc::clone(&runtime), sender_id, wake);
        let ipc_rc = Rc::new(RefCell::new(ipc));
        let storage = BTreeMap::new();
        let shell = build_shell("", "", design_live, Rc::clone(&ipc_rc), storage.clone(), element_chips.clone());
        let shared_stores = shell.stores.clone();
        let mode_store = DesignModeStore::with_chip_store(design_mode, element_chips.clone());
        let app_chip = DesignAppChipState::with_chip_store("", design_live, element_chips.clone());

        Self {
            runtime,
            ipc: ipc_rc,
            event_rx,
            shell,
            mode_store,
            app_chip,
            app_consent_store: DesignAppConsentStore::new(),
            app_problem_toasts: DesignAppProblemToastsState::new(),
            mode_consent_store: DesignModeConsentStore::new(),
            logs_drawer: DesignAppLogsState::default(),
            apps_cache: DesignAppsSnapshotCache::new(),
            board_cache: DesignBoardClientCache::new(),
            view_state: None,
            element_chips,
            shared_stores,
            stacked_panes: BTreeMap::new(),
            saved_workbench: None,
            last_design_active: false,
            storage,
            saved_storage: BTreeMap::new(),
            next_comment_token_id: 1,
            comment_tokens: BTreeMap::new(),
            pending_comment_saves: BTreeMap::new(),
            pending_connect_scan_id: 0,
            logs_poll_in_flight: false,
            pages,
            canvas_active: false,
            now_ms: 0,
            canvas_size_seen: std::cell::Cell::new(None),
            window_focused: true,
            stacked_seen: std::cell::Cell::new(false),
        }
    }

    /// Whether the window shows `chat_id`'s canvas now.
    fn shows_canvas_of(&self, chat_id: &str) -> bool {
        let shell = &self.shell;
        let (width, height) = shell.view_size;
        self.canvas_active && shell.chat_id == chat_id && !shell.hidden && width >= 1.0 && height >= 1.0
    }

    /// The view saw the canvas region laid out at `size`; returns true when a poll must apply it.
    pub fn observe_canvas_size(&self, size: (f64, f64)) -> bool {
        self.canvas_size_seen.replace(Some(size)) != Some(size) && size != self.shell.view_size
    }

    /// Keeps the canvas shell mounted, sized, timed and visible as the window shows it
    /// (`DesignCanvas`'s mount, `ResizeObserver`, timers and `DesignPaneContext`), so its view
    /// reports reach main's presence count. `shown` is `Some(hidden)` while the open chat is in
    /// design mode, `hidden` on the stacked Chat pane; `None` unmounts. Returns whether to redraw.
    pub fn sync_canvas_host(&mut self, shown: Option<bool>, folder: Option<&Path>, now_ms: i64, tx: &mut Tx) -> bool {
        self.now_ms = u64::try_from(now_ms).unwrap_or_default();
        let Some(hidden) = shown else {
            let was = std::mem::take(&mut self.canvas_active);
            if was {
                self.shell.unmount();
            }
            self.shell.poll_closed(now_ms, tx);
            return was;
        };
        let mut changed = false;
        if !self.shell.mounted {
            let (chat_id, workspace_id) = (self.shell.chat_id.clone(), self.shell.workspace_id.clone());
            self.open_for_chat(&chat_id, Some(&workspace_id), folder);
            changed = true;
        }
        self.canvas_active = true;
        if self.shell.hidden != hidden {
            self.shell.set_hidden(hidden);
            changed = true;
        }
        if let Some(size) =
            self.canvas_size_seen.get().filter(|s| *s != self.shell.view_size && s.0 >= 1.0 && s.1 >= 1.0)
        {
            self.shell.set_view_size(size);
            changed = true;
        }
        self.sync_window_focus();
        let (toasts, answers) = (self.shell.toasts.stack().ids(), self.shell.answers_shown());
        changed |= self.shell.poll_frames(now_ms, tx);
        changed |= self.shell.toasts.stack().ids() != toasts || self.shell.answers_shown() != answers;
        let due = [self.shell.view.report_due_ms(), self.shell.sync.next_timer_due_ms(), self.shell.late_save_due_ms()]
            .into_iter()
            .flatten()
            .min();
        if let Some(due) = due {
            tx.wake_after(std::time::Duration::from_millis(due.saturating_sub(self.shell.sync.now_ms).max(1)));
        }
        if !self.shell.toasts.stack().ids().is_empty() {
            tx.wake_after(std::time::Duration::from_millis(250));
        }
        changed
    }

    /// Saves what the canvases still hold and waits at most `wait` for it. No frame is drawn any
    /// more while Aiden quits, so this hears the answers a frame would have. False when edits are
    /// left unsaved.
    pub(crate) fn save_before_quit(&mut self, wait: Duration) -> bool {
        self.shell.sync.flush_all_pending_saves();
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + wait;
        while self.shell.sync.design_saving() {
            let left = deadline.saturating_sub(clock.monotonic());
            if left.is_zero() {
                break;
            }
            match self.event_rx.recv_timeout(left) {
                Ok(DesignUiEvent::SaveReply { req_id, reply }) => self.shell.sync.deliver_save_reply(req_id, reply),
                Ok(DesignUiEvent::GetReply { req_id, result }) => self.shell.sync.deliver_get_reply(req_id, result),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        !self.shell.sync.design_dirty() && !self.shell.sync.design_saving()
    }

    /// `document.hasFocus()` for the canvas, also after the pane opens another chat.
    pub fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
        if !focused {
            self.shell.on_window_blur();
        }
        self.sync_window_focus();
    }

    fn sync_window_focus(&mut self) {
        if self.shell.window_focused != self.window_focused {
            self.shell.window_focused = self.window_focused;
            self.shell.sync_effects();
        }
    }

    /// Aiden's applied scheme: component cards are drawn in it, on the canvas and in pictures.
    pub fn set_app_dark(&mut self, dark: bool) {
        self.runtime.set_app_dark(dark);
        self.shell.set_app_scheme(if dark { SnapshotScheme::Dark } else { SnapshotScheme::Light });
    }

    /// Runs the pages inside the canvas's live frames. Returns whether to redraw.
    pub fn tick_pages(&mut self, engine: &Arc<dyn BrowserEngine>, tx: &mut Tx) -> bool {
        let posts = self.ipc.borrow_mut().take_frame_posts();
        self.pages.tick(&mut self.shell, engine, self.canvas_active, posts, tx)
    }

    /// Active stacked pane (`Chat` or `Canvas`) for `chat_id` when the window is narrower than 680 px.
    pub fn stacked_pane(&self, chat_id: &str) -> LayoutDesignPane {
        self.stacked_panes.get(chat_id).copied().unwrap_or(LayoutDesignPane::Chat)
    }

    /// `hasRefusedDesignCanvas(workspaceId)`: the workspace's canvas holds edits its store refused.
    pub fn has_refused_canvas(&self, workspace_id: &str) -> bool {
        self.shell.sync.has_refused_design_canvas(workspace_id) || self.runtime.refused_workspaces.has(workspace_id)
    }

    /// `discardRefusedDesignCanvas(workspaceId)`: gives those edits up, and their close guard.
    pub fn discard_refused_canvas(&mut self, workspace_id: &str) {
        self.shell.sync.discard_refused_design_canvas(workspace_id);
        aiden_feature_design_mode::canvas_shell::ipc::DesignCanvasIpc::clear_refused(
            &mut *self.ipc.borrow_mut(),
            workspace_id,
        );
    }

    /// Every canvas goes back to what is saved: the window closes, and the person gave its unsaved
    /// edits up.
    pub fn discard_unsaved(&mut self) {
        for workspace_id in self.shell.sync.discard_unsaved() {
            aiden_feature_design_mode::canvas_shell::ipc::DesignCanvasIpc::clear_refused(
                &mut *self.ipc.borrow_mut(),
                &workspace_id,
            );
        }
    }

    /// Switches the stacked pane (`Chat` or `Canvas`) for `chat_id`.
    pub fn set_stacked_pane(&mut self, chat_id: &str, pane: LayoutDesignPane) {
        self.stacked_panes.insert(chat_id.to_owned(), pane);
    }

    /// Synchronizes desktop workspace metadata into `mode_store` and `DesktopDesignRuntime`,
    /// preserving each workspace's real persisted permission.
    pub fn sync_workspaces(&mut self, workspaces: Vec<WorkspaceDesignMeta>) {
        let with_perms = workspaces
            .into_iter()
            .map(|ws| {
                let perm = self
                    .runtime
                    .workspace_record(&ws.id)
                    .map(|r| r.permission)
                    .unwrap_or(DesignWorkspacePermission::ReadWrite);
                (ws, perm)
            })
            .collect();
        self.sync_workspaces_with_permissions(with_perms);
    }

    /// Synchronizes desktop workspace metadata and explicit permissions into `mode_store` and
    /// `DesktopDesignRuntime`.
    pub fn sync_workspaces_with_permissions(
        &mut self,
        workspaces: Vec<(WorkspaceDesignMeta, DesignWorkspacePermission)>,
    ) {
        let mut metas = Vec::with_capacity(workspaces.len());
        for (ws, permission) in workspaces {
            let folder_path = ws.folder_path.as_deref().filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
            self.runtime.register_workspace(DesignWorkspaceRecord {
                id: ws.id.clone(),
                folder_path,
                permission,
                no_workspace: ws.no_workspace,
            });
            metas.push(ws);
        }
        self.mode_store.set_workspaces(Some(metas));
    }

    /// Begins an asynchronous running-server scan for the Connect sheet.
    pub fn begin_connect_scan(&mut self, workspace_id: &str, read_id: u64) {
        self.pending_connect_scan_id = read_id;
        self.ipc.borrow().scan_running_apps_async(workspace_id);
    }

    /// Opens the live logs drawer for `(workspace_id, app_root, kind)` and starts reading logs asynchronously.
    #[allow(clippy::too_many_arguments, reason = "mirrors DesignAppLogsState::open_for parameters")]
    pub fn open_logs_drawer(
        &mut self,
        workspace_id: &str,
        app_root: &str,
        kind: LogDrawerKind,
        opener_key: Option<&str>,
        layers: &mut LayerStack,
        reduced: bool,
        now_ms: f64,
    ) {
        self.logs_drawer.open_for(app_root, kind, opener_key, layers, reduced, now_ms);
        let query = self.logs_drawer.next_query();
        self.logs_poll_in_flight = true;
        self.ipc.borrow().read_logs_async(
            workspace_id,
            app_root,
            kind,
            query.after,
            query.run,
            aiden_feature_design_mode::app_chrome::app_logs::DESIGN_APP_LOGS_KEEP,
        );
    }

    /// Synchronizes a chat's persisted metadata into `mode_store` and `DesktopDesignRuntime`.
    pub fn sync_chat_meta(&mut self, meta: ChatDesignMeta) {
        let ws_id = meta.workspace_id.as_deref().filter(|s| !s.is_empty()).unwrap_or("default").to_owned();
        let on = meta.design_mode == Some(true);
        self.runtime.register_chat(DesignChatRecord {
            id: meta.id.clone(),
            title: meta.title.clone(),
            workspace_id: ws_id,
            design_mode: on,
            bot_id: meta.bot_id.clone(),
            owner: meta.owner_kind.clone(),
        });
        self.mode_store.set_chat(meta);
    }

    /// Returns true if the shell is already mounted for `(chat_id, workspace_id)`.
    pub fn is_mounted_for(&self, chat_id: &str, workspace_id: &str) -> bool {
        self.shell.chat_id == chat_id && self.shell.workspace_id == workspace_id
    }

    /// Underlying process-wide [`DesktopDesignRuntime`].
    pub fn runtime(&self) -> &Arc<DesktopDesignRuntime> {
        &self.runtime
    }

    /// Underlying [`DesktopDesignCanvasIpc`] handle for direct host actions (app start/stop, Studio assets, etc.).
    pub fn ipc(&self) -> &Rc<RefCell<DesktopDesignCanvasIpc>> {
        &self.ipc
    }

    /// Mounts or switches the Design pane to `chat_id` in `workspace_id` / `workspace_path`.
    pub fn open_for_chat(&mut self, chat_id: &str, workspace_id: Option<&str>, workspace_path: Option<&Path>) {
        let ws_id = workspace_id.filter(|s| !s.is_empty()).unwrap_or("default").to_owned();

        // Ensure runtime directory knows about this workspace & chat so IPC / tools resolve them immediately,
        // preserving any real persisted workspace permission (e.g. read-only).
        if let Some(folder) = workspace_path {
            let permission = self
                .runtime
                .workspace_record(&ws_id)
                .map(|r| r.permission)
                .unwrap_or(DesignWorkspacePermission::ReadWrite);
            self.runtime.register_workspace(DesignWorkspaceRecord {
                id: ws_id.clone(),
                folder_path: Some(folder.to_path_buf()),
                permission,
                no_workspace: false,
            });
        }
        let existing_on = self
            .mode_store
            .chat(chat_id)
            .and_then(|c| c.design_mode)
            .or_else(|| self.runtime.chat_record(chat_id).map(|c| c.design_mode))
            .unwrap_or(false);
        let title = self
            .mode_store
            .chat(chat_id)
            .map(|c| c.title.clone())
            .or_else(|| self.runtime.chat_record(chat_id).map(|c| c.title))
            .unwrap_or_else(|| "Chat".to_owned());

        // Who owns the chat stays known: a Bot's or another feature's chat never runs an app.
        let known = self.runtime.chat_record(chat_id);
        self.runtime.register_chat(DesignChatRecord {
            id: chat_id.to_owned(),
            title: title.clone(),
            workspace_id: ws_id.clone(),
            design_mode: existing_on,
            bot_id: known.as_ref().and_then(|chat| chat.bot_id.clone()),
            owner: known.and_then(|chat| chat.owner),
        });

        let mut chat_meta = ChatDesignMeta::project(chat_id, title, ws_id.clone());
        if existing_on {
            chat_meta.design_mode = Some(true);
        }
        self.mode_store.set_chat(chat_meta);

        if let Some(folder) = workspace_path {
            let ws_meta = WorkspaceDesignMeta {
                id: ws_id.clone(),
                name: folder.file_name().and_then(|n| n.to_str()).unwrap_or(&ws_id).to_owned(),
                folder_path: Some(folder.to_string_lossy().into_owned()),
                no_workspace: false,
            };
            let unchanged =
                self.mode_store.workspaces.as_ref().and_then(|list| list.iter().find(|w| w.id == ws_id)).is_some_and(
                    |w| {
                        w.name == ws_meta.name
                            && w.folder_path == ws_meta.folder_path
                            && w.no_workspace == ws_meta.no_workspace
                    },
                );
            if !unchanged {
                let mut list = self.mode_store.workspaces.clone().unwrap_or_default();
                if let Some(slot) = list.iter_mut().find(|w| w.id == ws_id) {
                    *slot = ws_meta;
                } else {
                    list.push(ws_meta);
                }
                self.mode_store.set_workspaces(Some(list));
            }
        }

        if std::mem::take(&mut self.canvas_active) {
            self.shell.unmount();
        }
        self.pages.close_all(&self.shell);
        drop(self.ipc.borrow_mut().take_frame_posts());
        self.ipc.borrow().set_context(chat_id, &ws_id);
        self.storage = self.shell.storage.clone();
        let design_live = self.runtime.design_live_enabled();
        let mut shell = build_shell(
            &ws_id,
            chat_id,
            design_live,
            Rc::clone(&self.ipc),
            self.storage.clone(),
            self.element_chips.clone(),
        );
        shell.keep_window_feedback(&self.shell);
        shell.sync.take_over_closed(&mut self.shell.sync);
        // The new canvas counts what came for its chat before it: kept for the chat, or by its last canvas.
        shell.focus_store = std::mem::take(&mut self.shell.focus_store);
        let kept = shell.focus_store.take(chat_id).map(|request| (self.now_ms.saturating_sub(request.at), request));
        let last = self.shell.pending_focus.take().filter(|_| self.shell.chat_id == chat_id);
        let early = kept.or_else(|| last.map(|req| (self.shell.sync.now_ms.saturating_sub(req.at), req)));
        self.shell = shell;
        if let Some((age, request)) = early {
            self.shell.receive_early_focus(request, age);
        }
        self.shared_stores = self.shell.stores.clone();

        self.app_chip = DesignAppChipState::with_chip_store(chat_id, design_live, self.element_chips.clone());
        self.app_chip.has_show_logs = true;
        self.app_chip.has_show_board_logs = true;
        self.app_chip.hydrate_from_cache(&self.apps_cache, Some(&self.board_cache));
        self.refresh_view_state();
    }

    /// Gives the canvas what it kept in an earlier run: the side panel and the Tweaks folds.
    pub fn restore_storage(&mut self, saved: &aiden_json::Object) {
        for key in [PANEL_STORAGE_KEY, TWEAK_FOLDERS_STORAGE_KEY, TWEAKS_FLOAT_STORAGE_KEY] {
            if let Some(value) = saved.get(key).and_then(aiden_json::Value::as_str) {
                self.saved_storage.insert(key.to_owned(), value.to_owned());
            }
        }
        self.storage = self.saved_storage.clone();
        self.shell.storage = self.saved_storage.clone();
    }

    /// The canvas's storage that changed since it was last saved.
    pub fn take_storage_changes(&mut self) -> Vec<(String, String)> {
        let changed: Vec<_> = self
            .shell
            .storage
            .iter()
            .filter(|(key, value)| self.saved_storage.get(*key) != Some(*value))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        self.saved_storage.extend(changed.iter().cloned());
        changed
    }

    /// Toggles design mode on `chat_id` from top-bar toggle, `/design`, or `⇧⌘L`.
    pub fn toggle_design_mode(&mut self, chat_id: &str, source: DesignModeSource) -> Option<u64> {
        let save_id = self.mode_store.toggle(chat_id, source)?;
        let enabled = self.mode_store.is_on(Some(chat_id));
        self.runtime.set_chat_design_mode(chat_id, enabled);
        Some(save_id)
    }

    /// Explicitly sets design mode on `chat_id` to `enabled` from `source`.
    pub fn set_design_mode(&mut self, chat_id: &str, enabled: bool, source: DesignModeSource) -> Option<u64> {
        let save_id = self.mode_store.set(chat_id, enabled, source)?;
        self.runtime.set_chat_design_mode(chat_id, enabled);
        Some(save_id)
    }

    /// Whether design mode is currently active for `chat_id`.
    pub fn is_design_mode_on(&self, chat_id: &str) -> bool {
        self.mode_store.is_on(Some(chat_id))
    }

    /// Drains all pending [`DesignUiEvent`] messages produced by [`DesktopDesignCanvasIpc`] and
    /// runtime notifications, delivering them into [`DesignCanvasShell`] and [`DesignAppChipState`].
    pub fn drain_events(&mut self, tx: Option<&mut Tx>) -> Vec<DesignPaneHostEffect> {
        self.poll_events(tx).1
    }

    /// Drains all pending [`DesignUiEvent`] messages and reports `(any_event_received, host_effects)`
    /// so `App::poll` knows to redraw whenever an async canvas reply or broadcast arrives.
    pub fn poll_events(&mut self, mut tx: Option<&mut Tx>) -> (bool, Vec<DesignPaneHostEffect>) {
        self.ipc.borrow().pump_runtime_notifications();
        let mut received_any = false;
        let mut effects = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            received_any = true;
            match ev {
                DesignUiEvent::GetReply { req_id, result } => {
                    self.shell.sync.deliver_get_reply(req_id, result);
                    self.shell.sync_effects();
                }
                DesignUiEvent::SaveReply { req_id, reply } => {
                    self.shell.deliver_save_reply(req_id, reply);
                    // Check if any pending comment save flushes settled.
                    let ready_ids: Vec<u64> = self
                        .pending_comment_saves
                        .iter()
                        .filter_map(|(save_id, (_, flush_id))| {
                            self.shell.sync.flush_result(*flush_id).map(|_| *save_id)
                        })
                        .collect();
                    for save_id in ready_ids {
                        if let Some((undo, flush_id)) = self.pending_comment_saves.remove(&save_id) {
                            let saved = self.shell.sync.flush_result(flush_id) == Some(true);
                            let token = self.settle_marked_comments(undo, saved);
                            effects.push(DesignPaneHostEffect::CommentSaveSettled { save_id, token });
                        }
                    }
                }
                DesignUiEvent::GrantReply { generation, reply } => {
                    self.shell.deliver_grant_reply(generation, reply);
                }
                DesignUiEvent::CaptureReply { req_id, data_url } => {
                    self.shell.deliver_capture_reply(req_id, data_url);
                }
                DesignUiEvent::TrashReply { req_id, reply } => {
                    self.shell.deliver_trash_reply(req_id, reply, tx.as_deref_mut());
                }
                DesignUiEvent::AdoptReply { req_id, reply } => {
                    self.shell.deliver_adopt_result(req_id, reply, tx.as_deref_mut());
                }
                DesignUiEvent::AddAppViewReply { req_id, reply } => {
                    self.shell.deliver_add_app_view_reply(req_id, reply);
                }
                DesignUiEvent::PageVariantReply { req_id, reply } => {
                    self.shell.deliver_page_variant_reply(req_id, reply);
                }
                DesignUiEvent::AppFrameMountResult { req_id, result } => {
                    self.shell.deliver_app_frame_mount_result(req_id, result);
                }
                DesignUiEvent::PickFileReply { req_id, reply } => {
                    self.shell.deliver_pick_file_reply(req_id, reply);
                }
                DesignUiEvent::PlaceStylesReply { req_id, reply } => {
                    self.shell.deliver_place_styles_reply(req_id, reply);
                }
                DesignUiEvent::AppRoutesReply { req_id, reply } => {
                    self.shell.deliver_app_routes_reply(req_id, reply);
                }
                DesignUiEvent::ComponentCardsReply { req_id, reply } => {
                    self.shell.deliver_component_cards_reply(req_id, reply);
                }
                DesignUiEvent::PlaceComponentCardsReply { req_id, reply } => {
                    self.shell.deliver_place_component_cards_reply(req_id, reply);
                }
                DesignUiEvent::CrashLogLines { req_id, lines } => {
                    self.shell.deliver_crash_log_lines(req_id, lines);
                }
                DesignUiEvent::PlaceAppRouteReply { req_id, reply } => {
                    self.shell.deliver_place_app_route_reply(req_id, reply);
                }
                DesignUiEvent::FocusRequested(req) => {
                    let shown = req.chat_id == self.shell.chat_id && self.shell.mounted;
                    let request = CanvasFocusRequest {
                        ids: req.frame_ids,
                        page_id: Some(req.page_id),
                        focus_id: req.focus_id,
                        own: req.own == Some(true),
                        select: false,
                        keep_focus: false,
                        at: if shown { self.shell.sync.now_ms } else { self.now_ms },
                    };
                    if shown {
                        self.shell.focus_store.forget(&req.chat_id);
                        self.shell.receive_focus(request);
                    } else {
                        // Kept until that chat's canvas opens (`useCanvasFocusRequests`).
                        self.shell.focus_store.record(req.chat_id, request);
                    }
                }
                DesignUiEvent::BakeTweaksReply { req_id, reply } => {
                    self.shell.deliver_bake_tweaks_reply(req_id, reply);
                }
                DesignUiEvent::UndoBakeTweaksReply { req_id, reply } => {
                    self.shell.deliver_undo_bake_tweaks_reply(req_id, reply);
                }
                DesignUiEvent::ElementSourceReply { req_id, resolved } => {
                    self.shell.deliver_inspect_element_source(req_id, resolved);
                }
                DesignUiEvent::AppFrameMountReply { req_id, reply } => {
                    self.shell.deliver_app_frame_mount(req_id, reply);
                }
                DesignUiEvent::AdoptPlanReply { req_id, reply } => {
                    self.shell.deliver_adopt_plan_reply(req_id, Some(reply));
                }
                DesignUiEvent::InspectDesignSystemReply { req_id, payload } => {
                    self.shell.deliver_inspect_design_system(req_id, payload);
                }
                DesignUiEvent::KeptViewReply { req_id, kept } => {
                    self.shell.deliver_kept_view_reply(req_id, kept);
                }
                DesignUiEvent::CopyImageReply { req_id, reply } => {
                    self.shell.deliver_copy_image_reply(req_id, reply);
                }
                DesignUiEvent::PlaceComponentsReply { req_id, reply } => {
                    self.shell.deliver_place_components_reply(req_id, reply);
                }
                DesignUiEvent::ImageReply { req_id, picture } => self.shell.deliver_image_reply(req_id, picture),
                DesignUiEvent::SourceReply { req_id, reply } => {
                    self.shell.deliver_frame_source_reply(req_id, reply);
                }
                DesignUiEvent::TextEditReply { req_id, reply } => {
                    self.shell.deliver_text_edit_reply(req_id, reply);
                }
                DesignUiEvent::StylesWatchReply { seq, answer } => {
                    self.shell.deliver_styles_watch_reply(seq, answer);
                }
                DesignUiEvent::ConnectSettled { attempt, result } => {
                    effects.push(DesignPaneHostEffect::ConnectSettled { attempt, result: Box::new(result) });
                }
                DesignUiEvent::ExportFinished { frame_id, format, ok, canceled, error } => {
                    if !canceled {
                        let error = (!ok).then(|| error.unwrap_or_default());
                        self.shell.finish_download(&frame_id, format, error.as_deref());
                    }
                }
                DesignUiEvent::AppActionSettled { app_root, result } => {
                    self.app_chip.settle_action(&app_root, result);
                }
                DesignUiEvent::AppFixLogsReady { app_root, logs } => {
                    self.app_chip.fix_with_aiden(&app_root, |_| logs.clone());
                }
                DesignUiEvent::BoardActionSettled { app_root, prev_phase, result } => {
                    self.app_chip.settle_board_action(&app_root, prev_phase, result);
                }
                DesignUiEvent::ScaffoldFinished { result } => {
                    self.app_chip.finish_scaffold(result);
                }
                DesignUiEvent::RunningAppsScanned { scan, .. } => {
                    self.app_chip.connect_sheet.finish_scan(self.pending_connect_scan_id, scan);
                }
                DesignUiEvent::LogsRead { result, .. } => {
                    self.logs_poll_in_flight = false;
                    let now_ms = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) as f64;
                    match result {
                        Ok(logs) => {
                            let _ = self.logs_drawer.apply_read(logs, now_ms);
                        }
                        Err(_) => {
                            self.logs_drawer.apply_read_error(now_ms);
                        }
                    }
                }
                DesignUiEvent::AppConsentRequested(payload) => {
                    // A new card holds its first focus on Not now, unless the person is in another card.
                    if self.app_consent_store.receive_json(&payload)
                        && let Some(request) =
                            self.app_consent_store.waiting_for(Some(&self.shell.chat_id)).into_iter().next_back()
                        && payload.get("requestId").and_then(serde_json::Value::as_str) == Some(request.request_id())
                        && let Some(tx) = tx.as_deref_mut()
                        && !self.app_consent_store.focus_inside_any_card(tx.focused())
                    {
                        tx.focus(consent_not_now_key(request.request_id()), true);
                    }
                }
                DesignUiEvent::AppConsentClosed(req_id) => {
                    self.app_consent_store.receive_closed(&req_id);
                }
                DesignUiEvent::ModeConsentRequested { request_id, chat_id, reason } => {
                    self.mode_consent_store.receive_request(DesignModeConsentRequest { request_id, chat_id, reason });
                }
                DesignUiEvent::ModeConsentClosed(req_id) => {
                    self.mode_consent_store.receive_closed(&req_id);
                }
                DesignUiEvent::ModeConsentAnswerSettled { request_id, result } => {
                    self.mode_consent_store.finish_answer(&request_id, result, &mut self.mode_store);
                }
                // `onDesignCanvasSnapshot`: a picture of the canvas, or none when it is not on screen.
                DesignUiEvent::SnapshotRequested { request_id, chat_id } => {
                    if self.shows_canvas_of(&chat_id) {
                        let (epoch, size) = (self.shell.visible_epoch, self.shell.view_size);
                        self.ipc.borrow().capture_snapshot(request_id, chat_id, epoch, size);
                    } else {
                        self.runtime.answer_snapshot(&request_id, None);
                    }
                }
                DesignUiEvent::SnapshotCaptured { request_id, chat_id, epoch, data_url } => {
                    let same = self.shows_canvas_of(&chat_id) && self.shell.visible_epoch == epoch;
                    self.runtime.answer_snapshot(&request_id, data_url.filter(|_| same).as_deref());
                }
                DesignUiEvent::HostRequest(req) => {
                    effects.push(DesignPaneHostEffect::HostRequest(req));
                }
                DesignUiEvent::CanvasUpdated(updated) => {
                    self.shell.emit_updated(updated);
                }
                DesignUiEvent::FilesChanged { chat_id, paths } => {
                    self.shell.on_files_changed(&chat_id, &paths, None);
                }
                DesignUiEvent::DesignSystemChanged { workspace_id, app_root, watch_failed } => {
                    if watch_failed {
                        self.shell.on_design_system_watch_failed(&workspace_id, &app_root);
                    }
                    self.shell.on_design_system_changed(&workspace_id, &app_root);
                }
                DesignUiEvent::AppsSnapshot(wire) => {
                    let core_snap = CoreAppsSnapshot {
                        workspace_id: wire.workspace_id.clone(),
                        target: wire.target,
                        apps: wire.apps.clone(),
                        candidates: wire.candidates.clone(),
                        chosen: wire.chosen.clone(),
                    };
                    self.app_problem_toasts.on_status(&core_snap);
                    effects.push(DesignPaneHostEffect::AppsSnapshotUpdated {
                        workspace_id: wire.workspace_id.clone(),
                        apps: wire.apps.clone(),
                    });
                    let ui_snap = DesignAppsUiSnapshot::from(wire);
                    let chat_id = self.shell.chat_id.clone();
                    let _ = self.apps_cache.on_broadcast(ui_snap.clone(), &chat_id);
                    if self.app_chip.chat_id == chat_id {
                        self.app_chip.apply_snapshot(ui_snap);
                    }
                    self.shell.toolbar.snapshot = Some(self.shell.apps_snapshot());
                }
                DesignUiEvent::BoardSnapshot(board_snap) => {
                    let chat_id = self.shell.chat_id.clone();
                    self.board_cache.on_broadcast(board_snap.clone());
                    for board in &board_snap.boards {
                        self.shell.deliver_board_snapshot(&board.app_root, Some(board_snap.clone()));
                    }
                    if self.app_chip.chat_id == chat_id {
                        self.app_chip.apply_board_snapshot(board_snap);
                    }
                }
                DesignUiEvent::AppSaved(saved) => self.shell.on_app_saved(saved),
                DesignUiEvent::AppSaveWatchOff(off) => self.shell.on_app_save_watch_off(off),
                DesignUiEvent::ComponentSnapshotReply { ticket, result } => {
                    self.shell.deliver_component_snapshot(ticket, result);
                }
                DesignUiEvent::PageFileOutcome(outcome) => {
                    self.shell.on_page_file_result(&outcome);
                }
                DesignUiEvent::SetDesignModeRequested { chat_id, enabled } => {
                    effects.push(DesignPaneHostEffect::SetDesignModeRequested { chat_id, enabled });
                }
                DesignUiEvent::ChatFindRequested { command } => {
                    effects.push(DesignPaneHostEffect::ChatFindRequested { command });
                }
                DesignUiEvent::DownloadBackupRequested { json } => {
                    effects.push(DesignPaneHostEffect::DownloadBackupRequested { json });
                }
                DesignUiEvent::CopyClipboardRequested { text } => {
                    effects.push(DesignPaneHostEffect::CopyClipboardRequested { text });
                }
                DesignUiEvent::OpenUrlRequested { url } => {
                    effects.push(DesignPaneHostEffect::OpenUrlRequested { url });
                }
            }
        }
        if !self.logs_poll_in_flight
            && let Some(target) = self.logs_drawer.shown.clone()
        {
            let now_ms = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) as f64;
            // A drawer behind the stacked Chat pane reads nothing.
            let pane_state = DesignPaneState {
                stacked: self.stacked_seen.get(),
                pane: match self.stacked_pane(&self.shell.chat_id) {
                    LayoutDesignPane::Chat => DesignPane::Chat,
                    LayoutDesignPane::Canvas => DesignPane::Canvas,
                },
            };
            if self.logs_drawer.poll_due(pane_state, false, now_ms) {
                let query = self.logs_drawer.next_query();
                let ws_id = self.shell.workspace_id.clone();
                if !ws_id.is_empty() {
                    self.logs_poll_in_flight = true;
                    self.ipc.borrow().read_logs_async(
                        &ws_id,
                        &target.app_root,
                        target.kind,
                        query.after,
                        query.run,
                        aiden_feature_design_mode::app_chrome::app_logs::DESIGN_APP_LOGS_KEEP,
                    );
                }
            }
        }
        // These stores keep their own toasts; the window's toaster is the one the person sees.
        for stack in [
            &mut self.app_problem_toasts.toasts,
            &mut self.app_chip.toasts,
            &mut self.app_consent_store.toasts,
            &mut self.mode_store.toasts,
        ] {
            let said = std::mem::take(stack);
            effects.extend(said.ids().into_iter().rev().filter_map(|id| said.spec(id)).map(|spec| {
                DesignPaneHostEffect::Toast {
                    kind: spec.kind,
                    title: spec.title.clone(),
                    description: spec.description.clone(),
                }
            }));
        }
        self.refresh_view_state();
        (received_any, effects)
    }

    fn refresh_view_state(&mut self) {
        let doc = self.shell.shown_doc();
        let page_id = self.shell.view.page_id(doc.as_ref()).to_owned();
        if page_id.is_empty() {
            self.view_state = None;
            self.runtime.set_open_view_state(None);
            self.app_chip.page_id = None;
            return;
        }
        let mut selection: Vec<String> = self.shell.selection.iter().cloned().collect();
        selection.sort();
        let view_state = DesignViewState {
            selection,
            page_id: Some(page_id.clone()),
            view_size: Some(aiden_design_core::view::DesignViewSize {
                w: self.shell.view_size.0,
                h: self.shell.view_size.1,
            }),
        };
        self.app_chip.page_id = Some(page_id);
        self.mode_store.note_design_canvas_view(&self.shell.chat_id, Some(view_state.clone()));
        self.runtime.set_open_view_state(Some((self.shell.chat_id.clone(), view_state.clone())));
        self.view_state = Some(view_state);
    }

    /// Renders the real Design Canvas view directly on `DesktopDesignPane`, passing host-provided
    /// `&Pal`, `&Type`, and `&Motion` tokens (never `AppearanceConfig::default()`).
    pub fn view(&self, pal: &Pal, ty: &Type, motion: &Motion) -> El {
        design_canvas_view_with(self, pal, ty, motion)
    }

    /// Renders the real Design Canvas view embedded inside any Rune host state `S` implementing
    /// [`HasDesignCanvasShell`] (e.g. `App`), using host-provided `&Pal`, `&Type`, and `&Motion`.
    pub fn view_with<S: HasDesignCanvasShell>(host: &S, pal: &Pal, ty: &Type, motion: &Motion) -> El {
        design_canvas_view_with(host, pal, ty, motion)
    }

    /// Renders the chat top-bar Design controls: the Design mode toggle button (`⇧⌘L`) and,
    /// when design mode is active and live apps are enabled, the live [`DesignAppStatusChip`].
    #[allow(clippy::too_many_arguments, reason = "explicit host top-bar view composition props")]
    pub fn top_bar_controls<S: 'static>(
        &self,
        bar_chat_id: Option<&str>,
        viewport: (f32, f32),
        platform: KeyboardPlatform,
        override_binding: Option<&str>,
        on_toggle: DesignModeToggleHandler<S>,
        chip_handlers: Option<ChipViewHandlers<S>>,
        pal: &Pal,
        ty: &Type,
        motion: &Motion,
    ) -> Option<El> {
        let controls = self.mode_store.controls(bar_chat_id);
        let toggle =
            design_mode_toggle_view(bar_chat_id, controls.as_ref(), platform, override_binding, on_toggle, pal, ty);
        let chip = if self.mode_store.is_on(bar_chat_id)
            && bar_chat_id.is_some_and(|cid| cid == self.app_chip.chat_id)
            && let Some(handlers) = chip_handlers
        {
            design_app_chip_view(&self.app_chip, viewport, handlers, motion, pal, ty)
        } else {
            None
        };
        match (chip, toggle) {
            (None, None) => None,
            (Some(c), None) => Some(c),
            (None, Some(t)) => Some(t),
            (Some(c), Some(t)) => Some(row().key("design-top-bar-controls").items_center().gap(6.0).child(c).child(t)),
        }
    }

    /// Handles window-level Design Mode shortcuts (`⌘F` / `Ctrl+F` when canvas/find owns focus,
    /// and `⇧⌘L` / `Ctrl+Shift+L` to toggle Design Mode on the open chat).
    pub fn handle_global_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if handle_design_canvas_global_key(self, ev, tx) {
            return true;
        }
        let kev = canvas_key_from_rune(ev);
        let is_mac = self.shell.is_mac;
        let cmd_mod = if is_mac { kev.meta_key && !kev.ctrl_key } else { kev.ctrl_key && !kev.meta_key };
        if cmd_mod && kev.shift_key && !kev.alt_key && kev.code == "KeyL" {
            let chat_id = self.shell.chat_id.clone();
            if !chat_id.is_empty() && self.toggle_design_mode(&chat_id, DesignModeSource::Shortcut).is_some() {
                return true;
            }
        }
        false
    }

    /// Returns the queued design comment tray for `chat_id` formatted as an
    /// [`aiden_feature_composer::DesignCommentTray`], or `None` when empty or another chat is open.
    pub fn queued_comment_tray(&self, chat_id: &str) -> Option<DesignCommentTray> {
        if self.shell.chat_id != chat_id {
            return None;
        }
        let doc = self.shell.shown_doc()?;
        let queued = queued_comments(&doc, chat_id);
        if queued.is_empty() {
            return None;
        }
        let tray = self.shell.comment_tray()?;
        let comments: Vec<DesignTrayComment> =
            tray.comments.into_iter().map(|c| DesignTrayComment { id: c.id, label: c.label, note: c.note }).collect();
        let crops = queued
            .iter()
            .filter_map(|comment| {
                let picture = self.shell.comments.crops.get(&comment.id)?;
                Some((comment.id.clone(), DesignCrop::from_data_url(picture)?))
            })
            .collect();
        let doc_for_block = doc;
        let chat_owned = chat_id.to_owned();
        let block_fn = DesignCommentBlockFn(Rc::new(move |pictures: &BTreeMap<String, String>| {
            let current = queued_comments(&doc_for_block, &chat_owned);
            let pic_map: std::collections::HashMap<String, String> =
                pictures.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            design_comments_block(&doc_for_block, &current, &pic_map)
        }));
        Some(DesignCommentTray { chat_id: chat_id.to_owned(), comments, crops, block_fn })
    }

    /// Marks queued comments as sent on `chat_id`'s canvas for composer submit, bridging cleanly
    /// into [`aiden_feature_composer::MarkDesignCommentsResult`].
    pub fn mark_comments_sent(&mut self, chat_id: &str, ids: &[String], save_id: u64) -> MarkDesignCommentsResult {
        if self.shell.chat_id != chat_id || ids.is_empty() {
            return MarkDesignCommentsResult::Ready(None);
        }
        let (undo, flush_id) = self.shell.begin_tray_comments_sent(ids);
        match self.shell.sync.flush_result(flush_id) {
            Some(saved) => MarkDesignCommentsResult::Ready(self.settle_marked_comments(undo, saved)),
            // `drain_events` settles it with `CommentSaveSettled` once the canvas is saved.
            None => {
                self.pending_comment_saves.insert(save_id, (undo, flush_id));
                MarkDesignCommentsResult::Pending
            }
        }
    }

    /// The canvas save of marked comments settled: keeps the marks for the send, or takes them back.
    fn settle_marked_comments(&mut self, undo: CommentSendUndoToken, saved: bool) -> Option<DesignCommentSendToken> {
        let undo = self.shell.settle_tray_comments_sent(undo, saved)?;
        let id = self.next_comment_token_id;
        self.next_comment_token_id = self.next_comment_token_id.saturating_add(1);
        self.comment_tokens.insert(id, undo);
        Some(DesignCommentSendToken(id))
    }

    /// Finalizes or rolls back a previously marked-sent comment batch once the chat send settles.
    pub fn finish_comment_send(&mut self, token: DesignCommentSendToken, accepted: bool) -> bool {
        let Some(undo) = self.comment_tokens.remove(&token.0) else {
            return accepted;
        };
        if accepted { true } else { self.shell.undo_tray_comments_sent(&undo) }
    }

    /// Helper forwarding a settled asynchronous comment save directly into
    /// [`aiden_feature_composer::settle_design_comment_save_by_id`].
    pub fn settle_composer_comment_save<H: ComposerHost>(
        host: &mut H,
        save_id: u64,
        token: Option<DesignCommentSendToken>,
        tx: &mut Tx,
    ) {
        settle_design_comment_save_by_id(host, save_id, token, tx);
    }

    /// Takes a comment out of the next message; it stays on the canvas.
    pub fn remove_comment(&mut self, id: &str) {
        self.shell.keep_comment_back(id);
        self.shell.sync_effects();
    }

    /// Returns live queued design element chips (all 11 [`aiden_design_core::element_chips::DesignChip`]
    /// kinds) for `chat_id` from the shared [`ElementChipStore`].
    pub fn composer_chips(&self, chat_id: &str) -> PeekedDesignChips {
        self.element_chips
            .peek(chat_id)
            .unwrap_or_else(|| PeekedDesignChips { chips: Vec::new(), crops: std::collections::HashMap::new() })
    }
}

impl HasDesignCanvasShell for DesktopDesignPane {
    fn shell(&self) -> &DesignCanvasShell {
        &self.shell
    }

    fn shell_mut(&mut self) -> &mut DesignCanvasShell {
        &mut self.shell
    }
}

fn build_shell(
    workspace_id: &str,
    chat_id: &str,
    design_live: bool,
    ipc: Rc<RefCell<DesktopDesignCanvasIpc>>,
    storage: BTreeMap<String, String>,
    shared_chips: ElementChipStore,
) -> DesignCanvasShell {
    let ipc_dyn: Rc<RefCell<dyn DesignCanvasIpc>> = ipc;
    let mut shell = DesignCanvasShell::new(workspace_id, chat_id, design_live, ipc_dyn, storage);
    let initial_doc = shell.shown_doc().unwrap_or_else(empty_design_canvas);
    let initial_page = shell.view.page_id(Some(&initial_doc)).to_owned();
    shell.stores.chips = shared_chips.clone();
    shell.element_chips_ui = DesignElementChipsState::with_store(chat_id, shared_chips.clone());
    shell.inspect = DesignInspectState::with_shared_stores(
        chat_id,
        workspace_id,
        initial_doc.clone(),
        shared_chips,
        Rc::clone(&shell.stores.probes),
        Rc::new(RefCell::new(FrameTokenCache::new())),
    );
    shell.kept_measures = KeptMeasuresState::with_probes(initial_doc, initial_page, Rc::clone(&shell.stores.probes));
    shell
}
