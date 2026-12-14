//! port-of: tests/e2e/browser-lifecycle.spec.ts
//!
//! The crash-recovery cases. TS holds the real crash handler's `setTimeout` callbacks and emits
//! `render-process-gone` on the guest by hand (`installCrashRecoveryHarness`), then fires the held
//! callbacks one by one and counts `guest.reload()` calls. Here the app's real `BrowserService`
//! and its browser tick run against an in-process engine that reports the crash the way the CEF
//! sidecar does (a `tab_update` with `crashed`, one more `render-process-gone`) and counts its
//! reloads; the recovery timers read an injected fake clock, so "fire timer N" is "advance the
//! clock to timer N's delay and let the app tick". A superseded timer has nothing left to fire,
//! which is TS's `tab.crashTimer !== timer` fence. The page is a plain tab, not `open_file`: the
//! recovery never depends on where the page came from.
//! Other cases of this file are excluded per case in the ledger with their reasons.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_browser::crash_recovery::{BROWSER_CRASH_RELOAD, BROWSER_CRASH_RESTORING};
use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, EnginePageUpdate, UserAction};
use aiden_core::FakeClock;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand};

const FIXTURE: &str = "https://recovery.invalid/recovery.html";

#[derive(Default)]
struct PageState {
    url: String,
    crashed: bool,
    crashes: u64,
    seq: u64,
    navigations: u64,
    committed: u64,
}

/// An engine that never opens a socket: it commits every navigation at once, reports a crash
/// when the test asks, and counts `reload` (TS's `guest.reload` spy).
#[derive(Default)]
struct CrashEngine {
    pages: Mutex<HashMap<String, PageState>>,
    reloads: Mutex<usize>,
}

impl CrashEngine {
    fn info(url: &str) -> EnginePageInfo {
        EnginePageInfo {
            url: url.to_owned(),
            title: "Recovery fixture".to_owned(),
            can_go_back: false,
            can_go_forward: false,
        }
    }

    fn commit(&self, tab_id: &str, url: &str) -> EnginePageInfo {
        let mut pages = self.pages.lock().expect("pages");
        let page = pages.entry(tab_id.to_owned()).or_default();
        page.url = url.to_owned();
        page.crashed = false;
        page.seq += 1;
        page.navigations += 1;
        page.committed += 1;
        Self::info(url)
    }

    /// `guest.emit("render-process-gone", …, { reason: "crashed" })` with `isCrashed() === true`.
    fn crash(&self, tab_id: &str) {
        let mut pages = self.pages.lock().expect("pages");
        let page = pages.get_mut(tab_id).expect("the page");
        page.crashed = true;
        page.crashes += 1;
        page.seq += 1;
    }

    fn reloads(&self) -> usize {
        *self.reloads.lock().expect("reloads")
    }
}

type EngineResult<T> = Result<T, BrowserEngineError>;

impl BrowserEngine for CrashEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _action: UserAction,
        _workspace_id: &str,
        tab_id: &str,
        _profile_id: &str,
        url: Option<&str>,
    ) -> EngineResult<EnginePageInfo> {
        Ok(self.commit(tab_id, url.unwrap_or("about:blank")))
    }
    fn navigate(&self, tab_id: &str, url: &str) -> EngineResult<EnginePageInfo> {
        Ok(self.commit(tab_id, url))
    }
    fn reload(&self, tab_id: &str, _ignore_cache: bool) -> EngineResult<EnginePageInfo> {
        *self.reloads.lock().expect("reloads") += 1;
        let url = self.pages.lock().expect("pages").get(tab_id).map(|p| p.url.clone()).unwrap_or_default();
        Ok(self.commit(tab_id, &url))
    }
    fn go_back(&self, tab_id: &str) -> EngineResult<EnginePageInfo> {
        Ok(Self::info(&self.pages.lock().expect("pages").get(tab_id).map(|p| p.url.clone()).unwrap_or_default()))
    }
    fn go_forward(&self, tab_id: &str) -> EngineResult<EnginePageInfo> {
        self.go_back(tab_id)
    }
    fn close_page(&self, tab_id: &str) -> EngineResult<()> {
        self.pages.lock().expect("pages").remove(tab_id);
        Ok(())
    }
    fn snapshot(
        &self,
        _tab_id: &str,
        tab: &aiden_browser::types::BrowserTab,
        _include_image: bool,
    ) -> EngineResult<aiden_browser::types::BrowserSnapshot> {
        Ok(aiden_browser::types::BrowserSnapshot {
            tab: tab.clone(),
            text: tab.title.clone(),
            elements: Vec::new(),
            image: None,
            image_note: None,
            diagnostics: Vec::new(),
            accessibility_tree: None,
            console_entries: None,
            network_entries: None,
            action_timeline: None,
        })
    }
    fn interact(&self, _tab_id: &str, _action: &str, _args: serde_json::Value) -> EngineResult<serde_json::Value> {
        Ok(serde_json::json!({}))
    }
    fn latest_page_update(&self, tab_id: &str) -> Option<EnginePageUpdate> {
        let pages = self.pages.lock().expect("pages");
        let page = pages.get(tab_id)?;
        Some(EnginePageUpdate {
            info: Self::info(&page.url),
            loading: false,
            error: None,
            crashed: page.crashed,
            crashes: page.crashes,
            seq: page.seq,
            navigation_sequence: page.navigations,
            committed_navigation: page.committed,
        })
    }
}

/// `installCrashRecoveryHarness`: the app, the engine and the fake timer clock.
struct Recovery {
    app: AppHarness,
    engine: Arc<CrashEngine>,
    clock: FakeClock,
    ws: String,
    /// Timers the crash handler scheduled so far (`callbacks.length`).
    timers: usize,
    /// When each scheduled timer is due, on the fake clock (ms).
    due: Vec<u64>,
    elapsed: u64,
}

impl Recovery {
    fn launch() -> Self {
        let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
        app.finish_lm_studio_onboarding();
        let engine = Arc::new(CrashEngine::default());
        let clock = FakeClock::new(1_000_000);
        let (installed, timers): (Arc<dyn BrowserEngine>, Arc<dyn aiden_core::Clock>) =
            (engine.clone(), Arc::new(clock.clone()));
        app.h.update(move |s, _| {
            s.services.browser.set_engine_for_tests(installed);
            s.services.browser.set_crash_recovery_clock(timers);
        });
        let ws = app.h.state().active_browser_workspace_id();
        Self { app, engine, clock, ws, timers: 0, due: Vec::new(), elapsed: 0 }
    }

    fn open(&mut self) -> String {
        self.app.h.update(|s, tx| {
            s.on_browser_command(BrowserPanelCommand::Create { url: Some(FIXTURE.to_owned()), profile_id: None }, tx);
        });
        let ws = self.ws.clone();
        self.app.wait_until("the page opens", move |a| {
            let state = a.h.state().services.browser.get_state(&ws);
            state.tabs.iter().any(|t| Some(&t.id) == state.active_tab_id.as_ref() && t.url == FIXTURE)
        });
        let tab_id = self.app.h.state().services.browser.get_state(&self.ws).active_tab_id.expect("the tab");
        // The document committed (`did-navigate`): no pending navigation is left to retry.
        let ws = self.ws.clone();
        self.app.h.update(move |s, _| {
            if let Some(state) = s.services.browser.apply_engine_page_updates(&ws) {
                s.accept_browser_snapshot(state);
            }
        });
        tab_id
    }

    fn tab(&self, tab_id: &str) -> Option<aiden_browser::types::BrowserTab> {
        self.app.h.state().services.browser.get_state(&self.ws).tabs.into_iter().find(|t| t.id == tab_id)
    }

    /// `harness.crash()`: the crash reaches the service synchronously; returns `callbacks.length`.
    fn crash(&mut self, tab_id: &str) -> usize {
        self.engine.crash(tab_id);
        let ws = self.ws.clone();
        self.app.h.update(move |s, _| {
            if let Some(state) = s.services.browser.apply_engine_page_updates(&ws) {
                s.accept_browser_snapshot(state);
            }
        });
        let tab = self.tab(tab_id).expect("the crashed tab");
        assert!(tab.crashed, "the tab shows the crash");
        if tab.error.as_deref() == Some(BROWSER_CRASH_RESTORING) {
            // `[300, 1000, 2000][tab.crashTimes.length - 1]`
            let delay = [300, 1000, 2000][self.timers];
            self.due.push(self.elapsed + delay);
            self.timers += 1;
        }
        self.timers
    }

    /// `harness.fire(index)`: run timer `index`'s callback (its time comes, the app ticks);
    /// returns the reloads so far.
    fn fire(&mut self, index: usize) -> usize {
        let due = self.due[index];
        if due > self.elapsed {
            self.clock.advance(due - self.elapsed);
            self.elapsed = due;
        }
        for _ in 0..4 {
            self.app.pump();
        }
        self.engine.reloads()
    }
}

/// ts: superseded browser crash recovery cannot reload a new page or override user control
#[test]
fn superseded_browser_crash_recovery_cannot_reload_a_new_page_or_override_user_control() {
    let mut r = Recovery::launch();
    for action in ["navigate", "reload", "stop", "close"] {
        let tab_id = r.open();
        r.timers = 0;
        r.due.clear();
        assert_eq!(r.crash(&tab_id), 1, "{action}");
        let id = tab_id.clone();
        r.app.h.update(move |s, tx| {
            let command = match action {
                "navigate" => BrowserPanelCommand::Navigate { tab_id: id, url: "about:blank".to_owned() },
                "reload" => BrowserPanelCommand::Reload { tab_id: id, ignore_cache: false },
                "stop" => BrowserPanelCommand::Stop { tab_id: id },
                _ => BrowserPanelCommand::Close { tab_id: id },
            };
            s.on_browser_command(command, tx);
        });
        r.app.pump();
        if action == "stop" {
            let tab = r.tab(&tab_id).expect("the stopped tab");
            assert!(tab.crashed, "stop leaves the crash showing");
            assert_eq!(tab.error.as_deref(), Some(BROWSER_CRASH_RELOAD));
        }
        let before = r.engine.reloads();
        assert_eq!(r.fire(0), before, "{action}");
        if action != "close" {
            let id = tab_id.clone();
            r.app.h.update(move |s, tx| s.on_browser_command(BrowserPanelCommand::Close { tab_id: id }, tx));
            r.app.pump();
        }
    }
}

/// ts: browser crash recovery has one current retry and respects the crash limit
#[test]
fn browser_crash_recovery_has_one_current_retry_and_respects_the_crash_limit() {
    let mut r = Recovery::launch();
    let tab_id = r.open();
    r.crash(&tab_id);
    r.crash(&tab_id);
    let stale = r.fire(0);
    // `unrelatedNavigation()`: an in-place main-frame navigation and a subframe navigation do not
    // reach the service as main-frame navigations; the engine reports nothing new.
    let current = r.fire(1);
    let duplicate = r.fire(1);
    r.crash(&tab_id);
    let timers_at_limit = r.crash(&tab_id);
    let exhausted = r.fire(2);
    assert_eq!(
        (stale, current, duplicate, timers_at_limit, exhausted),
        (0, 1, 1, 3, 1),
        "{{ stale, current, duplicate, timersAtLimit, exhausted }}"
    );
}
