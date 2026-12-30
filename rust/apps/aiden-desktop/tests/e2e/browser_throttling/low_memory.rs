//! The running app asks the computer about its memory and closes an idle tab's page sooner when
//! there is little (`main/services/browser/idle-lifecycle.ts`, v0.75.0).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::residency::{ResidencyStep, TabResidency};
use aiden_browser::types::{BrowserSnapshot, BrowserTab};
use aiden_core::FakeClock;
use aiden_e2e::{AppHarness, Options};

type Answer<T> = Result<T, BrowserEngineError>;

/// An engine without Chromium that freezes and closes pages when asked.
struct Pages;

fn page(url: &str) -> EnginePageInfo {
    EnginePageInfo { url: url.to_owned(), title: "Idle".to_owned(), can_go_back: false, can_go_forward: false }
}

fn unused<T>() -> Answer<T> {
    Err(BrowserEngineError::CommandFailed("unused".to_owned()))
}

impl BrowserEngine for Pages {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(&self, _: UserAction, _: &str, _: &str, _: &str, url: Option<&str>) -> Answer<EnginePageInfo> {
        Ok(page(url.unwrap_or("about:blank")))
    }
    fn navigate(&self, _: &str, url: &str) -> Answer<EnginePageInfo> {
        Ok(page(url))
    }
    fn reload(&self, _: &str, _: bool) -> Answer<EnginePageInfo> {
        unused()
    }
    fn go_back(&self, _: &str) -> Answer<EnginePageInfo> {
        unused()
    }
    fn go_forward(&self, _: &str) -> Answer<EnginePageInfo> {
        unused()
    }
    fn close_page(&self, _: &str) -> Answer<()> {
        Ok(())
    }
    fn snapshot(&self, _: &str, _: &BrowserTab, _: bool) -> Answer<BrowserSnapshot> {
        unused()
    }
    fn interact(&self, _: &str, _: &str, _: serde_json::Value) -> Answer<serde_json::Value> {
        unused()
    }
    fn tab_step(&self, _: &str, _: ResidencyStep) -> Answer<Vec<String>> {
        Ok(Vec::new())
    }
}

#[test]
fn an_idle_tab_sleeps_after_five_minutes_when_the_computer_is_short_of_memory() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let (clock, asked) = (FakeClock::new(0), Arc::new(AtomicUsize::new(0)));
    let ws = app.state().active_browser_workspace_id();
    let service = Arc::clone(&app.state().services.browser);
    service.set_engine_for_tests(Arc::new(Pages));
    service.set_residency_clock(Arc::new(clock.clone()));
    let count = Arc::clone(&asked);
    service.set_memory_probe(move || {
        count.fetch_add(1, Ordering::SeqCst);
        true
    });
    let opened = service.create_tab(UserAction::explicit(), &ws, Some("https://idle.invalid/"), None, None, false);
    let tab = opened.expect("open a tab").tab_id.expect("tab id");

    // The app looks at its tabs by itself; only their clock is moved here.
    let idle_until = |app: &mut AppHarness, minutes: u64, what: &str, done: &dyn Fn() -> bool| {
        for _ in 0..minutes * 6 {
            clock.advance(10_000);
            app.advance_clock(1_000);
        }
        app.wait_until(what, |_| {
            clock.advance(1_000);
            done()
        });
    };
    let residency = || service.tab_residency(&tab);
    idle_until(&mut app, 4, "the tab to freeze", &|| matches!(residency(), TabResidency::Frozen { .. }));
    assert_eq!(asked.load(Ordering::SeqCst), 0, "nobody asks before it matters");
    idle_until(&mut app, 1, "the tab to sleep", &|| residency().is_hibernated());
    assert!(asked.load(Ordering::SeqCst) >= 1);
}
