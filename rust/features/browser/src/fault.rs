//! What a browser fault says (W3-4): what went wrong, what is kept, and the step that can fix it.
//!
//! The page headings ("This page stopped responding", "Couldn’t open the browser") are React's.
//! This names the engine's own failures, which React never shows (its browser is part of
//! Electron; ours is a separate process), instead of printing their internal messages.

use aiden_browser::types::BrowserTab;
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, icon};

use crate::host::{BrowserHost, BrowserPanelCommand};
use crate::start_page::{empty_note, empty_page};

/// Reloads the failed page.
pub const BROWSER_RELOAD_PAGE_KEY: &str = "browser-reload-page-btn";
/// Reads the browser's state again.
pub const BROWSER_RETRY_LOAD_KEY: &str = "browser-retry-load";

/// A fault in the panel, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct BrowserFault {
    pub key: &'static str,
    pub title: String,
    pub cause: String,
    pub preserved: String,
    /// The next step's words, element key and command.
    pub action_label: &'static str,
    pub action_key: &'static str,
    pub action: BrowserPanelCommand,
    /// The engine's own message, for Copy details, when `cause` rewords it.
    pub details: Option<String>,
}

/// `(title, cause)` for a failure of the browser engine process, or `None` when `error` is about
/// the page or the request. Matches the words of `aiden_browser::engine::BrowserEngineError`.
fn engine_fault(error: &str) -> Option<(&'static str, &'static str)> {
    if error.starts_with("The Aiden browser engine (CEF sidecar) is not installed") {
        Some((
            "The browser engine is missing",
            "This copy of Aiden can’t find its browser engine. Update or reinstall Aiden, then try again.",
        ))
    } else if error.starts_with("The browser engine process exited unexpectedly") {
        Some(("The browser engine stopped", "Its process exited unexpectedly. Trying again starts it fresh."))
    } else if error.starts_with("Browser engine request timed out") {
        Some((
            "The browser engine isn’t answering",
            "It took too long to respond. The page may be using too much memory.",
        ))
    } else if error.starts_with("Browser sidecar protocol error") {
        Some(("The browser engine sent a bad reply", "Aiden couldn’t read its answer. Updating Aiden may fix this."))
    } else {
        None
    }
}

/// A tab whose page crashed or failed to load.
pub(crate) fn page_fault(tab: &BrowserTab) -> BrowserFault {
    let title = if tab.crashed { "This page stopped responding" } else { "This page could not be loaded" };
    let error = tab.error.as_deref();
    let engine = error.and_then(engine_fault);
    BrowserFault {
        key: "browser-page-fault",
        title: title.to_owned(),
        cause: engine.map(|(_, cause)| cause).or(error).unwrap_or("Reload the page to continue.").to_owned(),
        preserved: "Your other tabs and sign-ins are kept.".to_owned(),
        action_label: "Reload page",
        action_key: BROWSER_RELOAD_PAGE_KEY,
        action: BrowserPanelCommand::Reload { tab_id: tab.id.clone(), ignore_cache: false },
        details: engine.and(error).map(str::to_owned),
    }
}

/// The browser's state could not be read at all.
pub(crate) fn load_fault(error: &str) -> BrowserFault {
    let engine = engine_fault(error);
    BrowserFault {
        key: "browser-load-fault",
        title: "Couldn’t open the browser".to_owned(),
        cause: engine.map_or(error, |(_, cause)| cause).to_owned(),
        preserved: "Your history and sign-ins are kept.".to_owned(),
        action_label: "Try again",
        action_key: BROWSER_RETRY_LOAD_KEY,
        action: BrowserPanelCommand::RetryLoad,
        details: engine.map(|_| error.to_owned()),
    }
}

/// An action that failed because the engine did. `None` for a plain refusal (a bad address, a
/// profile name in use), which the panel's error strip states and the person corrects.
pub(crate) fn action_fault(error: &str, tab: Option<&BrowserTab>) -> Option<BrowserFault> {
    let (title, cause) = engine_fault(error)?;
    let (action_label, action_key, action) = match tab {
        Some(tab) => (
            "Reload page",
            "browser-fault-reload",
            BrowserPanelCommand::Reload { tab_id: tab.id.clone(), ignore_cache: false },
        ),
        None => ("Try again", "browser-fault-retry", BrowserPanelCommand::RetryLoad),
    };
    Some(BrowserFault {
        key: "browser-engine-fault",
        title: title.to_owned(),
        cause: cause.to_owned(),
        preserved: "Your tabs, history and sign-ins are kept.".to_owned(),
        action_label,
        action_key,
        action,
        details: Some(error.to_owned()),
    })
}

/// Runs the fault's step. A fault that was an action's error clears with it.
pub fn run_fault_action<H: BrowserHost>(h: &mut H, fault: &BrowserFault, tx: &mut Tx) {
    h.browser_ui_mut().error = None;
    h.on_browser_command(fault.action.clone(), tx);
}

/// The fault filling the page area. A page's own failure is drawn as React draws it: what happened,
/// why, and the step. One of the engine, which React never has, is the host's recovery card.
pub(crate) fn fault_page<H: BrowserHost>(host: &H, fault: BrowserFault, reduced: bool, p: &Pal, t: &Type) -> El {
    if fault.details.is_some()
        && let Some(card) = host.browser_fault_card(&fault)
    {
        return col()
            .w_full()
            .grow(1.0)
            .items_center()
            .justify_center()
            .padding(30.0)
            .gap(9.0)
            .child(icon(&lucide::GLOBE, 26.0).color(p.text3).mb(4.0).a11y_hidden())
            .child(col().w_full().max_w(420.0).child(card));
    }
    let run = fault.clone();
    empty_page(&fault.title, p, t).child(empty_note(fault.cause, p, t)).child(
        Button::<H>::new(fault.action_key, fault.action_label)
            .size(Size::Small)
            .reduced(reduced)
            .on_press(move |h: &mut H, tx: &mut Tx| run_fault_action(h, &run, tx))
            .build(p, t),
    )
}

#[cfg(test)]
mod tests {
    use aiden_browser::engine::BrowserEngineError as E;

    use super::*;

    #[test]
    fn every_engine_failure_is_named_and_keeps_its_own_message_for_copying() {
        let failures = [
            E::SidecarUnavailable("sidecar binary not found at /x".to_owned()),
            E::ProcessCrashed("exited with signal: 9".to_owned()),
            E::Timeout(5_000),
            E::Protocol("missing sidecar stdout".to_owned()),
        ];
        let mut titles = std::collections::BTreeSet::new();
        for failure in failures {
            let raw = failure.to_string();
            let fault = action_fault(&raw, None).unwrap_or_else(|| panic!("unnamed: {raw}"));
            assert_eq!(fault.action, BrowserPanelCommand::RetryLoad);
            assert!(!fault.cause.contains("sidecar"), "{}", fault.cause);
            assert_eq!(fault.details.as_deref(), Some(raw.as_str()));
            titles.insert(fault.title);
        }
        assert_eq!(titles.len(), 4);
    }

    #[test]
    fn a_refused_request_stays_a_plain_message() {
        assert_eq!(action_fault(&E::CommandFailed("Enter a valid address.".to_owned()).to_string(), None), None);
        let load = load_fault("Browser state is unavailable.");
        assert_eq!((load.cause.as_str(), load.details), ("Browser state is unavailable.", None));
    }
}
