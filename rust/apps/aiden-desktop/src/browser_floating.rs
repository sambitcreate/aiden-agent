//! NOTE O-browser8: the browser floating over chat (`createPortal(<BrowserFloatingFrame>, body)`
//! in `browser-panel.tsx`), placed in the chat area `useFloatingContainerBounds` measures: the
//! transcript below its toolbar, above the composer, left of any open floating side surface.

use aiden_browser::ui_state::{BrowserFloatingFrame, browser_floating_content_bounds};
use aiden_feature_browser::BrowserHost;
use aiden_shell_core::route::Route;
use rune::{Cx, El};

use crate::app::App;

/// The chat area above the terminal drawer (`[data-browser-floating-container]`).
const FLOATING_CONTAINER_KEY: &str = "chat-workspace-body";

/// The composer's inset column (`[data-browser-composer-inset="true"]`).
const COMPOSER_INSET_KEY: &str = "chat-footer-column";

fn rect(cx: &Cx<App>, key: &str) -> Option<BrowserFloatingFrame> {
    cx.layout(key).map(|[x, y, w, h]| BrowserFloatingFrame {
        x: f64::from(x),
        y: f64::from(y),
        width: f64::from(w),
        height: f64::from(h),
    })
}

/// `useFloatingContainerBounds()`: zero until the transcript is laid out.
pub(crate) fn container_bounds(s: &App, cx: &Cx<App>) -> BrowserFloatingFrame {
    use aiden_feature_transcript::list::{SCROLL_KEY, TOOLBAR_KEY};
    // `target.querySelector("[data-scroll-top]") ?? target`: the transcript's scrollport, or the
    // chat area itself (`[data-browser-floating-container]`) on a page without one (a draft).
    let Some(viewport) = rect(cx, SCROLL_KEY).or_else(|| rect(cx, FLOATING_CONTAINER_KEY)) else {
        return BrowserFloatingFrame { x: 0.0, y: 0.0, width: 0.0, height: 0.0 };
    };
    let cw = s.environment_container_width();
    let mut surfaces = Vec::new();
    // `[data-environment-surface][data-state="open"]` in the workbench: the floating tools panel
    // and Quick View (a docked panel already sits beside the chat, outside the transcript).
    if s.environment_ui.tools_open
        && !s.environment_ui.is_docked(cw)
        && let Some(r) = rect(cx, crate::environment_ui::TOOLS_SURFACE_KEY)
    {
        surfaces.push(r);
    }
    if s.environment_ui.quick_view_visible(cw)
        && let Some(r) = rect(cx, crate::environment_ui::QUICK_VIEW_SURFACE_KEY)
    {
        surfaces.push(r);
    }
    browser_floating_content_bounds(viewport, rect(cx, TOOLBAR_KEY), rect(cx, COMPOSER_INSET_KEY), &surfaces)
}

/// The floating browser frame over the chat, when the active browser tab floats.
pub(crate) fn overlay(s: &App, cx: &Cx<App>) -> Option<El> {
    if !matches!(s.route(), Route::Home | Route::Chat { .. }) {
        return None;
    }
    let state = s.browser_state()?;
    let floating = state
        .active_tab_id
        .as_deref()
        .and_then(|id| state.tabs.iter().find(|t| t.id == id))
        .is_some_and(|t| t.floating);
    if !floating {
        return None;
    }
    let container = container_bounds(s, cx);
    let content = aiden_feature_browser::panel::browser_panel_content(s);
    aiden_feature_browser::floating::browser_floating_frame_view(
        s,
        &s.active_browser_workspace_id(),
        container,
        content,
    )
}

/// `run({ action: "picture_in_picture", tabId, enabled })`: NOTE O-browser9 — the always-on-top
/// preview window lives in [`crate::browser_pip`].
pub(crate) fn picture_in_picture(s: &mut App, tab_id: &str, enabled: bool) {
    crate::browser_pip::picture_in_picture(s, tab_id, enabled);
}
