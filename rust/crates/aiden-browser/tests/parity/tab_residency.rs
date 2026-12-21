//! Rust-only: hidden browser tabs freeze and hibernate, whatever goes on in a tab stops that, a
//! hibernated tab comes back as it was, and no background-throttling lease outlives its operation.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_browser::background_throttling::{
    BackgroundThrottlingTarget, BrowserBackgroundThrottling, ThrottlingAbortSignal,
};
use aiden_browser::bot_workspaces::{forget_bot_browser_workspace, register_bot_browser_workspace};
use aiden_browser::engine::{
    BrowserEngine, BrowserEngineError, BrowserHistoryStep, BrowserPopupOutcome, BrowserService, EnginePageInfo,
    EnginePageUpdate, EnginePopup, TabStep, UserAction,
};
use aiden_browser::residency::{ResidencyBlocker, ResidencyStep, TabResidency};
use aiden_browser::tools::BrowserAbortSignal;
use aiden_browser::types::{BrowserAppearance, BrowserHoldReason, BrowserSnapshot, BrowserTab, BrowserViewport};
use aiden_core::FakeClock;

const WS: &str = "ws";
const PAGE: &str = "https://example.com/article";

/// An engine that opens every page at once and writes down what it is asked.
#[derive(Default)]
struct Pages {
    stopped: AtomicBool,
    offline: AtomicBool,
    calls: Mutex<Vec<String>>,
    /// What it answers a freeze or hibernation with.
    refuses: Mutex<Vec<String>>,
    updates: Mutex<HashMap<String, EnginePageUpdate>>,
    popups: Mutex<Vec<EnginePopup>>,
    /// Aborted the moment a tab's throttling is lifted.
    abort_on_lift: Mutex<Option<BrowserAbortSignal>>,
}

impl Pages {
    fn note(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }

    fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

fn page(url: &str) -> EnginePageInfo {
    EnginePageInfo { url: url.to_owned(), title: "Article".to_owned(), can_go_back: false, can_go_forward: false }
}

impl BrowserEngine for Pages {
    fn is_running(&self) -> bool {
        !self.stopped.load(Ordering::SeqCst)
    }
    fn create_page(
        &self,
        _action: UserAction,
        _workspace_id: &str,
        _tab_id: &str,
        _profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(BrowserEngineError::CommandFailed("You are offline.".to_owned()));
        }
        self.note(format!("open {}", url.unwrap_or_default()));
        Ok(page(url.unwrap_or("about:blank")))
    }
    fn navigate(&self, _tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        self.note(format!("navigate {url}"));
        Ok(page(url))
    }
    fn reload(&self, _tab_id: &str, _ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        self.note("reload".to_owned());
        Ok(page(PAGE))
    }
    fn go_back(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(PAGE))
    }
    fn go_forward(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(PAGE))
    }
    fn close_page(&self, _tab_id: &str) -> Result<(), BrowserEngineError> {
        self.note("close".to_owned());
        Ok(())
    }
    fn snapshot(
        &self,
        _tab_id: &str,
        _tab: &BrowserTab,
        _include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        self.note("snapshot".to_owned());
        Err(BrowserEngineError::CommandFailed("unused".to_owned()))
    }
    fn interact(
        &self,
        _tab_id: &str,
        _action: &str,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, BrowserEngineError> {
        Ok(serde_json::Value::Null)
    }
    fn resize(&self, _tab_id: &str, width: f32, height: f32, scale: f32) -> Result<(), BrowserEngineError> {
        self.note(format!("resize {width}x{height}@{scale}"));
        Ok(())
    }
    fn set_page_state(
        &self,
        _tab_id: &str,
        _viewport: Option<&BrowserViewport>,
        zoom: Option<f64>,
        _appearance: Option<BrowserAppearance>,
        muted: Option<bool>,
    ) -> Result<(), BrowserEngineError> {
        self.note(format!("page zoom={zoom:?} muted={muted:?}"));
        Ok(())
    }
    fn latest_page_update(&self, tab_id: &str) -> Option<EnginePageUpdate> {
        self.updates.lock().unwrap().get(tab_id).cloned()
    }
    fn take_popups(&self) -> Vec<EnginePopup> {
        std::mem::take(&mut *self.popups.lock().unwrap())
    }
    fn set_tab_scheduling(
        &self,
        _tab_id: &str,
        visible: Option<bool>,
        background_throttling: Option<bool>,
    ) -> Result<(), BrowserEngineError> {
        if background_throttling == Some(false)
            && let Some(signal) = self.abort_on_lift.lock().unwrap().take()
        {
            signal.abort("stopped");
        }
        if visible.is_some() {
            self.note(format!("visible={visible:?}"));
        }
        Ok(())
    }
    fn tab_step(&self, _tab_id: &str, step: ResidencyStep) -> Result<Vec<String>, BrowserEngineError> {
        self.note(format!("{step:?}"));
        Ok(match step {
            ResidencyStep::Freeze | ResidencyStep::Hibernate => self.refuses.lock().unwrap().clone(),
            _ => Vec::new(),
        })
    }
}

struct Fixture {
    engine: Arc<Pages>,
    service: Arc<BrowserService>,
    clock: FakeClock,
}

impl Fixture {
    fn new() -> Self {
        let engine = Arc::new(Pages::default());
        let service = Arc::new(BrowserService::new(Arc::clone(&engine) as Arc<dyn BrowserEngine>));
        let clock = FakeClock::new(0);
        service.set_residency_clock(Arc::new(clock.clone()));
        Self { engine, service, clock }
    }

    fn open_in(&self, ws: &str, url: &str, profile: Option<&str>, show: bool) -> String {
        let opened = self.service.create_tab(UserAction::explicit(), ws, Some(url), profile, None, show).unwrap();
        opened.tab_id.unwrap()
    }

    /// A tab the panel does not show.
    fn hidden_tab(&self) -> String {
        let tab = self.open_in(WS, PAGE, None, false);
        self.sweep();
        self.engine.take_calls();
        tab
    }

    fn sweep_holding(&self, held: &[(String, ResidencyBlocker)]) -> Vec<TabStep> {
        let steps = self.service.sweep_tabs(held).steps;
        for step in &steps {
            self.service.take_tab_step(step);
        }
        steps
    }

    fn sweep(&self) -> Vec<TabStep> {
        self.sweep_holding(&[])
    }

    /// Sweep every ten seconds for `minutes`.
    fn idle(&self, minutes: u64) {
        self.idle_holding(minutes, &[]);
    }

    fn idle_holding(&self, minutes: u64, held: &[(String, ResidencyBlocker)]) {
        for _ in 0..minutes * 6 {
            self.clock.advance(10_000);
            self.sweep_holding(held);
        }
    }

    fn hibernated_tab(&self) -> String {
        let tab = self.hidden_tab();
        self.idle(16);
        assert_eq!(self.service.tab_residency(&tab), TabResidency::Hibernated { failed: false });
        self.engine.take_calls();
        tab
    }

    /// The person picks the tab and the panel shows it.
    fn show(&self, id: &str) {
        self.service.select_tab(WS, id, None).unwrap();
        self.service.present_tab(WS, id, true, None, None);
    }

    fn tab(&self, id: &str) -> BrowserTab {
        self.service.get_state(WS).tabs.into_iter().find(|tab| tab.id == id).unwrap()
    }

    fn is_frozen(&self, id: &str) -> bool {
        matches!(self.service.tab_residency(id), TabResidency::Frozen { .. })
    }
}

#[test]
fn a_hidden_tab_drops_its_frame_then_freezes_then_hibernates_and_keeps_its_place() {
    let f = Fixture::new();
    let tab = f.hidden_tab();
    f.clock.advance(60_000);
    let sweep = f.service.sweep_tabs(&[]);
    assert_eq!(sweep.dropped_frames, std::slice::from_ref(&tab));
    assert_eq!(sweep.next, Some(std::time::Duration::from_secs(60)));
    f.clock.advance(60_000);
    assert_eq!(f.sweep(), [TabStep { tab_id: tab.clone(), step: ResidencyStep::Freeze }]);
    assert!(f.is_frozen(&tab));
    f.clock.advance(13 * 60_000);
    assert_eq!(f.sweep(), [TabStep { tab_id: tab.clone(), step: ResidencyStep::Hibernate }]);
    assert_eq!(f.engine.take_calls(), ["DropSnapshot", "Freeze", "Hibernate"]);
    let kept = f.tab(&tab);
    assert_eq!((kept.url.as_str(), kept.loading, kept.error), (PAGE, false, None));
}

#[test]
fn a_shown_tab_and_a_stopped_engine_are_left_alone() {
    let f = Fixture::new();
    let shown = f.open_in(WS, PAGE, None, true);
    f.idle(30);
    assert_eq!(f.service.tab_residency(&shown), TabResidency::Active);

    let f = Fixture::new();
    let hidden = f.hidden_tab();
    f.engine.stopped.store(true, Ordering::SeqCst);
    f.idle(30);
    assert!(!f.service.tab_residency(&hidden).is_hibernated());
    assert!(f.engine.take_calls().is_empty());
}

#[test]
fn showing_a_hibernated_tab_opens_its_address_as_it_was_left() {
    let f = Fixture::new();
    let tab = f.hidden_tab();
    f.service.resize_tab(&tab, 640.0, 480.0, 2.0).unwrap();
    f.service.set_zoom(WS, &tab, 1.5);
    f.service.set_muted(WS, &tab, true).unwrap();
    f.idle(16);
    // A slot that changes size meanwhile is remembered, not sent to a page that is gone.
    f.engine.take_calls();
    f.service.resize_tab(&tab, 800.0, 600.0, 2.0).unwrap();
    assert!(f.engine.take_calls().is_empty());

    f.show(&tab);
    f.engine.take_calls();
    // Without waiting for the next second.
    let steps = f.service.sweep_tabs(&[]).steps;
    assert_eq!(steps, [TabStep { tab_id: tab.clone(), step: ResidencyStep::Wake }]);
    assert!(f.tab(&tab).loading, "the tab says so while its page opens");
    assert!(f.service.take_tab_step(&steps[0]));
    assert_eq!(
        f.engine.take_calls(),
        [
            format!("open {PAGE}"),
            "resize 800x600@2".to_owned(),
            "page zoom=Some(1.5) muted=Some(true)".to_owned(),
            "visible=Some(true)".to_owned(),
        ]
    );
    assert_eq!(f.service.tab_residency(&tab), TabResidency::Active);
}

#[test]
fn a_hibernated_tab_that_cannot_open_says_why_and_waits_to_be_asked_again() {
    let f = Fixture::new();
    let tab = f.hibernated_tab();
    f.engine.offline.store(true, Ordering::SeqCst);
    f.show(&tab);
    f.sweep();
    let failed = f.tab(&tab);
    assert!(failed.error.is_some_and(|error| error.contains("You are offline.")));
    assert!(!failed.loading);
    f.idle(1);
    assert!(f.engine.take_calls().iter().all(|call| !call.starts_with("open")), "it does not retry by itself");

    f.engine.offline.store(false, Ordering::SeqCst);
    f.service.history_tab(WS, &tab, BrowserHistoryStep::Reload { ignore_cache: false }).unwrap();
    assert_eq!(f.engine.take_calls().first().map(String::as_str), Some(format!("open {PAGE}").as_str()));
    assert_eq!(f.tab(&tab).error, None);
    assert_eq!(f.service.tab_residency(&tab), TabResidency::Active);
}

#[test]
fn a_command_opens_a_hibernated_tab_before_it_reaches_the_page() {
    let f = Fixture::new();
    let tab = f.hibernated_tab();
    drop(f.service.snapshot_tab(WS, &tab, false));
    let calls = f.engine.take_calls();
    let at = |call: &str| calls.iter().position(|c| c == call).unwrap_or_else(|| panic!("no {call} in {calls:?}"));
    assert!(at(&format!("open {PAGE}")) < at("snapshot"));

    let tab = f.hibernated_tab();
    f.service.navigate_tab(WS, &tab, "https://example.com/next").unwrap();
    assert_eq!(f.engine.take_calls().last().map(String::as_str), Some("navigate https://example.com/next"));
    assert_eq!(f.service.tab_residency(&tab), TabResidency::Active);
}

#[test]
fn a_command_starts_the_idle_time_over() {
    let f = Fixture::new();
    let tab = f.hidden_tab();
    f.clock.advance(110_000);
    f.sweep();
    f.service.wake_tab(&tab, true).unwrap();
    f.clock.advance(20_000);
    f.sweep();
    f.clock.advance(100_000);
    f.sweep();
    assert!(!f.is_frozen(&tab));
}

#[test]
fn an_approval_given_before_hibernation_does_not_fit_the_page_that_replaces_it() {
    let f = Fixture::new();
    let tab = f.hidden_tab();
    let before = f.service.approval_target(WS, Some(&tab), None).unwrap();
    f.idle(16);
    f.service.wake_tab(&tab, true).unwrap();
    let after = f.service.approval_target(WS, Some(&tab), None).unwrap();
    assert_eq!(before.url, after.url);
    assert_ne!(before.document_revision, after.document_revision);
}

#[test]
fn what_a_closed_page_last_reported_never_reaches_its_tab() {
    let f = Fixture::new();
    let tab = f.hibernated_tab();
    let update = EnginePageUpdate {
        info: page("https://example.com/late"),
        loading: false,
        error: None,
        crashed: true,
        seq: 99,
        navigation_sequence: 9,
        committed_navigation: 9,
        crashes: 1,
    };
    f.engine.updates.lock().unwrap().insert(tab.clone(), update);
    f.service.apply_engine_page_updates(WS);
    let kept = f.tab(&tab);
    assert_eq!((kept.url.as_str(), kept.crashed), (PAGE, false));
}

#[test]
fn an_engine_that_sees_a_reason_keeps_the_tab_running() {
    let f = Fixture::new();
    let tab = f.hidden_tab();
    *f.engine.refuses.lock().unwrap() = vec!["audio".to_owned()];
    f.idle(30);
    assert!(matches!(f.service.tab_residency(&tab), TabResidency::Hidden { .. }));
    assert_eq!(f.service.tab_residency_blockers(&tab), [ResidencyBlocker::Audio]);
    f.engine.refuses.lock().unwrap().clear();
    f.idle(3);
    assert!(f.is_frozen(&tab));
    // A reason this version does not know keeps it frozen, never closed.
    *f.engine.refuses.lock().unwrap() = vec!["something new".to_owned()];
    f.idle(60);
    assert!(f.is_frozen(&tab));
    assert_eq!(f.service.tab_residency_blockers(&tab), [ResidencyBlocker::Unknown]);
}

#[test]
fn a_page_tool_keeps_its_tab_running_until_it_is_done() {
    let f = Fixture::new();
    let tab = f.hidden_tab();
    f.idle_holding(30, &[(tab.clone(), ResidencyBlocker::PageTool)]);
    assert!(!f.is_frozen(&tab) && !f.service.tab_residency(&tab).is_hibernated());
    f.idle(3);
    assert!(f.is_frozen(&tab));
}

#[test]
fn a_lease_keeps_a_hidden_tab_awake() {
    let f = Fixture::new();
    let tab = f.hidden_tab();
    let lease = f.service.acquire_background_lease(&tab, None);
    f.idle(30);
    assert_eq!(f.service.tab_residency(&tab), TabResidency::Active);
    drop(lease);
    f.idle(16);
    assert!(f.service.tab_residency(&tab).is_hibernated());
}

#[test]
fn private_and_bot_tabs_freeze_but_never_hibernate() {
    let f = Fixture::new();
    let private = f.open_in(WS, PAGE, Some("incognito"), false);
    register_bot_browser_workspace("residency-bot-ws", "residency-bot").unwrap();
    let bot = f.open_in("residency-bot-ws", PAGE, None, false);
    f.idle(60);
    let states = (f.is_frozen(&private), f.is_frozen(&bot));
    forget_bot_browser_workspace("residency-bot");
    assert_eq!(states, (true, true));
}

#[test]
fn a_tab_a_person_holds_for_a_bot_keeps_running() {
    let f = Fixture::new();
    register_bot_browser_workspace("residency-hold-ws", "residency-hold").unwrap();
    let tab = f.open_in("residency-hold-ws", PAGE, None, false);
    f.service.hold("residency-hold-ws", &tab, "hold", BrowserHoldReason::SignIn, false).unwrap();
    f.idle(30);
    let state = f.service.tab_residency(&tab);
    forget_bot_browser_workspace("residency-hold");
    assert!(!matches!(state, TabResidency::Frozen { .. } | TabResidency::Hibernated { .. }), "{state:?}");
}

#[test]
fn a_sign_in_and_the_page_that_opened_it_keep_running_until_it_closes() {
    let f = Fixture::new();
    let opener = f.hidden_tab();
    let url = "https://accounts.example.com/o/oauth2/auth?client_id=x".to_owned();
    f.engine.popups.lock().unwrap().push(EnginePopup { tab_id: opener.clone(), url });
    let opened = f.service.open_engine_popups();
    let [BrowserPopupOutcome::Tab { tab_id: popup, .. }] = opened.as_slice() else { panic!("{opened:?}") };
    f.service.hide_all(WS);
    // The provider sends the popup on to a page that no longer looks like a sign-in.
    f.service.navigate_tab(WS, popup, "https://example.com/welcome").unwrap();
    f.idle(30);
    for tab in [&opener, popup] {
        assert!(matches!(f.service.tab_residency(tab), TabResidency::Hidden { .. }), "{tab}");
    }
    f.service.close_tab(WS, popup).unwrap();
    f.idle(16);
    assert!(f.service.tab_residency(&opener).is_hibernated());
}

#[test]
fn an_abort_while_a_lease_starts_still_gives_it_back() {
    let f = Fixture::new();
    let tab = f.hidden_tab();
    let signal = BrowserAbortSignal::new();
    *f.engine.abort_on_lift.lock().unwrap() = Some(signal.clone());
    let release = f.service.acquire_background_lease(&tab, Some(&signal)).into_release();
    assert!(signal.is_aborted());
    assert!(f.service.background_throttling(&tab), "the aborted lease must not keep the tab unthrottled");
    release();
}

#[test]
fn a_lease_kept_past_its_guard_ends_with_its_signal() {
    let f = Fixture::new();
    let tab = f.hidden_tab();
    let signal = BrowserAbortSignal::new();
    let release = f.service.acquire_background_lease(&tab, Some(&signal)).into_release();
    assert!(!f.service.background_throttling(&tab));
    signal.abort("stopped");
    assert!(f.service.background_throttling(&tab));
    release();
    assert!(f.service.background_throttling(&tab));
}

#[test]
fn a_closed_tab_leaves_no_lease_behind() {
    let f = Fixture::new();
    let engine = Arc::clone(&f.engine);
    let before = Arc::strong_count(&engine);
    let tab = f.hidden_tab();
    let release = f.service.acquire_background_lease(&tab, None).into_release();
    f.service.close_tab(WS, &tab).unwrap();
    release();
    drop(release);
    // An operation that was still queued when the tab closed.
    drop(f.service.acquire_background_lease(&tab, None));
    assert!(f.service.background_throttling(&tab));
    assert_eq!(Arc::strong_count(&engine), before, "something still holds the closed tab's page");
}

#[test]
fn an_abort_between_the_check_and_the_listener_releases_the_lease() {
    struct Target {
        signal: ThrottlingAbortSignal,
        throttled: Arc<AtomicBool>,
    }
    impl BackgroundThrottlingTarget for Target {
        fn is_destroyed(&self) -> bool {
            false
        }
        fn set_background_throttling(&self, enabled: bool) {
            self.throttled.store(enabled, Ordering::SeqCst);
            self.signal.abort();
        }
    }
    let (signal, throttled) = (ThrottlingAbortSignal::new(), Arc::new(AtomicBool::new(true)));
    let policy = BrowserBackgroundThrottling::new(Target { signal: signal.clone(), throttled: Arc::clone(&throttled) });
    let release = policy.acquire(Some(&signal));
    assert!(throttled.load(Ordering::SeqCst));
    release();
}
