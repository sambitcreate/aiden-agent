//! Element Grab in the desktop app (`main/services/browser/service.ts` `startGrab` /
//! `runGrabLoop` / `stopGrab`, `renderer/lib/browser-element-grab-delivery.ts`, and the
//! composer's `receiveGrabbedElement`).
//!
//! The browser toolbar's Grab button (or Shift+Cmd+G) starts TS's own in-page runtime through the
//! engine. Each poll reads a parked click; a grabbed element is sanitized
//! (`sanitizeRawGrabPayload`), thumbnailed fail-closed (`captureGrabThumbnail`) and delivered into
//! the open composer as a chip.

use std::sync::Arc;

use aiden_browser::grab_runtime::{
    GrabPoll, capture_presented_grab_thumbnail, poll_grab, resume_grab, start_grab_runtime, stop_grab,
};
use aiden_browser::grab_sanitize::{SanitizeGrabOptions, sanitize_raw_grab_payload};
use aiden_browser::grab_source_map::LocalGrabSourceMapResolver;
use aiden_browser::grab_world::{BrowserGrabBudget, GrabBudgetDecision};
use aiden_shared::browser_element_grab::{
    GrabbedElementAccent, GrabbedElementCapture, GrabbedElementContextV1, resolve_grab_accent,
};
use rune::Tx;

use crate::app::App;

/// How often an active session reads the page for a click.
const GRAB_POLL_MS: u64 = 60;

/// `BrowserGrabSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrabSource {
    /// The browser toolbar's Grab button.
    Toolbar,
    /// Shift+Cmd+G.
    Shortcut,
}

impl GrabSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Toolbar => "toolbar",
            Self::Shortcut => "shortcut",
        }
    }
}

/// `BrowserGrabEndReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrabEndReason {
    /// The person grabbed an element and the session ended.
    Picked,
    /// Escape in the page.
    Escape,
    /// Toggled off, superseded, or the runtime failed.
    Cancelled,
    /// The page navigated away.
    Navigation,
    /// The tab closed.
    Closed,
}

/// One tab's live grab session (`LiveTab.grab`).
#[derive(Debug, Clone)]
pub struct GrabSession {
    /// The browser workspace.
    pub workspace_id: String,
    /// The grabbing tab.
    pub tab_id: String,
    /// The overlay accent.
    pub accent: GrabbedElementAccent,
    /// Toolbar or shortcut.
    pub source: GrabSource,
    /// The page's URL when the grab started: payloads are judged against it.
    pub page_url: String,
    /// Grabs left in this session.
    pub budget: BrowserGrabBudget,
}

/// The desktop's Element Grab state.
#[derive(Clone, Default)]
pub struct GrabState {
    /// The running session, if any (one per window: a new grab ends any other).
    pub session: Option<GrabSession>,
    /// The last way a session ended (for the panel and tests).
    pub last_end: Option<GrabEndReason>,
    /// Source maps are read once per session from the workspace and loopback dev servers.
    pub resolver: Option<Arc<LocalGrabSourceMapResolver>>,
    /// `saveComposerDraftGrabbedElements`: each chat's staged grabbed elements while another
    /// chat's composer is open (their thumbnails travel with that chat's attachments).
    pub composer_drafts: std::collections::HashMap<String, Vec<GrabbedElementContextV1>>,
}

impl std::fmt::Debug for GrabState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrabState").field("session", &self.session).field("last_end", &self.last_end).finish()
    }
}

/// `browser:action grab {enabled}`: starts or stops Element Grab on `tab_id`.
pub fn toggle(app: &mut App, tab_id: &str, enabled: bool, source: GrabSource, tx: &mut Tx) {
    if !enabled {
        if app.browser.grab.session.as_ref().is_some_and(|s| s.tab_id == tab_id) {
            stop(app, GrabEndReason::Cancelled);
        }
        return;
    }
    start(app, tab_id, None, source, tx);
}

/// The panel's modifier bits (`pack_mods`): shift 1, ctrl 2, alt 4, cmd 8.
pub const MOD_SHIFT: u32 = 1;
pub const MOD_CTRL: u32 = 2;
pub const MOD_ALT: u32 = 4;
pub const MOD_CMD: u32 = 8;

/// The guest's `before-input-event` for Grab: while grabbing, Escape and Shift+Cmd+G end the
/// session before the page sees them (page JS cannot hijack them); otherwise Shift+Cmd+G is the
/// panel's `grab` shortcut (`toggleGrab("shortcut")`). Returns `true` when the key was taken.
/// An auto-repeated chord is taken but starts or ends nothing (`if (!input.isAutoRepeat)`).
pub fn intercept_page_key(
    app: &mut App,
    tab_id: &str,
    kind: &str,
    key: &str,
    mods: u32,
    repeat: bool,
    tx: &mut Tx,
) -> bool {
    if kind != "down" {
        return false;
    }
    let grab_chord = mods & (MOD_CMD | MOD_CTRL) != 0
        && mods & MOD_SHIFT != 0
        && mods & MOD_ALT == 0
        && key.eq_ignore_ascii_case("g");
    let grabbing_here = app.browser.grab.session.as_ref().is_some_and(|s| s.tab_id == tab_id);
    if grabbing_here {
        if key == "Escape" {
            stop(app, GrabEndReason::Escape);
            return true;
        }
        if grab_chord {
            if !repeat {
                stop(app, GrabEndReason::Cancelled);
            }
            return true;
        }
        return false;
    }
    if grab_chord {
        if !repeat {
            start(app, tab_id, None, GrabSource::Shortcut, tx);
        }
        return true;
    }
    false
}

/// NOTE Gate-rest2: whether `BrowserPanel` is mounted and shown (`surfaceActive`): the Environment
/// shows its Browser view on a chat or Home, or the page floats over the chat.
pub fn browser_surface_active(app: &App) -> bool {
    if app.visible_browser_active_tab().is_some_and(|tab| tab.floating) {
        return true;
    }
    matches!(app.route(), aiden_shell_core::route::Route::Home | aiden_shell_core::route::Route::Chat { .. })
        && app.environment_ui.tools_open
        && crate::environment_ui::presented_environment_tab(app) == crate::environment_ui::EnvironmentTab::Browser
}

/// NOTE Gate-rest2: React `BrowserPanel`'s window `keydown` bubble listener: while the panel shows
/// a ready page, Shift+Cmd+G that nothing else in the window took toggles Element Grab
/// (`toggleGrab("shortcut")`) wherever focus is. An auto-repeated chord is taken but starts or
/// ends nothing (`if (!event.repeat)`). Returns `true` when the key was taken.
pub fn window_shortcut(app: &mut App, ev: &rune::KeyEvent, repeat: bool, tx: &mut Tx) -> bool {
    let mods = ev.mods;
    if !(mods.cmd || mods.ctrl) || !mods.shift || mods.alt {
        return false;
    }
    let is_g = match &ev.key {
        rune::Key::Command(c) => c.eq_ignore_ascii_case(&'g'),
        rune::Key::Text(text) => text.eq_ignore_ascii_case("g"),
        _ => false,
    };
    if !is_g || !browser_surface_active(app) {
        return false;
    }
    // `ready`: a page that is not blank, failed or crashed.
    let Some(tab) = app.visible_browser_active_tab() else { return false };
    if tab.url.is_empty() || tab.url == "about:blank" || tab.error.is_some() || tab.crashed {
        return false;
    }
    if !repeat {
        let grabbing = app.browser.grab.session.as_ref().is_some_and(|s| s.tab_id == tab.id);
        toggle(app, &tab.id, !grabbing, GrabSource::Shortcut, tx);
    }
    true
}

/// `startGrab`: ends any other session in the workspace, then installs and starts the runtime.
/// The tab reports `grabbing` only once the runtime takes clicks.
pub fn start(app: &mut App, tab_id: &str, accent: Option<GrabbedElementAccent>, source: GrabSource, tx: &mut Tx) {
    if app.browser.grab.session.is_some() {
        stop(app, GrabEndReason::Cancelled);
    }
    let ws = app.active_browser_workspace_id();
    let Some(page_url) =
        app.services.browser.get_state(&ws).tabs.iter().find(|t| t.id == tab_id).map(|t| t.url.clone())
    else {
        return;
    };
    let accent = accent.unwrap_or_else(|| resolve_grab_accent(None, None));
    let engine = app.services.browser.engine();
    let channel = format!("aiden-grab-{}", app.env.ids.uuid());
    if let Err(err) = start_grab_runtime(engine.as_ref(), tab_id, &accent, &channel) {
        app.browser.ui.error = Some(err.to_string());
        return;
    }
    app.browser.grab.session = Some(GrabSession {
        workspace_id: ws.clone(),
        tab_id: tab_id.to_owned(),
        accent,
        source,
        page_url,
        budget: BrowserGrabBudget::default(),
    });
    app.browser.grab.last_end = None;
    app.browser.grab.resolver = Some(Arc::new(LocalGrabSourceMapResolver::default()));
    let state = app.services.browser.set_grabbing(&ws, tab_id, true);
    app.accept_browser_snapshot(state);
    tx.wake_after(std::time::Duration::from_millis(GRAB_POLL_MS));
}

/// `stopGrab`: ends the session in the page and turns `grabbing` off.
pub fn stop(app: &mut App, reason: GrabEndReason) {
    let Some(session) = app.browser.grab.session.take() else {
        return;
    };
    app.browser.grab.last_end = Some(reason);
    if reason != GrabEndReason::Closed && reason != GrabEndReason::Navigation {
        drop(stop_grab(app.services.browser.engine().as_ref(), &session.tab_id));
    }
    let state = app.services.browser.set_grabbing(&session.workspace_id, &session.tab_id, false);
    if session.workspace_id == app.active_browser_workspace_id() {
        app.accept_browser_snapshot(state);
    }
}

/// `runGrabLoop`, one step: reads a parked click and delivers it. Returns `true` when the view
/// changed. Keeps waking while a session runs.
pub fn tick(app: &mut App, tx: &mut Tx) -> bool {
    let Some(session) = app.browser.grab.session.clone() else {
        return false;
    };
    let engine = app.services.browser.engine();
    let tab = app.services.browser.get_state(&session.workspace_id).tabs.into_iter().find(|t| t.id == session.tab_id);
    let Some(tab) = tab else {
        stop(app, GrabEndReason::Closed);
        return true;
    };
    // The panel turns Grab off when another tab is selected or the page is no longer shown
    // (`useEffect(…, [tab?.id])` cleanup and `!surfaceActive`).
    if tab.visible == Some(false) {
        stop(app, GrabEndReason::Cancelled);
        return true;
    }
    let polled = match poll_grab(engine.as_ref(), &session.tab_id) {
        Ok(polled) => polled,
        Err(_) => {
            stop(app, GrabEndReason::Cancelled);
            return true;
        }
    };
    let raw = match polled {
        GrabPoll::Waiting => {
            tx.wake_after(std::time::Duration::from_millis(GRAB_POLL_MS));
            return false;
        }
        GrabPoll::Gone => {
            stop(app, GrabEndReason::Navigation);
            return true;
        }
        GrabPoll::Cancelled => {
            stop(app, GrabEndReason::Escape);
            return true;
        }
        GrabPoll::Payload(raw) => raw,
    };
    let admission = match app.browser.grab.session.as_mut() {
        Some(live) => live.budget.admit(),
        None => return true,
    };
    let tab = app.services.browser.get_state(&session.workspace_id).tabs.into_iter().find(|t| t.id == session.tab_id);
    let presented = tab.as_ref().map(|t| t.viewport.clone()).unwrap_or_default();
    let (page_url, page_title, zoom) =
        tab.map(|t| (t.url, Some(t.title).filter(|s| !s.is_empty()), t.zoom)).unwrap_or_default();
    let workspace_root = app
        .workspaces
        .iter()
        .find(|w| w.id == session.workspace_id)
        .and_then(|w| w.folder_path.clone())
        .map(std::path::PathBuf::from);
    let id = app.env.ids.uuid();
    let resolver = app.browser.grab.resolver.clone();
    let sanitized = sanitize_raw_grab_payload(
        &raw,
        &SanitizeGrabOptions {
            page_url: &page_url,
            grab_page_url: Some(&session.page_url),
            page_title: page_title.as_deref(),
            workspace_root: workspace_root.as_deref(),
            zoom_factor: Some(zoom),
            id: Some(&id),
            captured_at: Some(app.now().max(0) as u64),
            source_map_resolver: resolver.as_deref(),
        },
    );
    let Ok(sanitized) = sanitized else {
        stop(app, GrabEndReason::Cancelled);
        return true;
    };
    // NOTE O-browser12: the presented viewport and zoom shape the crop (`browserPageCaptureBounds`,
    // `browserCaptureCssViewport`), as in TS `captureGrabThumbnail`.
    let thumbnail = capture_presented_grab_thumbnail(
        &engine,
        &session.tab_id,
        &sanitized.element.bounding_box,
        sanitized.measured_viewport.map(|m| (m.width, m.height)),
        &sanitized.sensitive_rects,
        &page_url,
        &presented,
        zoom,
    );
    let keep_going = sanitized.keep_active && admission != GrabBudgetDecision::End;
    // Take clicks again before the chip appears, so a quick next click is not dropped.
    if keep_going && resume_grab(engine.as_ref(), &session.tab_id).is_err() {
        stop(app, GrabEndReason::Cancelled);
        return true;
    }
    let mut props = aiden_json::Object::new();
    props.insert(
        "kind",
        if sanitized.element.framework == aiden_shared::browser_element_grab::GrabbedElementFramework::Dom {
            "dom"
        } else {
            "react"
        }
        .into(),
    );
    props.insert("source", session.source.as_str().into());
    app.services.analytics.track_raw("browser_element_grabbed", Some(&props));

    let capture =
        GrabbedElementCapture { element: sanitized.element, thumbnail, keep_active: Some(sanitized.keep_active) };
    deliver(app, &capture, tx);
    if keep_going {
        tx.wake_after(std::time::Duration::from_millis(GRAB_POLL_MS));
    } else {
        stop(app, GrabEndReason::Picked);
    }
    true
}

/// `browserElementGrabDelivery.capture(workspaceId)?.deliver(capture)`: the open composer takes
/// it, or the person hears why it could not.
pub fn deliver(app: &mut App, capture: &GrabbedElementCapture, tx: &mut Tx) -> bool {
    let available = composer_available(app);
    let receipt = aiden_feature_composer::grab::receive_grabbed_element(&mut app.composer, capture, available);
    if !receipt.delivered {
        app.toast_error_now(aiden_feature_composer::grab::BROWSER_ELEMENT_GRAB_UNAVAILABLE, None);
        return false;
    }
    if let Some(message) = receipt.toast {
        app.toast_now(crate::app::ToastKind::Info, &message, None);
    }
    if receipt.focus {
        tx.focus(crate::view::COMPOSER_INPUT_KEY, false);
    }
    app.sync();
    true
}

/// The composer's delivery fence (`!firstSendPending && !sendPending && available()`). A question
/// takes the composer's place, so there is no draft on screen to write to.
pub fn composer_available(app: &App) -> bool {
    let chat_id = app.composer_chat_id();
    // `firstSendPending`: the chat's message is still being saved.
    let saving = app.turns.test_seams.pending_post_append.iter().any(|p| p.chat_id == chat_id);
    !app.composer.sending && !saving && app.composer_snap.question.is_none()
}

/// `visionSupported === false` for the composer's model (`modelInfo[model].vision`), or for the
/// model chosen on the paired computer whose chat is open.
pub fn text_only_model(app: &App) -> bool {
    if crate::peers::active_peer_route(app).is_some() {
        return crate::peers::remote_model_sees_images(app) == Some(false);
    }
    let selection = aiden_feature_models::ModelsHost::model_selection(app);
    app.providers
        .models_info
        .as_ref()
        .and_then(|info| info.get(&selection.provider_id))
        .and_then(|models| models.get(&selection.model))
        .and_then(|model| model.vision)
        == Some(false)
}

/// `<Composer key={chatId}>` for grabbed elements: the leaving chat keeps its chips in memory and
/// the arriving chat gets its own back (`loadComposerDraftGrabbedElements`).
pub fn key_grabbed_to_chat(app: &mut App, previous: &str, owner: &str) {
    let leaving = std::mem::take(&mut app.composer.grabbed_elements);
    app.composer.grabbed_chip_open = None;
    app.composer.grabbed_chip_pinned = false;
    if !previous.is_empty() && !leaving.is_empty() {
        app.browser.grab.composer_drafts.insert(previous.to_owned(), leaving);
    }
    if let Some(restored) = app.browser.grab.composer_drafts.remove(owner) {
        app.composer.grabbed_elements = restored;
    }
}
