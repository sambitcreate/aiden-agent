//! Desktop Environment browser controller: owns `DesktopBrowser` UI state, implements
//! `aiden_feature_browser::BrowserHost` for `App`, synchronizes per-chat browser visibility,
//! manages delayed command-snapshot fencing (`accept_browser_state` + navigation intent seq),
//! and integrates browser page tabs into the shared Environment tool tab strip.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use aiden_browser::engine::{BrowserHistoryStep, EngineFindState, UserAction};
use aiden_browser::link_routing::BrowserLinkOpening;
use aiden_browser::types::{BrowserAgentAccess, BrowserCommandResult, BrowserState, BrowserTab, chat_browser_state};
use aiden_browser::ui_state::accept_browser_state;
use aiden_feature_browser::{
    BROWSER_ADDRESS_KEY, BrowserHost, BrowserPanelCommand, BrowserPanelVariant, BrowserUiState,
};
use rune::native_surface::{ByteFrame, ColorInfo, Format};
use rune::{NativeSurface, TextEdit, Tx};

use crate::app::App;
use crate::environment_ui::EnvironmentTab;

/// Element key for the Environment launcher's `"Open a URL"` textbox.
pub const LAUNCHER_URL_KEY: &str = "environment-launcher-url";
/// Element key for the `"Open tabs"` button in the Environment tab strip.
pub const OPEN_TABS_BTN_KEY: &str = "environment-open-tabs-btn";
/// Element key for the `"Open tabs"` menu overlay.
pub const OPEN_TABS_MENU_KEY: &str = "environment-open-tabs-menu";

/// Snapshot of an async `create` or `select` command waiting to settle on the strip.
#[derive(Debug, Clone)]
pub struct PendingBrowserNav {
    /// Whether this was a `create` (true) or `select` (false).
    pub creating: bool,
    /// Navigation intent sequence captured when the command started.
    pub intent_seq: u64,
    /// Target tab id created or selected.
    pub tab_id: String,
    /// Command result snapshot captured before later events arrived.
    pub result: BrowserCommandResult,
}

/// All desktop browser UI + strip state held on [`App`].
#[derive(Debug, Clone, Default)]
pub struct DesktopBrowser {
    /// `BrowserPanel` / `BrowserSettings` UI state.
    pub ui: BrowserUiState,
    /// Launcher `"Open a URL"` textbox state.
    pub launcher_url: TextEdit,
    /// Launcher error alert (`"Could not open this address. Try again."`).
    pub launcher_error: Option<String>,
    /// Last accepted workspace browser state (fenced by `accept_browser_state`).
    pub strip_state: Option<BrowserState>,
    /// Last [`aiden_browser::engine::BrowserService::state_epoch`] this window read.
    pub state_epoch: u64,
    /// Monotonic counter incremented on every user tool-navigation intent (switching to Files,
    /// Context, NewTab, etc.), NEVER incremented on metadata updates like `mute`.
    pub nav_intent_seq: u64,
    /// Last chat id synced to Environment browser presentation.
    pub synced_chat_id: Option<String>,
    /// The open Bot's browser while its panel shows it (`crate::bots::browser_panel`).
    pub bot_panel: Option<crate::bots::side_panel::browser::BotBrowserPanel>,
    /// NOTE O-browser13: the last presentation intent this window recorded
    /// (`nextBrowserPresentationIntent()` / `presentationIntentRef`).
    pub presentation_intent: i64,
    /// Per-tab Rune NativeSurface + last pushed CEF frame id.
    pub surfaces: HashMap<String, (NativeSurface, u64)>,
    /// Last surface `(width, height, scale)` forwarded to the engine per tab.
    pub last_sizes: HashMap<String, (f32, f32, f32)>,
    /// Local servers printed by workspace terminals (`observeTerminalOutput`).
    pub servers: crate::browser_servers::BrowserServerDiscovery,
    /// NOTE O-browser5a: Element Grab's live session (`crate::browser_grab`).
    pub grab: crate::browser_grab::GrabState,
    /// NOTE O-browser6: the transcript's browser recording cards (`crate::browser_recording_ui`).
    pub recordings: crate::browser_recording_ui::RecordingCards,
    /// NOTE O-browser13: the tab strip's favicon loads (`crate::browser_favicons`).
    pub favicons: crate::browser_favicons::Favicons,
    /// NOTE O-browser14: settled results of the person's queued navigate commands, folded in by
    /// [`App::browser_live_tick`] (the renderer's `await browserApi.command(...)`).
    pub navigations: PendingNavigations,
    /// The composer an annotation is delivered to (`browserAnnotationDelivery`).
    pub composers: aiden_browser::composer_delivery::ComposerDeliveryRegistry,
}

/// NOTE O-browser14: results of navigate commands that finished off the UI thread.
pub type PendingNavigations = Arc<std::sync::Mutex<Vec<Result<BrowserCommandResult, String>>>>;

/// Stable element key for a browser tab in the shared `"Environment views"` strip.
pub fn strip_browser_tab_key(tab_id: &str) -> String {
    format!("env-browser-tab-{tab_id}")
}

/// `BrowserPanel`'s `BrowserSettings` dialog, mounted at window level like Radix's portal and
/// only while the panel itself is on screen (the Browser tool tab of an open chat/home surface).
pub fn browser_settings_overlay(s: &App) -> Option<rune::El> {
    let on_chat_surface =
        matches!(s.route(), aiden_shell_core::route::Route::Home | aiden_shell_core::route::Route::Chat { .. });
    if !on_chat_surface || !s.environment_ui.tools_open || s.environment_ui.active_tab != EnvironmentTab::Browser {
        return None;
    }
    aiden_feature_browser::browser_settings_overlay(s, s.viewport())
}

impl App {
    /// Active workspace id for browser commands.
    pub fn active_browser_workspace_id(&self) -> String {
        if let Some(bot) = self.bot_browser_workspace() {
            return bot.to_owned();
        }
        self.composer_snap.active_workspace_id.clone().unwrap_or_else(|| "default".to_owned())
    }

    /// Active chat id for chat-scoped browser presentation (`None` on Home/draft).
    pub fn active_browser_chat_id(&self) -> Option<String> {
        if self.bot_browser_workspace().is_some() {
            return None;
        }
        self.open_chat_id().map(str::to_owned)
    }

    /// Accept a workspace browser snapshot with revision/workspace fencing (`acceptBrowserState`).
    pub fn accept_browser_snapshot(&mut self, next: BrowserState) {
        let ws = self.active_browser_workspace_id();
        self.browser.strip_state = accept_browser_state(self.browser.strip_state.as_ref(), next, &ws);
        let active = self.visible_browser_active_tab();
        self.browser.ui.sync_viewport_fields(active.as_ref());
        self.browser.ui.sync_floating_source(active.as_ref());
        self.browser.ui.sync_menu(active.as_ref().map(|tab| tab.id.as_str()));
        let active_url = active.map(|t| t.url);
        self.browser.ui.sync_from_tab_url(active_url.as_deref());
    }

    /// Current chat-filtered browser state for the Environment panel & shared strip.
    pub fn visible_browser_state(&self) -> BrowserState {
        let ws = self.active_browser_workspace_id();
        let raw = self
            .browser
            .strip_state
            .as_ref()
            .filter(|s| s.workspace_id == ws)
            .cloned()
            .unwrap_or_else(|| self.services.browser.get_state(&ws));
        let chat_id = self.active_browser_chat_id();
        chat_browser_state(&raw, chat_id.as_deref())
    }

    /// Active browser tab visible in the current chat, if any.
    pub fn visible_browser_active_tab(&self) -> Option<BrowserTab> {
        let vis = self.visible_browser_state();
        let active_id = vis.active_tab_id.as_deref()?;
        vis.tabs.into_iter().find(|t| t.id == active_id)
    }

    /// Hide all native browser pages for the active workspace (called when switching away from Browser).
    pub fn browser_hide_native_pages(&mut self) {
        // NOTE O-browser14: a floating page lives in `BrowserFloatingFrame` over the chat, not in
        // the Environment: its panel stays mounted (`surfaceActive`), so closing the Environment
        // or switching its view leaves the page shown (browser.spec "Close environment panel"
        // keeps the floating tab visible).
        if self.visible_browser_active_tab().is_some_and(|tab| tab.floating) {
            return;
        }
        let ws = self.active_browser_workspace_id();
        // NOTE O-browser12: React's `!surfaceActive` effect: hiding the page turns the
        // annotation picker and Element Grab off (`annotate`/`grab` enabled:false); tabs stay.
        if let Some(picking) = self.browser.ui.annotation_picking.take() {
            drop(aiden_browser::annotation_pick::cancel_annotation_picker(
                self.services.browser.engine().as_ref(),
                &picking,
            ));
        }
        crate::browser_grab::stop(self, crate::browser_grab::GrabEndReason::Cancelled);
        let state = self.services.browser.hide_all(&ws);
        self.accept_browser_snapshot(state);
    }

    /// Bump navigation intent sequence when the user explicitly navigates to another Environment tool.
    pub fn bump_browser_nav_intent(&mut self) {
        self.browser.nav_intent_seq += 1;
    }

    /// NOTE O-browser14: the person's `navigate` command (`browserApi.command({ action:
    /// "navigate" })` with `source: "user"`): queued on the tab like TS `tab.queue.run`, so a
    /// physical click on the page while the load is pending (human input) leaves the navigation
    /// alone. The command starts its load now, on this thread, as `loadURL` does; the
    /// wait for the page runs on the desktop runtime and its result folds in on a later tick.
    fn browser_navigate_command(&mut self, tab_id: String, url: String) {
        let ws = self.active_browser_workspace_id();
        let service = Arc::clone(&self.services.browser);
        let results = Arc::clone(&self.browser.navigations);
        let command = async move {
            let result =
                service.navigate_command(&ws, &tab_id, &url, aiden_browser::engine::NavigateOptions::user()).await;
            results.lock().unwrap_or_else(|e| e.into_inner()).push(result);
        };
        let Some(handle) = tokio::runtime::Handle::try_current().ok().or_else(|| self.scheduled.runtime_handle.clone())
        else {
            self.browser.ui.error = Some("Browser action failed.".to_owned());
            return;
        };
        let _entered = handle.enter();
        let mut command = Box::pin(command);
        // Run the synchronous start of the command (queue entry, URL check, `loadURL`) before this
        // input handler returns; `spawn` polls it again with a real waker.
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        if command.as_mut().poll(&mut cx).is_pending() {
            drop(handle.spawn(command));
        }
    }

    /// NOTE O-browser14: the person's `viewport` command; a fill measurement that fails rejects it
    /// (`run(command)` shows the error), the requested viewport kept.
    fn browser_viewport_command(&mut self, tab_id: &str, viewport: aiden_browser::types::BrowserViewport) {
        let ws = self.active_browser_workspace_id();
        match self.services.browser.try_set_viewport(&ws, tab_id, viewport) {
            Ok(state) => self.accept_browser_snapshot(state),
            Err(error) => {
                self.browser.ui.error = Some(error);
                self.accept_browser_snapshot(self.services.browser.get_state(&ws));
            }
        }
    }

    /// Fold in the person's settled navigate commands (`run(command)` in browser-panel.tsx).
    fn fold_browser_navigations(&mut self) -> bool {
        let settled = std::mem::take(&mut *self.browser.navigations.lock().unwrap_or_else(|e| e.into_inner()));
        let changed = !settled.is_empty();
        for result in settled {
            match result {
                Ok(res) => {
                    self.browser.ui.error = None;
                    self.accept_browser_snapshot(res.state);
                }
                Err(err) => self.browser.ui.error = Some(err),
            }
        }
        changed
    }

    /// One poll tick of the live browser: fold the engine's `tab_update` events into the tabs
    /// (title, URL, loading, history), pull new frames, and keep polling at ~30 fps while the
    /// sidecar runs with a tab open, since its frames arrive on a reader thread that cannot wake
    /// the UI. Never starts the engine.
    pub fn browser_live_tick(&mut self, tx: &mut Tx) -> bool {
        // NOTE O-browser6: a page's `window.open` / `target=_blank` (`setWindowOpenHandler`): a new
        // shown tab owned per `resolveBrowserPopupPresentation`, or the system browser.
        self.services.browser.follow_popup_windows();
        for outcome in self.services.browser.open_engine_popups() {
            if let aiden_browser::engine::BrowserPopupOutcome::External(url) = outcome {
                drop(crate::links::open_external(self, &url));
            }
        }
        // NOTE O-browser6-engine: `browserApi.onEvent` "show" (environment-panel.tsx): an agent's
        // page for this chat and workspace brings the Environment browser forward.
        let shows = self.services.browser.take_show_events();
        if !shows.is_empty() {
            let ws = self.active_browser_workspace_id();
            let chat = self.active_browser_chat_id();
            let mut revealed = false;
            for event in shows {
                // A Bot's browser is its panel's, in no chat's Environment.
                if crate::bots::side_panel::browser_tab_shown(self, &event.workspace_id, &event.tab_id) {
                    continue;
                }
                match event.presentation_chat_id {
                    Some(other) if Some(&other) != chat.as_ref() => {
                        self.reveal_browser_in_background(&event.workspace_id, &other);
                    }
                    _ => revealed |= event.workspace_id == ws,
                }
            }
            if revealed {
                self.accept_browser_snapshot(self.services.browser.get_state(&ws));
                self.reveal_browser_surface(tx);
            }
        }
        self.follow_bot_browser();
        self.sweep_browser_tabs(tx);
        let ws = self.active_browser_workspace_id();
        self.services.browser.fold_background_pages(&ws);
        // NOTE O-browser8: a crashed page restores itself (`render-process-gone` recovery timer), a
        // Bot's too while no browser is on screen.
        let recovered = self.services.browser.run_crash_recovery(&ws);
        if self.services.browser.crash_recovery_pending() {
            tx.wake_after(std::time::Duration::from_millis(300));
        }
        if self.browser.strip_state.is_none() {
            return false;
        }
        let mut changed = false;
        if let Some(state) = recovered {
            self.accept_browser_snapshot(state);
            changed = true;
        }
        // `browser:event { type: "state" }` from `emitAll()`: profiles, defaults or access changed.
        let epoch = self.services.browser.state_epoch();
        if epoch != self.browser.state_epoch {
            self.browser.state_epoch = epoch;
            self.accept_browser_snapshot(self.services.browser.get_state(&ws));
            changed = true;
        }
        if let Some(state) = self.services.browser.apply_engine_page_updates(&ws) {
            self.accept_browser_snapshot(state);
            changed = true;
        }
        changed |= self.fold_browser_navigations();
        changed |= self.pump_browser_frames();
        // NOTE O-browser5a: Element Grab reads the page for a click while a session runs.
        changed |= crate::browser_grab::tick(self, tx);
        // NOTE O-browser5a2: Annotate reads the picker's click and runs the editor's previews.
        changed |= crate::browser_annotate::tick(self, tx);
        // NOTE O-browser5a2: a finished Import browser cookies listing or import.
        changed |= crate::browser_import::tick(self, tx);
        // NOTE O-browser13: the tab strip's favicons load off the main thread.
        changed |= crate::browser_favicons::tick(self);
        let tabs = self.browser.strip_state.as_ref().map_or(&[][..], |state| state.tabs.as_slice());
        // The page of an opening tab may be what starts the engine.
        let opening = tabs.iter().any(|tab| self.services.browser.tab_opening(&tab.id));
        if !tabs.is_empty() && (opening || self.services.browser.engine().is_running()) {
            // Frozen and hibernated pages paint nothing and say nothing.
            let parked = |tab: &BrowserTab| {
                use aiden_browser::residency::TabResidency::{Frozen, Hibernated};
                !opening && matches!(self.services.browser.tab_residency(&tab.id), Frozen { .. } | Hibernated { .. })
            };
            let every = if tabs.iter().all(parked) { 1_000 } else { 33 };
            tx.wake_after(std::time::Duration::from_millis(every));
        }
        changed
    }

    /// Move the tabs nobody looks at toward hibernation, and bring back one that is shown again.
    /// Steps that wait for the engine run on their own thread; the tab's new state reaches this
    /// window through the service's state epoch.
    fn sweep_browser_tabs(&mut self, tx: &mut Tx) {
        let grabbing = self.browser.grab.session.as_ref().map(|session| session.tab_id.as_str());
        let held = aiden_feature_browser::residency::held_tabs(&self.browser.ui, grabbing);
        let sweep = self.services.browser.sweep_tabs(&held);
        for tab_id in &sweep.dropped_frames {
            self.browser.surfaces.remove(tab_id);
        }
        for step in sweep.steps {
            let service = Arc::clone(&self.services.browser);
            std::thread::spawn(move || service.take_tab_step(&step));
        }
        if sweep.check_memory {
            let service = Arc::clone(&self.services.browser);
            std::thread::spawn(move || service.check_memory());
        }
        if let Some(next) = sweep.next {
            tx.wake_after(next);
        }
    }

    /// Runs `erase` beside the UI: emptying a cache can take seconds. A failure shows in the panel.
    fn erase_browsing_data(
        &self,
        deletes_profile: bool,
        erase: impl FnOnce(&aiden_browser::engine::BrowserService) -> Result<(), String> + Send + 'static,
    ) {
        let (browser, ui) = (Arc::clone(&self.services.browser), self.services.ui.clone());
        std::thread::spawn(move || {
            let result = erase(&browser);
            ui.send(crate::app::UiEvent::App(crate::app::AppEvent::BrowsingDataErased { deletes_profile, result }));
        });
    }

    pub(crate) fn browsing_data_erased(&mut self, deletes_profile: bool, result: Result<(), String>) {
        if deletes_profile {
            self.browser.ui.profile_delete_ended(result.is_ok());
        }
        self.browser.ui.error = result.err();
        if self.browser.ui.error.is_none() {
            let ws = self.active_browser_workspace_id();
            self.accept_browser_snapshot(self.services.browser.get_state(&ws));
        }
    }

    /// Pull any new BGRA frames painted by the CEF browser engine into per-tab Rune
    /// [`NativeSurface`] handles. Returns `true` when at least one new frame was pushed.
    pub fn pump_browser_frames(&mut self) -> bool {
        let Some(state) = self.browser.strip_state.clone() else {
            return false;
        };
        let mut changed = false;
        for tab in &state.tabs {
            // Only a frame this surface has not drawn is copied out of the engine.
            let drawn = self.browser.surfaces.get(&tab.id).map(|(_, id)| *id).filter(|id| *id > 0);
            if let Some(frame) = self.services.browser.latest_frame_if_changed(&tab.id, drawn) {
                let entry = self.browser.surfaces.entry(tab.id.clone()).or_insert_with(|| (NativeSurface::new(), 0));
                if frame.frame_id > entry.1 && frame.width > 0 && frame.height > 0 {
                    let expected = (frame.width as usize) * (frame.height as usize) * 4;
                    if frame.bgra.len() >= expected {
                        let byte_frame = ByteFrame {
                            width: frame.width,
                            height: frame.height,
                            format: Format::Bgra,
                            color: ColorInfo::default(),
                            planes: [frame.bgra[..expected].to_vec(), Vec::new()],
                        };
                        if entry.0.push_bytes(byte_frame, frame.frame_id).is_ok() {
                            entry.1 = frame.frame_id;
                            changed = true;
                        }
                    }
                }
            }
        }
        // Drop surfaces for closed tabs.
        let live_ids: std::collections::HashSet<&str> = state.tabs.iter().map(|t| t.id.as_str()).collect();
        self.browser.surfaces.retain(|id, _| live_ids.contains(id.as_str()));
        self.browser.last_sizes.retain(|id, _| live_ids.contains(id.as_str()));
        changed
    }

    /// Open a URL typed into the Environment launcher's `"Open a URL"` textbox.
    pub fn browser_open_from_launcher(&mut self, tx: &mut Tx) {
        let raw = self.browser.launcher_url.text.trim().to_owned();
        if raw.is_empty() {
            return;
        }
        let ws = self.active_browser_workspace_id();
        let chat_id = self.active_browser_chat_id();
        self.browser.nav_intent_seq += 1;
        match self.services.browser.open_tab(UserAction::explicit(), &ws, Some(&raw), None, chat_id.as_deref(), true) {
            Ok(result) => {
                self.browser.launcher_error = None;
                self.browser.launcher_url = TextEdit::new("");
                self.accept_browser_snapshot(result.state);
                self.reveal_browser_surface(tx);
                self.pump_browser_frames();
            }
            Err(_) => {
                self.browser.launcher_error = Some("Could not open this address. Try again.".to_owned());
            }
        }
    }

    /// Reveal the Environment Browser surface (dropping the empty `NewTab` placeholder if needed).
    pub fn reveal_browser_surface(&mut self, _tx: &mut Tx) {
        // A Bot's page shows in its own panel.
        if self.present_bot_page() {
            return;
        }
        self.browser.launcher_error = None;
        self.environment_ui.select_tab(EnvironmentTab::Browser);
        self.environment_ui.tools_open = true;
        if let Some(tab) = self.visible_browser_active_tab() {
            let ws = self.active_browser_workspace_id();
            let res = self.services.browser.present_tab(&ws, &tab.id, true, None, None);
            self.accept_browser_snapshot(res.state);
        }
    }

    /// Select a browser tab from the shared `"Environment views"` strip (optionally focusing that tab).
    pub fn browser_select_strip_tab(&mut self, tab_id: &str, focus_tab: bool, tx: &mut Tx) {
        let ws = self.active_browser_workspace_id();
        let chat_id = self.active_browser_chat_id();
        self.browser.nav_intent_seq += 1;
        // `activateTab(tab, true, presentationChatId)`: the chat-presentation plan decides what
        // the person's selection hides, remembers and transfers.
        match self.services.browser.activate_tab_with_plan(&ws, tab_id, chat_id.as_deref(), false, None) {
            Ok(result) => {
                self.accept_browser_snapshot(result.state);
                self.reveal_browser_surface(tx);
                self.pump_browser_frames();
                if focus_tab {
                    tx.focus(strip_browser_tab_key(tab_id), false);
                }
            }
            Err(err) => {
                self.browser.ui.error = Some(err.to_string());
            }
        }
    }

    /// Close a browser tab from the shared `"Environment views"` strip.
    pub fn browser_close_strip_tab(&mut self, tab_id: &str) {
        let ws = self.active_browser_workspace_id();
        match self.services.browser.close_tab(&ws, tab_id) {
            Ok(result) => {
                self.accept_browser_snapshot(result.state);
                if self.present_bot_page() {
                    return;
                }
                let vis = self.visible_browser_state();
                if vis.tabs.is_empty() && self.environment_ui.active_tab == EnvironmentTab::Browser {
                    if let Some(&first_other) = self
                        .environment_ui
                        .open_tabs
                        .iter()
                        .find(|t| **t != EnvironmentTab::NewTab && **t != EnvironmentTab::Browser)
                    {
                        self.environment_ui.active_tab = first_other;
                    } else {
                        self.environment_ui.open_tabs = vec![EnvironmentTab::NewTab];
                        self.environment_ui.active_tab = EnvironmentTab::NewTab;
                    }
                    self.browser_hide_native_pages();
                } else if self.environment_ui.active_tab == EnvironmentTab::Browser
                    && let Some(active) = vis.active_tab_id
                {
                    let res = self.services.browser.present_tab(&ws, &active, true, None, None);
                    self.accept_browser_snapshot(res.state);
                }
            }
            Err(err) => {
                self.browser.ui.error = Some(err.to_string());
            }
        }
    }

    /// Background `browser:command { action: "select" }` (preserves focus, e.g. on address bar).
    pub fn browser_background_select(&mut self, tab_id: &str) {
        let ws = self.active_browser_workspace_id();
        let chat_id = self.active_browser_chat_id();
        if let Ok(result) = self.services.browser.activate_tab_with_plan(&ws, tab_id, chat_id.as_deref(), false, None) {
            self.accept_browser_snapshot(result.state);
        }
    }

    /// Background `browser:command { action: "close" }` (pushes newer state event without changing
    /// focus or revealing Browser).
    pub fn browser_background_close(&mut self, tab_id: &str) {
        self.browser_close_strip_tab(tab_id);
    }

    /// Background `browser:command { action: "mute" }` (metadata event: bumps revision, updates
    /// mute badge, NEVER bumps `nav_intent_seq` and NEVER reveals the Browser presenter).
    pub fn browser_background_mute(&mut self, tab_id: &str, muted: bool) {
        let ws = self.active_browser_workspace_id();
        if let Ok(result) = self.services.browser.set_muted(&ws, tab_id, muted) {
            self.accept_browser_snapshot(result.state);
        }
    }

    /// Background `browser:command { action: "create", url, show: true }` targeted at `chat_id`
    /// (may be a different chat than the currently open one).
    pub fn browser_background_create_for_chat(&mut self, workspace_id: &str, url: &str, chat_id: &str) {
        let is_current_chat = self.active_browser_chat_id().as_deref() == Some(chat_id);
        if let Ok(result) = self.services.browser.open_tab(
            UserAction::explicit(),
            workspace_id,
            Some(url),
            None,
            Some(chat_id),
            is_current_chat
                && self.environment_ui.tools_open
                && self.environment_ui.active_tab == EnvironmentTab::Browser,
        ) && workspace_id == self.active_browser_workspace_id()
        {
            self.accept_browser_snapshot(result.state);
        }
    }

    /// Settle an async `create`/`select` response with revision + intent-seq + liveness fencing.
    pub fn deliver_delayed_nav(&mut self, pending: PendingBrowserNav) {
        let ws = self.active_browser_workspace_id();
        let current_rev = self.browser.strip_state.as_ref().map(|s| s.revision).unwrap_or(0);
        // 1. Always fence stale state snapshots by revision (`accept_browser_state`).
        let snapshot_is_stale = pending.result.state.revision < current_rev;
        if !snapshot_is_stale {
            self.accept_browser_snapshot(pending.result.state);
        }
        // 2. Check if the target tab still exists in live service state!
        let live_state = self.services.browser.get_state(&ws);
        let tab_survives = live_state.tabs.iter().any(|t| t.id == pending.tab_id);
        if !tab_survives {
            // A newer close event removed the tab: ignore the delayed reveal completely.
            self.accept_browser_snapshot(live_state);
            return;
        }
        // 3. Distinguish newer metadata (same `nav_intent_seq`) from superseding navigation
        // (`nav_intent_seq` moved forward because the user opened Files/Context/NewTab).
        if pending.intent_seq != self.browser.nav_intent_seq {
            // Superseded by another navigation: keep the newer tool active and keep Browser hidden.
            self.accept_browser_snapshot(live_state);
            return;
        }
        // Navigation intent is still current (only metadata like `mute` arrived in between):
        // accept the latest live state (preserving the newer mute metadata) and reveal Browser!
        self.accept_browser_snapshot(live_state);
        self.environment_ui.select_tab(EnvironmentTab::Browser);
        self.environment_ui.tools_open = true;
        let presented = self.services.browser.present_tab(&ws, &pending.tab_id, true, None, None);
        self.accept_browser_snapshot(presented.state);
        self.pump_browser_frames();
    }

    /// Synchronize Environment browser presentation when switching chats (`after_navigation`).
    pub fn sync_browser_for_active_chat(&mut self) {
        self.follow_bot_browser();
        let current_chat = self.active_browser_chat_id();
        if current_chat == self.browser.synced_chat_id {
            return;
        }
        self.browser.synced_chat_id = current_chat.clone();
        self.browser.launcher_error = None;

        let ws = self.active_browser_workspace_id();
        // NOTE O-browser13: BrowserPanel's layout effect records a fresh intent for the chat it
        // now shows; a restore still in flight for the chat it left carries an older one.
        if current_chat.is_some() {
            self.browser.presentation_intent += 1;
            self.services.browser.record_presentation_intent(
                &ws,
                self.browser.presentation_intent,
                current_chat.as_deref(),
            );
        }
        // Refresh strip state from service for current workspace.
        let latest = self.services.browser.get_state(&ws);
        self.browser.strip_state = Some(latest);

        if !self.environment_ui.tools_open {
            self.browser_hide_native_pages();
            return;
        }

        let vis = self.visible_browser_state();
        if self.environment_ui.active_tab != EnvironmentTab::Browser {
            // This chat was left on another tool; its pages stay in the strip.
            self.browser_hide_native_pages();
        } else if let Some(active_tab_id) = vis.active_tab_id {
            // `restore_selection` (BrowserPanel's returning-chat effect): the service makes the
            // chat's remembered tab active only when `canAdmitRestoreSelection` admits it.
            let previous = self.browser.strip_state.as_ref().and_then(|state| state.active_tab_id.clone());
            if previous.as_deref() != Some(active_tab_id.as_str()) {
                let state = self.services.browser.restore_chat_selection(
                    &ws,
                    &active_tab_id,
                    previous.as_deref(),
                    current_chat.as_deref(),
                    (self.browser.presentation_intent > 0).then_some(self.browser.presentation_intent),
                );
                self.accept_browser_snapshot(state);
            }
            // Restore this chat's Environment browser tab and make ONLY its page visible.
            let res = self.services.browser.present_tab(&ws, &active_tab_id, true, None, None);
            self.accept_browser_snapshot(res.state);
        } else {
            // Empty chat (no browser tabs): hide every native page and show the New Tab launcher.
            self.browser_hide_native_pages();
            self.environment_ui.open_tabs.retain(|tab| *tab != EnvironmentTab::Browser);
            self.environment_ui.select_tab(EnvironmentTab::NewTab);
        }
    }

    /// Open a link in the Environment Browser (`LinkOpenerEffect::OpenInBrowser`).
    pub fn open_link_in_browser(
        &mut self,
        workspace_id: &str,
        url: &str,
        chat_id: Option<&str>,
        tx: &mut Tx,
    ) -> Result<(), String> {
        // `open_link`: a link to a page this chat already shows reuses that tab
        // (`findReusableBrowserTab`) and activates it through the chat-presentation plan;
        // otherwise a new tab opens. A floating tab comes forward without the panel.
        let url = aiden_browser::core_helpers::browser_url(url)?;
        if let Some(existing) = self.services.browser.find_reusable_tab(workspace_id, &url, chat_id) {
            let res = self
                .services
                .browser
                .activate_tab_with_plan(workspace_id, &existing, chat_id, false, None)
                .map_err(|e| e.to_string())?;
            let floating = res.state.tabs.iter().any(|t| t.id == existing && t.floating);
            self.accept_browser_snapshot(res.state);
            if !floating {
                self.reveal_browser_surface(tx);
            }
            return Ok(());
        }
        let res = self
            .services
            .browser
            .open_tab(UserAction::explicit(), workspace_id, Some(&url), None, chat_id, true)
            .map_err(|e| e.to_string())?;
        self.accept_browser_snapshot(res.state);
        self.reveal_browser_surface(tx);
        Ok(())
    }

    /// The person's `open_file` command (TS `service.ts` `case "open_file"` with
    /// `context.source === "user"`): `prepareUserPreview` discovers the document's static local
    /// dependencies, `browserFileService.open` reserves its private loopback origin with exactly
    /// those assets, a new shown tab opens on the capability URL, the tab becomes the lease's
    /// consumer and the reservation is released (`finally { reservation?.release() }`). The error is
    /// the renderer's toast text (`message(error, "Couldn't open this file.")`).
    pub fn preview_workspace_file(
        &mut self,
        workspace_id: &str,
        path: &str,
        chat_id: Option<&str>,
        tx: &mut Tx,
    ) -> Result<(), String> {
        let files = Arc::clone(&self.services.browser_files);
        let (prepared, _warnings) = files.prepare_user_preview(workspace_id, path, None)?;
        // The preview origin's listener lives on the desktop runtime (the agent tool's runtime), so
        // it keeps serving after this call returns.
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.scheduled.runtime_handle.clone())
            .ok_or_else(|| "Couldn't open this file.".to_owned())?;
        let opening = files.open(workspace_id, path, Some(&prepared), Some(&prepared.asset_paths), None);
        let reservation = if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(|| handle.block_on(opening))
        } else {
            handle.block_on(opening)
        }?;
        let url = reservation.url.clone();
        let created = self
            .services
            .browser
            .open_tab(UserAction::explicit(), workspace_id, Some(&url), None, chat_id, true)
            .map_err(|e| e.to_string());
        if let Ok(BrowserCommandResult { tab_id: Some(id), .. }) = &created {
            // The preview's lease follows the tab until it navigates away or closes.
            files.commit_consumer(workspace_id, id, &url);
        }
        reservation.release();
        let res = created?;
        self.accept_browser_snapshot(res.state);
        self.reveal_browser_surface(tx);
        Ok(())
    }

    /// Toolbar Back / Forward / Reload (`run({ action: "back" | "forward" | "reload" })`): the engine
    /// moves the page and its events bring the committed URL and title; a step it refuses at once
    /// shows in the panel's `browser-action-error` alert like React's `run` catch.
    fn browser_history_step(&mut self, tab_id: &str, step: BrowserHistoryStep) {
        let ws = self.active_browser_workspace_id();
        match self.services.browser.step_tab(&ws, tab_id, step) {
            Ok(state) => {
                self.browser.ui.error = None;
                self.accept_browser_snapshot(state);
            }
            Err(err) => self.browser.ui.error = Some(err.to_string()),
        }
    }

    /// Feed the transcript's link opener what `LinkOpenerProvider` gets from the Environment panel
    /// (`environment-panel.tsx`): the active workspace id, its folder and the open chat for
    /// presentation; one browser surface while the Environment workbench is mounted
    /// (`useBrowserSurface(!suppressed)`); one blocker while onboarding is open
    /// (`useBrowserSurfaceBlocker(open)`); and the saved link preference from the browser service.
    pub fn sync_link_opener_context(&mut self) {
        let workspace_id = crate::workspaces::effective_composer_workspace_id(self);
        let folder = self.active_environment_folder().map(|p| p.to_string_lossy().into_owned());
        let chat_id = self.active_browser_chat_id();
        let preference = self.services.browser.defaults().link_opening;
        let blockers = usize::from(self.onboarding_ui.open);
        let opener = &mut self.transcript_ui.link_opener;
        opener.workspace_id = workspace_id;
        opener.workspace_folder = folder;
        opener.presentation_chat_id = chat_id;
        opener.surfaces = 1;
        opener.blockers = blockers;
        if !opener.preference_ready || opener.preference != preference {
            opener.on_preference_event(preference);
        }
    }

    /// `run({ action: "defaults", defaults })` from BrowserSettings: the service saves the new
    /// defaults (`state.json`) and the panel re-reads its state; success clears the panel error.
    pub fn apply_browser_defaults(&mut self, change: impl FnOnce(&mut aiden_browser::types::BrowserDefaults)) {
        self.services.browser.update_defaults(change);
        self.browser.ui.error = None;
        let ws = self.active_browser_workspace_id();
        self.browser.strip_state = Some(self.services.browser.get_state(&ws));
    }

    /// BrowserSettings' field effects (profile name, default size) follow the browser state.
    pub fn sync_browser_settings_fields(&mut self) {
        if self.browser.ui.settings_open
            && let Some(state) = self.browser.strip_state.as_ref()
        {
            self.browser.ui.sync_settings_fields(state);
        }
    }

    /// Persist & broadcast link-opening preference (`browser:set-link-preference`).
    pub fn set_link_opening_preference(&mut self, pref: BrowserLinkOpening) -> Result<(), String> {
        self.services.browser.set_link_opening(pref)?;
        self.transcript_ui.link_opener.on_preference_event(pref);
        let ws = self.active_browser_workspace_id();
        let state = self.services.browser.get_state(&ws);
        self.browser.strip_state = Some(state);
        Ok(())
    }

    /// The same from a surface without a banner of its own: a failure is a toast.
    pub fn choose_link_opening(&mut self, pref: BrowserLinkOpening) {
        if let Err(error) = self.set_link_opening_preference(pref) {
            self.transcript_ui.link_opener.on_preference_event(self.services.browser.defaults().link_opening);
            let failure = "Couldn't save your link preference.";
            self.toast_error_now(&aiden_settings_core::save_failure_message(&error, failure), None);
        }
    }
}

impl BrowserHost for App {
    fn browser_fault_card(&self, fault: &aiden_feature_browser::fault::BrowserFault) -> Option<rune::El> {
        Some(crate::hosts::faults::browser_fault_card(self, fault))
    }
    fn browser_favicon(&self, url: &str) -> Option<&rune::Image> {
        self.browser.favicons.image(url)
    }
    fn browser_state(&self) -> Option<&BrowserState> {
        self.browser.strip_state.as_ref()
    }

    fn browser_ui(&self) -> &BrowserUiState {
        &self.browser.ui
    }

    fn browser_ui_mut(&mut self) -> &mut BrowserUiState {
        &mut self.browser.ui
    }

    fn browser_kit(&self) -> (aiden_ui::Pal, aiden_ui::Type, bool) {
        let (p, t, m) = crate::hosts::kit(self);
        (p, t, m.reduced)
    }

    fn browser_integrated_tabs(&self) -> bool {
        self.bot_browser_workspace().is_none()
    }

    fn browser_variant(&self) -> BrowserPanelVariant {
        if self.bot_browser_workspace().is_some() { BrowserPanelVariant::Bot } else { BrowserPanelVariant::Workspace }
    }

    fn browser_agent_name(&self) -> Option<&str> {
        self.bot_browser_workspace().map(|_| self.bots_ui.browser_tab.bot_name.as_str())
    }

    fn browser_surface(&self, tab_id: &str) -> Option<&NativeSurface> {
        self.browser.surfaces.get(tab_id).map(|(s, _)| s)
    }

    fn browser_find_state(&self, tab_id: &str) -> Option<EngineFindState> {
        self.services.browser.engine().find_state(tab_id)
    }

    // NOTE O-browser8: `onDock={() => panel.showTools("browser")}`.
    fn on_browser_docked(&mut self, tx: &mut Tx) {
        self.open_environment_tab(crate::environment_ui::EnvironmentTab::Browser, tx);
    }

    fn on_browser_command(&mut self, command: BrowserPanelCommand, tx: &mut Tx) {
        // A person's own command on a page takes it from queued agent work
        // (`context.source === "user" && action !== "present"` -> `tab.queue.interrupt()`).
        match &command {
            BrowserPanelCommand::Navigate { tab_id, .. }
            | BrowserPanelCommand::Back { tab_id }
            | BrowserPanelCommand::Forward { tab_id }
            | BrowserPanelCommand::Reload { tab_id, .. }
            | BrowserPanelCommand::Stop { tab_id }
            | BrowserPanelCommand::Viewport { tab_id, .. }
            | BrowserPanelCommand::Zoom { tab_id, .. }
            | BrowserPanelCommand::Appearance { tab_id, .. } => self.services.browser.interrupt_tab_actions(tab_id),
            _ => {}
        }
        match command {
            BrowserPanelCommand::Create { url, profile_id } => {
                let ws = self.active_browser_workspace_id();
                let chat_id = self.active_browser_chat_id();
                match self.services.browser.open_tab(
                    UserAction::explicit(),
                    &ws,
                    url.as_deref(),
                    profile_id.as_deref(),
                    chat_id.as_deref(),
                    true,
                ) {
                    Ok(res) => {
                        self.browser.ui.error = None;
                        self.accept_browser_snapshot(res.state);
                        self.reveal_browser_surface(tx);
                        if url.is_none() {
                            self.browser.ui.address_focused = true;
                            tx.focus(BROWSER_ADDRESS_KEY, false);
                        }
                    }
                    Err(err) => self.browser.ui.error = Some(err.to_string()),
                }
            }
            BrowserPanelCommand::Select { tab_id } => {
                self.browser_select_strip_tab(&tab_id, false, tx);
            }
            BrowserPanelCommand::Close { tab_id } => {
                self.browser_close_strip_tab(&tab_id);
            }
            BrowserPanelCommand::Navigate { tab_id, url } => {
                self.browser_navigate_command(tab_id, url);
            }
            BrowserPanelCommand::Mute { tab_id, muted } => {
                self.browser_background_mute(&tab_id, muted);
            }
            BrowserPanelCommand::Viewport { tab_id, viewport } => {
                self.browser_viewport_command(&tab_id, viewport);
            }
            BrowserPanelCommand::Zoom { tab_id, zoom } => {
                let ws = self.active_browser_workspace_id();
                let state = self.services.browser.set_zoom(&ws, &tab_id, zoom);
                self.accept_browser_snapshot(state);
            }
            BrowserPanelCommand::Grab { tab_id, enabled } => {
                // NOTE O-browser5a: TS `startGrab`/`stopGrab` through the in-page runtime.
                crate::browser_grab::toggle(self, &tab_id, enabled, crate::browser_grab::GrabSource::Toolbar, tx);
            }
            BrowserPanelCommand::HistoryRemove { url } => {
                let ws = self.active_browser_workspace_id();
                let state = self.services.browser.remove_history(&ws, &url);
                self.accept_browser_snapshot(state);
            }
            BrowserPanelCommand::OpenExternal { tab_id } => {
                let vis = self.visible_browser_state();
                if let Some(tab) = vis.tabs.iter().find(|t| t.id == tab_id)
                    && !tab.url.is_empty()
                {
                    drop(crate::links::open_external(self, &tab.url));
                }
            }
            BrowserPanelCommand::SetLinkOpening(pref) => {
                self.choose_link_opening(pref);
            }
            BrowserPanelCommand::SetDefaultAgentAccess(allow) => {
                self.services.browser.update_defaults(|d| {
                    d.agent_access = if allow { BrowserAgentAccess::Allow } else { BrowserAgentAccess::Off };
                });
                let ws = self.active_browser_workspace_id();
                let state = self.services.browser.get_state(&ws);
                self.browser.strip_state = Some(state);
            }
            BrowserPanelCommand::SetWorkspaceAgentAccess(override_val) => {
                let ws = self.active_browser_workspace_id();
                let state = self.services.browser.set_agent_access(&ws, override_val);
                self.accept_browser_snapshot(state);
            }
            BrowserPanelCommand::SetAutoShow(auto_show) => {
                self.services.browser.update_defaults(|d| d.auto_show = auto_show);
                let ws = self.active_browser_workspace_id();
                let state = self.services.browser.get_state(&ws);
                self.browser.strip_state = Some(state);
            }
            BrowserPanelCommand::ProfileCreate { name } => match self.services.browser.create_profile(&name) {
                Ok(_) => {
                    self.browser.ui.error = None;
                    let ws = self.active_browser_workspace_id();
                    let state = self.services.browser.get_state(&ws);
                    self.browser.strip_state = Some(state);
                }
                Err(err) => self.browser.ui.error = Some(err),
            },
            // NOTE O-browser6: `run({ action: "profile_delete" | "profile_rename" | "defaults" })`:
            // success clears the panel error, a thrown error becomes it (BrowserSettings shows it).
            BrowserPanelCommand::ProfileDelete { profile_id } => {
                let ws = self.active_browser_workspace_id();
                self.erase_browsing_data(true, move |browser| browser.delete_profile(&ws, &profile_id).map(drop));
            }
            BrowserPanelCommand::ClearBrowsingData { profile_id, data } => {
                self.erase_browsing_data(false, move |browser| browser.clear_browsing_data(&profile_id, data));
            }
            BrowserPanelCommand::ProfileRename { profile_id, name } => {
                match self.services.browser.rename_profile(&profile_id, &name) {
                    Ok(()) => {
                        self.browser.ui.error = None;
                        let ws = self.active_browser_workspace_id();
                        self.browser.strip_state = Some(self.services.browser.get_state(&ws));
                    }
                    Err(err) => self.browser.ui.error = Some(err),
                }
            }
            // NOTE O-browser5a2: BrowserSettings' Import browser cookies (`import_sources` /
            // `import_cookies`) runs off the UI thread; `browser_import::tick` delivers it.
            BrowserPanelCommand::ImportSources => crate::browser_import::sources(self, tx),
            BrowserPanelCommand::ImportCookies { source_id, profile_id } => {
                crate::browser_import::import(self, source_id, profile_id, tx);
            }
            BrowserPanelCommand::SetDefaultProfile(profile_id) => {
                self.apply_browser_defaults(|d| d.profile_id = profile_id)
            }
            BrowserPanelCommand::SetDefaultViewport(viewport) => self.apply_browser_defaults(|d| d.viewport = viewport),
            BrowserPanelCommand::SetDefaultAppearance(appearance) => {
                self.apply_browser_defaults(|d| d.appearance = appearance);
            }
            BrowserPanelCommand::SetDefaultZoom(zoom) => self.apply_browser_defaults(|d| d.zoom = zoom),
            BrowserPanelCommand::SetRecordingFps(fps) => self.apply_browser_defaults(|d| d.recording_fps = fps),
            BrowserPanelCommand::RetryLoad => {
                self.browser.ui.error = None;
                let ws = self.active_browser_workspace_id();
                let state = self.services.browser.get_state(&ws);
                self.browser.strip_state = Some(state);
            }
            BrowserPanelCommand::Annotate { tab_id, enabled } => {
                // NOTE O-browser5a2: `annotate()` toggles the in-page picker / editor; panel
                // cleanup's `enabled: false` only cancels a running picker.
                if enabled {
                    crate::browser_annotate::annotate(self, &tab_id, tx);
                } else if self.browser.ui.annotation_picking.as_deref() == Some(tab_id.as_str()) {
                    self.browser.ui.annotation_picking = None;
                    drop(aiden_browser::annotation_pick::cancel_annotation_picker(
                        self.services.browser.engine().as_ref(),
                        &tab_id,
                    ));
                }
            }
            BrowserPanelCommand::DevTools { tab_id } => {
                // NOTE O-browser5a2: `wc.openDevTools({ mode: "detach" })`, a window of its own.
                if let Err(err) = self.services.browser.engine().open_dev_tools(&tab_id) {
                    self.browser.ui.error = Some(err.to_string());
                }
            }
            BrowserPanelCommand::AnnotationSubmit => crate::browser_annotate::submit(self, tx),
            BrowserPanelCommand::AnnotationCancel => crate::browser_annotate::cancel(self, tx),
            BrowserPanelCommand::AnnotationPreviewRetry => crate::browser_annotate::retry_preview(self),
            BrowserPanelCommand::Back { tab_id } => {
                self.browser_history_step(&tab_id, BrowserHistoryStep::Back);
                self.pump_browser_frames();
            }
            BrowserPanelCommand::Forward { tab_id } => {
                self.browser_history_step(&tab_id, BrowserHistoryStep::Forward);
                self.pump_browser_frames();
            }
            BrowserPanelCommand::Reload { tab_id, ignore_cache } => {
                self.browser_history_step(&tab_id, BrowserHistoryStep::Reload { ignore_cache });
                self.pump_browser_frames();
            }
            BrowserPanelCommand::Stop { tab_id } => {
                let ws = self.active_browser_workspace_id();
                match self.services.browser.stop_tab(&ws, &tab_id) {
                    Ok(res) => {
                        self.browser.ui.error = None;
                        self.accept_browser_snapshot(res.state);
                    }
                    Err(err) => self.browser.ui.error = Some(err.to_string()),
                }
            }
            BrowserPanelCommand::Appearance { tab_id, appearance } => {
                let ws = self.active_browser_workspace_id();
                match self.services.browser.set_appearance(&ws, &tab_id, appearance) {
                    Ok(res) => self.accept_browser_snapshot(res.state),
                    Err(err) => self.browser.ui.error = Some(err.to_string()),
                }
                self.pump_browser_frames();
            }
            BrowserPanelCommand::Float { tab_id, floating } => {
                let ws = self.active_browser_workspace_id();
                match self.services.browser.set_floating(&ws, &tab_id, floating) {
                    Ok(res) => self.accept_browser_snapshot(res.state),
                    Err(err) => self.browser.ui.error = Some(err.to_string()),
                }
            }
            BrowserPanelCommand::PictureInPicture { tab_id, enabled } => {
                crate::browser_floating::picture_in_picture(self, &tab_id, enabled);
            }
            BrowserPanelCommand::Record { tab_id, start } => {
                let ws = self.active_browser_workspace_id();
                match self.services.browser.set_recording(&ws, &tab_id, start, 2000) {
                    Ok((res, recording)) => {
                        self.browser.ui.error = None;
                        self.accept_browser_snapshot(res.state);
                        if let Some(rec) = recording {
                            // NOTE O-browser6: `toast.success("Recording saved", …)`.
                            crate::browser_recording_ui::recording_saved_toast(self, &rec);
                            self.browser.ui.last_recording = Some(rec);
                        }
                    }
                    Err(err) => self.browser.ui.error = Some(err.to_string()),
                }
            }
            // NOTE O-browser10: React's Screenshot saves the capture (`save_image`) and toasts
            // "Screenshot saved" only for a written file (it never attached it to the chat).
            BrowserPanelCommand::Screenshot { tab_id } => match self.services.browser.capture_screenshot(&tab_id) {
                Ok(image) => crate::browser_screenshot::save(image, tx),
                Err(err) => self.browser.ui.error = Some(err.to_string()),
            },
            // The page is as large as its place in the window: the window's own zoom does not
            // enlarge it (`b * getZoomFactor()`, service.ts:1697).
            BrowserPanelCommand::Resize { tab_id, width, height, scale } => {
                let zoom = self.zoom_factor();
                let (width, height) = ((width * zoom).round(), (height * zoom).round());
                let changed = self.browser.last_sizes.get(&tab_id).is_none_or(|(pw, ph, ps)| {
                    (pw - width).abs() > 0.5 || (ph - height).abs() > 0.5 || (ps - scale).abs() > 0.01
                });
                if changed {
                    self.browser.last_sizes.insert(tab_id.clone(), (width, height, scale));
                    drop(self.services.browser.resize_tab(&tab_id, width, height, scale));
                    self.pump_browser_frames();
                }
            }
            BrowserPanelCommand::Mouse { tab_id, kind, x, y, button, clicks, mods } => {
                let button = match button {
                    1 => "middle",
                    2 => "right",
                    _ => "left",
                };
                let (x, y) = (x * self.zoom_factor(), y * self.zoom_factor());
                drop(self.services.browser.send_mouse(&tab_id, &kind, x, y, button, mods, clicks));
            }
            BrowserPanelCommand::Wheel { tab_id, x, y, dx, dy, mods } => {
                let [x, y, dx, dy] = [x, y, dx, dy].map(|points| points * self.zoom_factor());
                drop(self.services.browser.send_wheel(&tab_id, x, y, dx.round() as i32, dy.round() as i32, mods));
            }
            BrowserPanelCommand::Key { tab_id, kind, key, text, mods, repeat } => {
                if crate::browser_annotate::intercept_page_key(self, &tab_id, &kind, &key, mods, tx)
                    || crate::browser_grab::intercept_page_key(self, &tab_id, &kind, &key, mods, repeat, tx)
                    || self.zoom_page_key(&tab_id, &kind, &key, mods)
                {
                    return;
                }
                let text = (!text.is_empty()).then_some(text.as_str());
                drop(self.services.browser.send_key(&tab_id, &kind, &key, text, mods));
                // The page answers with its own frames. A key taken above changed the toolbar instead.
                tx.live_only();
            }
            BrowserPanelCommand::Find { tab_id, query, forward, match_case, next } => {
                drop(self.services.browser.find_in_tab(&tab_id, &query, forward, match_case, next));
            }
            BrowserPanelCommand::StopFind { tab_id } => {
                drop(self.services.browser.stop_find_in_tab(&tab_id, true));
            }
        }
    }

    fn on_browser_command_sync(&mut self, command: BrowserPanelCommand) {
        match command {
            // The device toolbar commits a typed size when its field loses focus.
            BrowserPanelCommand::Viewport { tab_id, viewport } => {
                self.services.browser.interrupt_tab_actions(&tab_id);
                self.browser_viewport_command(&tab_id, viewport);
            }
            BrowserPanelCommand::SetDefaultAgentAccess(allow) => {
                self.services.browser.update_defaults(|d| {
                    d.agent_access = if allow { BrowserAgentAccess::Allow } else { BrowserAgentAccess::Off };
                });
                let ws = self.active_browser_workspace_id();
                let state = self.services.browser.get_state(&ws);
                self.browser.strip_state = Some(state);
            }
            BrowserPanelCommand::SetAutoShow(auto_show) => {
                self.services.browser.update_defaults(|d| d.auto_show = auto_show);
                let ws = self.active_browser_workspace_id();
                let state = self.services.browser.get_state(&ws);
                self.browser.strip_state = Some(state);
            }
            _ => {}
        }
    }
}
