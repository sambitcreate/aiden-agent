//! port-of: main/services/browser/navigation-load.test.ts
//!
//! `loadBrowserUrl` is the pure `BrowserLoadTracker`; `FakeGuest` mirrors the TS fake: its
//! `loadURL` starts the main-frame navigation synchronously unless `defers_start`, and its
//! native promise settles on the first finish, failure or stop after the call (that rejection
//! reaches the tracker as `NativeReject`, after the event's own listeners, like a `.catch`
//! microtask). The tracker listens until it settles; "no listeners left" is "settled".

use aiden_browser::navigation_load::{BrowserLoadEvent, BrowserLoadTracker};

const OLD: &str = "http://127.0.0.1:4000/start";
const NEW: &str = "http://127.0.0.1:4000/held";

#[derive(Default)]
struct FakeGuest {
    loading: bool,
    defers_start: bool,
    load: Option<BrowserLoadTracker>,
    /// The URL of an unsettled native `loadURL` promise.
    native: Option<String>,
}

impl FakeGuest {
    fn load_browser_url(&mut self, url: &str) {
        self.load_browser_url_with(url, !self.defers_start, false);
    }

    /// `loadBrowserUrl(guest, url)`: the tracker reads `isLoadingMainFrame()`, then `loadURL`.
    fn load_browser_url_with(&mut self, url: &str, starts_navigation: bool, same_document_start: bool) {
        self.load = Some(BrowserLoadTracker::new(url, self.loading));
        self.native = Some(url.to_owned());
        if starts_navigation || same_document_start {
            self.start_navigation(url, same_document_start);
        }
    }

    fn deliver(&mut self, event: BrowserLoadEvent) {
        if let Some(load) = &mut self.load
            && load.outcome().is_none()
        {
            load.on_event(event);
        }
    }

    fn native_settles(&mut self, rejection: Option<String>) {
        if self.native.take().is_some()
            && let Some(message) = rejection
        {
            self.deliver(BrowserLoadEvent::NativeReject(message));
        }
    }

    fn start_navigation(&mut self, url: &str, is_same_document: bool) {
        self.deliver(BrowserLoadEvent::DidStartNavigation {
            url: url.to_owned(),
            is_same_document,
            is_main_frame: true,
        });
    }

    fn stop_loading(&mut self) {
        self.loading = false;
        self.emit_stop();
    }

    fn emit_stop(&mut self) {
        self.deliver(BrowserLoadEvent::DidStopLoading);
        let url = self.native.clone().unwrap_or_default();
        self.native_settles(Some(format!("ERR_FAILED (-2) loading '{url}'")));
    }

    fn commit(&mut self) {
        self.deliver(BrowserLoadEvent::DidNavigate);
    }

    fn finish(&mut self) {
        self.deliver(BrowserLoadEvent::DidFinishLoad);
        self.native_settles(None);
    }

    fn fail(&mut self, code: i32, description: &str, url: &str, is_main_frame: bool) {
        self.deliver(BrowserLoadEvent::DidFailLoad {
            error_code: code,
            error_description: description.to_owned(),
            validated_url: url.to_owned(),
            is_main_frame,
        });
        self.native_settles(Some(format!("{description} ({code}) loading '{url}'")));
    }

    fn outcome(&self) -> String {
        match self.load.as_ref().and_then(BrowserLoadTracker::outcome) {
            None => "pending".to_owned(),
            Some(Ok(())) => "loaded".to_owned(),
            Some(Err(error)) => format!("Error: {error}"),
        }
    }

    /// `listenerCount(event) === 0` for every loader event: the loader let go of the guest.
    fn observed(&self) -> bool {
        self.load.as_ref().is_some_and(|load| load.outcome().is_none())
    }
}

/// ts: replacing a still-loading document waits for the requested page, not the replaced one
#[test]
fn replacing_a_still_loading_document_waits_for_the_requested_page_not_the_replaced_one() {
    let mut guest = FakeGuest::default();
    guest.load_browser_url(NEW);
    // The replaced document stops loading and reports its own abort and finish.
    guest.fail(-3, "", OLD, true);
    guest.finish();
    assert_eq!(guest.outcome(), "pending", "the replaced document cannot settle the new load");
    guest.commit();
    assert_eq!(guest.outcome(), "pending", "a committed page has not finished loading yet");
    guest.finish();
    assert_eq!(guest.outcome(), "loaded");
}

fn deferred_load() -> FakeGuest {
    let mut guest = FakeGuest { loading: true, defers_start: true, ..FakeGuest::default() };
    guest.load_browser_url(NEW);
    guest
}

fn replaced_completes(guest: &mut FakeGuest, completion: &str) {
    if completion == "finish" {
        guest.finish();
    } else {
        guest.fail(-102, "ERR_CONNECTION_REFUSED", OLD, true);
    }
}

/// ts: a still-loading document that finishes or fails before a deferred start cannot settle the new load
#[test]
fn a_still_loading_document_that_finishes_or_fails_before_a_deferred_start_cannot_settle_the_new_load() {
    for completion in ["finish", "fail"] {
        let mut guest = deferred_load();
        replaced_completes(&mut guest, completion);
        assert_eq!(guest.outcome(), "pending", "{completion}");
        guest.start_navigation(NEW, false);
        guest.commit();
        guest.finish();
        assert_eq!(guest.outcome(), "loaded", "{completion}");
    }
}

/// ts: a replaced same-URL load that fails before the deferred start does not reject the replacement
#[test]
fn a_replaced_same_url_load_that_fails_before_the_deferred_start_does_not_reject_the_replacement() {
    let mut guest = deferred_load();
    guest.fail(-2, "ERR_FAILED", NEW, true); // the replaced document was loading NEW too
    assert_eq!(guest.outcome(), "pending");
    guest.start_navigation(NEW, false);
    guest.commit();
    guest.finish();
    assert_eq!(guest.outcome(), "loaded");
}

/// ts: a deferred navigation that ends before it starts rejects on its stop and stops observing
#[test]
fn a_deferred_navigation_that_ends_before_it_starts_rejects_on_its_stop_and_stops_observing() {
    type Before = fn(&mut FakeGuest);
    let cases: [(&str, Before, String); 2] = [
        (
            "cancelled after the replaced document finished",
            |guest| guest.finish(),
            format!("Error: ERR_FAILED (-2) loading '{NEW}'"),
        ),
        (
            "the requested URL failed",
            |guest| guest.fail(-21, "ERR_NETWORK_CHANGED", NEW, true),
            format!("Error: ERR_NETWORK_CHANGED (-21) loading '{NEW}'"),
        ),
    ];
    for (name, before, error) in cases {
        let mut guest = deferred_load();
        before(&mut guest);
        assert_eq!(guest.outcome(), "pending", "{name}");
        guest.stop_loading(); // nothing is loading now, this request included
        assert_eq!(guest.outcome(), error, "{name}");
        // Only the loader observes these, so none left means it let go of the guest.
        assert!(!guest.observed(), "{name}");
    }
}

/// ts: the requested page's own failures still reject
#[test]
fn the_requested_pages_own_failures_still_reject() {
    let mut provisional = FakeGuest::default();
    provisional.load_browser_url(NEW);
    provisional.fail(-105, "ERR_NAME_NOT_RESOLVED", NEW, true);
    provisional.finish(); // The error page loads without a did-navigate.
    assert_eq!(provisional.outcome(), format!("Error: ERR_NAME_NOT_RESOLVED (-105) loading '{NEW}'"));

    let mut stopped = FakeGuest::default();
    stopped.load_browser_url(NEW);
    stopped.commit();
    stopped.fail(-3, "", NEW, true);
    stopped.emit_stop();
    assert_eq!(stopped.outcome(), format!("Error:  (-3) loading '{NEW}'"));
}

/// ts: a newer navigation supersedes the load, and subframe failures do not
#[test]
fn a_newer_navigation_supersedes_the_load_and_subframe_failures_do_not() {
    let mut guest = FakeGuest::default();
    guest.load_browser_url(NEW);
    guest.fail(-3, "", "http://127.0.0.1:4000/frame", false);
    guest.start_navigation("http://127.0.0.1:4000/start#again", true);
    assert_eq!(guest.outcome(), "pending");
    guest.start_navigation("http://127.0.0.1:4000/newer", false);
    assert_eq!(guest.outcome(), "Error: ERR_ABORTED (-3) loading 'http://127.0.0.1:4000/newer'");
}

/// ts: a same-document load finishes on its in-page commit
#[test]
fn a_same_document_load_finishes_on_its_in_page_commit() {
    let mut guest = FakeGuest::default();
    // `loadURL(url, false)` followed by a same-document main-frame start.
    guest.load_browser_url_with(&format!("{OLD}#section"), false, true);
    assert_eq!(guest.outcome(), "pending");
    guest.deliver(BrowserLoadEvent::DidNavigateInPage);
    assert_eq!(guest.outcome(), "loaded");
}

/// ts: a load that never starts reports Electron's own rejection, and the guest is left unobserved
#[test]
fn a_load_that_never_starts_reports_electrons_own_rejection_and_the_guest_is_left_unobserved() {
    let mut guest = FakeGuest { load: Some(BrowserLoadTracker::new("bad", false)), ..FakeGuest::default() };
    guest.deliver(BrowserLoadEvent::NativeReject("ERR_INVALID_URL (-300) loading 'bad'".to_owned()));
    assert_eq!(guest.outcome(), "Error: ERR_INVALID_URL (-300) loading 'bad'");
    assert!(!guest.observed());

    let mut destroyed = FakeGuest::default();
    destroyed.load_browser_url(NEW);
    destroyed.deliver(BrowserLoadEvent::Destroyed);
    assert_eq!(destroyed.outcome(), format!("Error: ERR_FAILED (-2) loading '{NEW}'"));
}
