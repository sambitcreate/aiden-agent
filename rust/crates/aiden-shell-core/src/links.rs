//! The main window's link policy with live apps off (TS `main/windows/main-window-navigation.ts`,
//! flag-off handlers): the app never navigates away from itself; links open in the browser.

/// What to do with a navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavigationDecision {
    /// Let it happen.
    Allow,
    /// Prevent it, and open the URL with the system opener.
    PreventAndOpenExternal(String),
}

/// `window.open` (TS `setWindowOpenHandler`): always denied, the URL opens externally.
#[must_use]
pub fn window_open(url: &str) -> NavigationDecision {
    NavigationDecision::PreventAndOpenExternal(url.to_owned())
}

/// `will-navigate` in the main frame: the same URL is allowed (a reload), anything else opens
/// externally.
#[must_use]
pub fn will_navigate(current_url: &str, url: &str) -> NavigationDecision {
    if url == current_url {
        NavigationDecision::Allow
    } else {
        NavigationDecision::PreventAndOpenExternal(url.to_owned())
    }
}

/// `will-redirect`: with live apps off, a redirect in any frame opens externally. A main-frame
/// redirect opens externally either way (G3). With live apps on, subframe redirects are decided
/// by the app-frame guard (a later milestone) and never open externally.
#[must_use]
pub fn will_redirect(url: &str, is_main_frame: bool, design_live: bool) -> Option<NavigationDecision> {
    if !design_live || is_main_frame {
        return Some(NavigationDecision::PreventAndOpenExternal(url.to_owned()));
    }
    None
}

/// Schemes the system opener may receive from a link in Aiden's own UI.
#[must_use]
pub fn external_url_allowed(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    ["https://", "http://", "mailto:"].iter().any(|scheme| lower.starts_with(scheme))
}
