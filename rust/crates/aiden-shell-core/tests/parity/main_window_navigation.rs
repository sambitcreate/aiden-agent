//! port-of: main/windows/main-window-navigation.test.ts
//!
//! v0.1 ships with live apps off: the flag-off handlers and the main-frame half of G3 are
//! ported; the app-frame guard cases wait for design mode (excluded in the ledger).

use aiden_shell_core::links::{NavigationDecision, will_navigate, will_redirect, window_open};

const APP_URL: &str = "file:///app/main-window.html";

/// The register-and-invoke double: every decision that opens externally lands in `opened`.
#[derive(Default)]
struct Window {
    opened: Vec<String>,
}

impl Window {
    /// Applies a decision; returns whether the navigation was prevented.
    fn apply(&mut self, decision: Option<NavigationDecision>) -> bool {
        match decision {
            Some(NavigationDecision::PreventAndOpenExternal(url)) => {
                self.opened.push(url);
                true
            }
            Some(NavigationDecision::Allow) | None => false,
        }
    }
}

/// ts: flag off: window.open opens externally and is denied
#[test]
fn window_open_denied() {
    let mut s = Window::default();
    let decision = window_open("https://example.com/");
    assert!(matches!(decision, NavigationDecision::PreventAndOpenExternal(_)), "deny");
    s.apply(Some(decision));
    assert_eq!(s.opened, ["https://example.com/"]);
}

/// ts: flag off: a main-frame navigation elsewhere is prevented and opened externally; the same URL is allowed
#[test]
fn main_frame_navigation_elsewhere() {
    let mut s = Window::default();
    assert!(s.apply(Some(will_navigate(APP_URL, "https://example.com/"))));
    assert_eq!(s.opened, ["https://example.com/"]);
    assert!(!s.apply(Some(will_navigate(APP_URL, APP_URL))));
}

/// ts: flag off: a redirect in any frame is prevented and opened externally (today's)
#[test]
fn redirect_any_frame_flag_off() {
    let mut s = Window::default();
    assert!(s.apply(will_redirect("https://example.com/", false, false)));
    assert!(s.apply(will_redirect("https://example.org/", true, false)));
    assert_eq!(s.opened, ["https://example.com/", "https://example.org/"]);
}

/// ts: flag on: a main-frame redirect still opens externally (G3)
#[test]
fn main_frame_redirect_flag_on() {
    let mut s = Window::default();
    assert!(s.apply(will_redirect("https://example.com/", true, true)));
    assert_eq!(s.opened, ["https://example.com/"]);
}
