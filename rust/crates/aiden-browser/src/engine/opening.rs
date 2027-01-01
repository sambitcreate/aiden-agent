//! Opening a tab and walking its history. The person's window never waits for the page: the tab is
//! there at once, the engine's process opens it on another thread, and the page's own events bring
//! its title, its address or its error. An agent's open ([`BrowserService::create_tab`]) waits until
//! the page loaded.

use std::sync::Arc;

use super::tab_residency::TabStep;
use super::{
    ActivationPrevious, ActivationTarget, BrowserCommandResult, BrowserDefaults, BrowserEngineError,
    BrowserHistoryStep, BrowserPopupOutcome, BrowserService, BrowserServiceInner, BrowserState, EnginePageInfo,
    MAX_BROWSER_TABS, SidecarBrowserEngine, TabActivationParams, UserAction, plan_browser_tab_activation,
};
use crate::residency::ResidencyStep;
use crate::scheduling::lock;
use crate::types::{BrowserHistoryEntry, BrowserProfileKind, BrowserTab};

/// The answer to a history step that was sent; calling it waits for the page.
pub type HistoryAnswer = Box<dyn FnOnce() -> Result<(), BrowserEngineError> + Send>;

const BLANK: &str = "about:blank";

/// How many addresses the launcher remembers (`did-navigate`, `slice(0, 10)`).
const HISTORY: usize = 10;

/// A tab that may open: it has an id and a profile, and the engine has not heard of it.
struct NewTab {
    id: String,
    workspace_id: String,
    profile_id: String,
    url: Option<String>,
    chat_id: Option<String>,
    show: bool,
    defaults: BrowserDefaults,
}

impl BrowserService {
    /// Create a new browser tab (`action: "create"` or `"open_link"`) and wait until its page loaded.
    /// An engine that is missing or refuses leaves no tab behind.
    pub fn create_tab(
        &self,
        action: UserAction,
        workspace_id: &str,
        url: Option<&str>,
        profile_id: Option<&str>,
        chat_id: Option<&str>,
        show: bool,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        let new = self.reserve_tab(workspace_id, url, profile_id, chat_id, show)?;
        let preview = self.begin_preview_navigation(workspace_id, new.url.as_deref())?;
        // NOTE O-browser8: `did-start-navigation` -> `tab.pendingNavigationUrl = url`.
        if let Some(url) = new.url.as_deref() {
            self.crash_recovery.navigation_started(&new.id, url);
        }
        let begun = self.deleting.begun(&new.profile_id);
        let page = self.in_session(&new.profile_id, || {
            self.engine().create_page(action, workspace_id, &new.id, &new.profile_id, new.url.as_deref())
        })?;
        let result = self
            .record_tab(&new, &page, false)
            .inspect_err(|_| self.close_late_page(&new.id, &new.profile_id, begun))?;
        self.commit_preview_consumer(workspace_id, &new.id, &page.url);
        if let Some(preview) = preview {
            preview.release();
        }
        Ok(result)
    }

    /// [`Self::create_tab`] for the person: with an engine in another process the tab is there at
    /// once, loading, and nobody waits for the page. What goes wrong then shows on the tab.
    pub fn open_tab(
        self: &Arc<Self>,
        action: UserAction,
        workspace_id: &str,
        url: Option<&str>,
        profile_id: Option<&str>,
        chat_id: Option<&str>,
        show: bool,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        let engine = self.engine();
        if !engine.answers_later() {
            return self.create_tab(action, workspace_id, url, profile_id, chat_id, show);
        }
        engine.availability()?;
        let new = self.reserve_tab(workspace_id, url, profile_id, chat_id, show)?;
        let address = new.url.clone().unwrap_or_else(|| BLANK.to_owned());
        let preview = self.begin_preview_navigation(workspace_id, new.url.as_deref())?;
        let page = EnginePageInfo { url: address, title: String::new(), can_go_back: false, can_go_forward: false };
        let result = self.record_tab(&new, &page, true)?;
        self.commit_preview_consumer(workspace_id, &new.id, &page.url);
        if let Some(preview) = preview {
            preview.release();
        }
        self.open_in_background(new.id);
        Ok(result)
    }

    /// Opens `tab_id`'s address on another thread.
    fn open_in_background(self: &Arc<Self>, tab_id: String) {
        self.residency.opening(&tab_id);
        let service = Arc::clone(self);
        std::thread::spawn(move || service.take_tab_step(&TabStep { tab_id, step: ResidencyStep::Wake }));
    }

    fn reserve_tab(
        &self,
        workspace_id: &str,
        url: Option<&str>,
        profile_id: Option<&str>,
        chat_id: Option<&str>,
        show: bool,
    ) -> Result<NewTab, BrowserEngineError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        if ws.tabs.len() >= MAX_BROWSER_TABS {
            return Err(BrowserEngineError::CommandFailed(format!(
                "Close a browser tab before opening more than {MAX_BROWSER_TABS}."
            )));
        }
        let seq = guard.next_tab_seq;
        guard.next_tab_seq += 1;
        // A Bot's tabs always use its own profile; no other workspace may open it
        // (`botIdForBrowserWorkspace` in service.ts).
        let bot_profile = crate::bot_workspaces::bot_id_for_browser_workspace(workspace_id)
            .map(|bot_id| crate::bot_profile::bot_browser_profile_id(&bot_id))
            .transpose()
            .map_err(BrowserEngineError::CommandFailed)?;
        let pid = if let Some(bot_profile) = bot_profile {
            bot_profile
        } else {
            if profile_id.is_some_and(crate::bot_profile::is_bot_browser_profile_id) {
                return Err(BrowserEngineError::CommandFailed("This browser profile belongs to a Bot.".to_owned()));
            }
            let selected = profile_id
                .filter(|id| guard.profiles.iter().any(|p| p.id == *id))
                .map(str::to_owned)
                .unwrap_or_else(|| guard.defaults.profile_id.clone());
            if crate::bot_profile::is_bot_browser_profile_id(&selected) {
                return Err(BrowserEngineError::CommandFailed("This browser profile belongs to a Bot.".to_owned()));
            }
            selected
        };
        self.deleting.refuse(&pid)?;
        // `browserUrl(url)`: the service refuses privileged schemes and embedded credentials and
        // normalizes bare hosts before the engine sees the address.
        let url = url.map(crate::core_helpers::browser_url).transpose().map_err(BrowserEngineError::CommandFailed)?;
        Ok(NewTab {
            id: format!("tab-{seq}"),
            workspace_id: workspace_id.to_owned(),
            profile_id: pid,
            url,
            chat_id: chat_id.map(str::to_owned),
            show,
            defaults: guard.defaults.clone(),
        })
    }

    /// `profileId === "incognito" ? this.privateSession.open(open) : open(...)`: a private tab waits
    /// for the last private close's cleanup and is refused if it failed.
    pub(super) fn in_session<T>(
        &self,
        profile_id: &str,
        open: impl FnOnce() -> Result<T, BrowserEngineError>,
    ) -> Result<T, BrowserEngineError> {
        if profile_id != "incognito" {
            return open();
        }
        let _runtime = self.private_runtime().and_then(crate::scheduling::PrivateRuntime::enter);
        crate::scheduling::block_on(self.private_session().open(|_session| open()))
            .map_err(BrowserEngineError::CommandFailed)?
    }

    /// `this.privateSession.clear()` once no private tab is left.
    pub(super) fn clear_private_session_after(&self, inner: &BrowserServiceInner, profile_id: &str) {
        let private = inner.profiles.iter().any(|p| p.id == profile_id && p.kind == BrowserProfileKind::Incognito);
        let in_use = inner.workspaces.values().any(|w| w.tabs.iter().any(|t| t.profile_id == profile_id));
        if private && !in_use && profile_id == "incognito" {
            let runtime = self.private_runtime().and_then(crate::scheduling::PrivateRuntime::enter);
            if runtime.is_some() {
                self.private_session().clear();
            }
        }
    }

    /// Adds `new` to its workspace, showing `page`; while it is `opening` it has no page yet.
    fn record_tab(
        &self,
        new: &NewTab,
        page: &EnginePageInfo,
        opening: bool,
    ) -> Result<BrowserCommandResult, BrowserEngineError> {
        let mut guard = lock(&self.inner);
        self.still_open_to(&guard, &new.workspace_id, &new.profile_id)?;
        // `new BrowserBackgroundThrottling(view.webContents)`, then `this.hide(tab)` unless shown.
        let throttling = self.tab_throttling(&new.id);
        crate::scheduling::lock(&self.throttling).insert(new.id.clone(), throttling);
        let mut visibility = vec![(new.id.clone(), new.show)];
        let ws = guard.workspaces.entry(new.workspace_id.clone()).or_default();
        ws.revision += 1;
        // NOTE O-browser14: `activateTab` on a shown create: a floating previous page hands its
        // floating frame to the new tab (`plan.transferFloating`), so "New browser tab" in the
        // floating frame opens the new page there.
        let transfer_floating_from = new
            .show
            .then(|| ws.active_tab_id.as_deref().and_then(|aid| ws.tabs.iter().find(|t| t.id == aid)))
            .flatten()
            .filter(|prev| prev.floating)
            .and_then(|prev| {
                let plan = plan_browser_tab_activation(&TabActivationParams {
                    target: ActivationTarget { id: &new.id, presentation_chat_id: new.chat_id.as_deref() },
                    previous: Some(ActivationPrevious {
                        id: &prev.id,
                        visible: prev.visible == Some(true),
                        floating: prev.floating,
                        presentation_chat_id: prev.presentation_chat_id.as_deref(),
                        presented_by_chat_id: ws
                            .selected_tab_by_chat
                            .iter()
                            .find_map(|(cid, tid)| (tid == &prev.id).then_some(cid.as_str())),
                    }),
                    initiating_chat_id: new.chat_id.as_deref(),
                    explicit_initiator: false,
                    foreground_intent: ws.foreground_intent.as_ref(),
                    preserve_foreground: false,
                });
                plan.transfer_floating.then(|| prev.id.clone())
            });
        if let Some(prev_id) = &transfer_floating_from
            && let Some(prev) = ws.tabs.iter_mut().find(|t| &t.id == prev_id)
        {
            prev.floating = false;
        }
        if new.show {
            for t in &mut ws.tabs {
                if t.visible == Some(true) {
                    visibility.push((t.id.clone(), false));
                }
                t.visible = Some(false);
            }
        }
        let title = if !page.title.trim().is_empty() {
            page.title.clone()
        } else if page.url.is_empty() || page.url == BLANK {
            "New tab".to_owned()
        } else {
            page.url.clone()
        };
        ws.tabs.push(BrowserTab {
            presentation_chat_id: new.chat_id.clone(),
            selected_in_chat: new.chat_id.as_ref().map(|_| true),
            id: new.id.clone(),
            workspace_id: new.workspace_id.clone(),
            profile_id: new.profile_id.clone(),
            url: page.url.clone(),
            title: title.clone(),
            favicon: None,
            loading: opening,
            can_go_back: page.can_go_back,
            can_go_forward: page.can_go_forward,
            error: None,
            crashed: false,
            audible: false,
            muted: false,
            viewport: new.defaults.viewport.clone(),
            appearance: new.defaults.appearance,
            zoom: new.defaults.zoom,
            recording: false,
            grabbing: Some(false),
            agent_controlling: false,
            floating: transfer_floating_from.is_some(),
            picture_in_picture: Some(false),
            visible: Some(new.show),
            held_for_person: None,
        });
        ws.active_tab_id = Some(new.id.clone());
        if let Some(chat_id) = &new.chat_id {
            ws.selected_tab_by_chat.insert(chat_id.clone(), new.id.clone());
        }
        if opening {
            self.residency.opening(&new.id);
        } else {
            self.page_opened(&new.id);
            self.note_visit(&mut guard, &new.workspace_id, &new.profile_id, &page.url, &title);
        }
        let state = self.build_state(&guard, &new.workspace_id);
        drop(guard);
        self.sync_engine_visibility(visibility);
        Ok(BrowserCommandResult { state, tab_id: Some(new.id.clone()), value: None })
    }

    /// The launcher's recent pages (`did-navigate`): never a private tab's, never a local preview's.
    pub(super) fn note_visit(
        &self,
        inner: &mut BrowserServiceInner,
        workspace_id: &str,
        profile_id: &str,
        url: &str,
        title: &str,
    ) {
        let private = inner.profiles.iter().any(|p| p.id == profile_id && p.kind == BrowserProfileKind::Incognito);
        let web = url.starts_with("http://") || url.starts_with("https://");
        if private || !web || self.files.get().is_some_and(|files| files.is_preview_url(url)) {
            return;
        }
        let Some(ws) = inner.workspaces.get_mut(workspace_id) else { return };
        let title = if title.trim().is_empty() { url } else { title };
        let visited_at = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
        ws.history.retain(|entry| entry.url != url);
        ws.history.insert(0, BrowserHistoryEntry { url: url.to_owned(), title: title.to_owned(), visited_at });
        ws.history.truncate(HISTORY);
    }

    /// The pages other pages asked to open, as `setWindowOpenHandler` routes them: an address `browserUrl` refuses
    /// is dropped; with links set to open externally the host gets the URL for the system
    /// browser; otherwise it opens as a new shown tab in the source tab's workspace and profile,
    /// owned per `resolveBrowserPopupPresentation` (the source tab's owner, else the chat that
    /// presented it). At the tab limit it loads in place. A window with a size of its own (a
    /// sign-in) never comes here on macOS: the engine opens it with its opener
    /// ([`Self::follow_popup_windows`]). On Linux it is a tab too.
    pub fn open_engine_popups(self: &Arc<Self>) -> Vec<BrowserPopupOutcome> {
        let mut out = Vec::new();
        for popup in self.engine().take_popups() {
            if crate::core_helpers::browser_url(&popup.url).is_err() {
                continue;
            }
            let source = {
                let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.workspaces.iter().find_map(|(ws_id, ws)| {
                    ws.tabs.iter().find(|t| t.id == popup.tab_id).map(|t| {
                        let presented_by =
                            ws.selected_tab_by_chat.iter().find_map(|(cid, tid)| (tid == &t.id).then(|| cid.clone()));
                        (ws_id.clone(), t.profile_id.clone(), t.presentation_chat_id.clone(), presented_by)
                    })
                })
            };
            let Some((workspace_id, profile_id, presentation_chat_id, presented_by)) = source else { continue };
            if self.defaults().link_opening == crate::link_routing::BrowserLinkOpening::External {
                out.push(BrowserPopupOutcome::External(popup.url));
                continue;
            }
            let presentation = crate::chat_presentation::resolve_browser_popup_presentation(
                presentation_chat_id.as_deref(),
                presented_by.as_deref(),
            );
            match self.open_tab(
                UserAction::explicit(),
                &workspace_id,
                Some(&popup.url),
                Some(&profile_id),
                presentation.presentation_chat_id.as_deref(),
                true,
            ) {
                Ok(result) => {
                    let tab_id = result.tab_id.unwrap_or_default();
                    self.residency.popup_opened(&tab_id, &popup.tab_id, &popup.url);
                    let show_chat = crate::chat_presentation::resolve_browser_show_chat_id(
                        presentation.initiating_chat_id.as_deref(),
                        presentation.presentation_chat_id.as_deref(),
                    );
                    self.emit_show(&workspace_id, &tab_id, show_chat.map(str::to_owned));
                    out.push(BrowserPopupOutcome::Tab { workspace_id, tab_id });
                }
                Err(_) if !self.engine().answers_later() => {
                    drop(self.navigate_tab(&workspace_id, &popup.tab_id, &popup.url));
                }
                Err(_) => {
                    let service = Arc::clone(self);
                    std::thread::spawn(move || service.navigate_tab(&workspace_id, &popup.tab_id, &popup.url));
                }
            }
        }
        out
    }

    /// Back, Forward or Reload for the person: [`Self::history_tab`] without waiting for the page,
    /// when the engine is in another process.
    pub fn step_tab(
        self: &Arc<Self>,
        workspace_id: &str,
        tab_id: &str,
        step: BrowserHistoryStep,
    ) -> Result<BrowserState, BrowserEngineError> {
        let engine = self.engine();
        if !engine.answers_later() {
            return self.history_tab(workspace_id, tab_id, step).map(|result| result.state);
        }
        self.give_up_lost_page(tab_id);
        if self.residency.is_hibernated(tab_id) {
            // Opening its address again is the reload, and a closed page has no history.
            self.show_loading(workspace_id, tab_id);
            self.open_in_background(tab_id.to_owned());
            return Ok(self.get_state(workspace_id));
        }
        self.begin_history_step(workspace_id, tab_id, step);
        let answer = engine.begin_history(tab_id, step)?;
        let (service, workspace, tab) = (Arc::clone(self), workspace_id.to_owned(), tab_id.to_owned());
        std::thread::spawn(move || {
            if let Err(error) = answer() {
                service.change_tab(&workspace, &tab, |tab| {
                    tab.loading = false;
                    tab.error = Some(error.to_string());
                });
            }
        });
        Ok(self.get_state(workspace_id))
    }
}

impl SidecarBrowserEngine {
    /// Sends a history step now, in order with the keys before and after it.
    pub(super) fn send_history(
        &self,
        tab_id: &str,
        step: BrowserHistoryStep,
    ) -> Result<HistoryAnswer, BrowserEngineError> {
        let (method, params) = match step {
            BrowserHistoryStep::Back => ("go_back", serde_json::json!({ "tabId": tab_id })),
            BrowserHistoryStep::Forward => ("go_forward", serde_json::json!({ "tabId": tab_id })),
            BrowserHistoryStep::Reload { ignore_cache } => {
                ("reload", serde_json::json!({ "tabId": tab_id, "ignoreCache": ignore_cache, "wait": false }))
            }
        };
        let reply = self.send(false, self.rpc_timeout, method, params)?;
        Ok(Box::new(move || reply.wait().map(drop)))
    }
}
