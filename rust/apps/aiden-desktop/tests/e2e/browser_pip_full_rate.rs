//! Rust-only (no TS e2e twin): the Picture in Picture preview keeps painting an engine that
//! paints at full rate. `pip-feed.ts` paints the newest frame at most every 250 ms; the desktop
//! session keeps only the newest pushed frame, so the frame the feed chose must be painted before
//! a newer push replaces it. An in-process engine whose tab has a new frame on every read (the
//! release CEF engine's 30 fps against the preview's poll) never opens a socket.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EngineFrame, EnginePageInfo, UserAction};
use aiden_desktop::browser_pip::PipSession;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand};

/// A page that paints a new frame every time it is read.
#[derive(Default)]
struct FullRateEngine {
    frames: AtomicU64,
}

fn page(url: &str) -> EnginePageInfo {
    EnginePageInfo { url: url.to_owned(), title: "Full rate".to_owned(), can_go_back: false, can_go_forward: false }
}

impl BrowserEngine for FullRateEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _action: UserAction,
        _workspace_id: &str,
        _tab_id: &str,
        _profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(url.unwrap_or("about:blank")))
    }
    fn navigate(&self, _tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(url))
    }
    fn reload(&self, _tab_id: &str, _ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page("https://full-rate.invalid/"))
    }
    fn go_back(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page("https://full-rate.invalid/"))
    }
    fn go_forward(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page("https://full-rate.invalid/"))
    }
    fn close_page(&self, _tab_id: &str) -> Result<(), BrowserEngineError> {
        Ok(())
    }
    fn snapshot(
        &self,
        _tab_id: &str,
        tab: &aiden_browser::types::BrowserTab,
        _include_image: bool,
    ) -> Result<aiden_browser::types::BrowserSnapshot, BrowserEngineError> {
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
    fn interact(
        &self,
        _tab_id: &str,
        _action: &str,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, BrowserEngineError> {
        Ok(serde_json::json!({}))
    }
    fn latest_frame(&self, _tab_id: &str) -> Option<EngineFrame> {
        let frame_id = self.frames.fetch_add(1, Ordering::SeqCst) + 1;
        Some(EngineFrame { width: 4, height: 4, frame_id, bgra: vec![255; 4 * 4 * 4] })
    }
    fn latest_frame_if_changed(&self, tab_id: &str, last_frame_id: Option<u64>) -> Option<EngineFrame> {
        self.latest_frame(tab_id).filter(|frame| Some(frame.frame_id) != last_frame_id)
    }
}

#[test]
fn a_preview_of_a_page_painting_at_full_rate_paints_every_quarter_second() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = Arc::new(FullRateEngine::default());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app.h.update(move |s, tx| {
        s.on_browser_command(
            BrowserPanelCommand::Create { url: Some("https://full-rate.invalid/".to_owned()), profile_id: None },
            tx,
        );
    });
    app.wait_until("the browser page shows", |a| a.role("button", "Browser menu").is_some());
    let ws = app.h.state().active_browser_workspace_id();
    let tab = app.h.state().services.browser.get_state(&ws).active_tab_id.expect("an active tab");
    let pip_tab = tab.clone();
    app.h.update(move |s, _| aiden_desktop::browser_pip::picture_in_picture(s, &pip_tab, true));
    let session: Arc<Mutex<PipSession>> =
        app.h.state().browser_pips.session(&tab).expect("Picture in Picture opens its window");
    let mut s = session.lock().unwrap_or_else(PoisonError::into_inner);
    let start = s.painted().1;
    // One second of the window's poll, every step seeing a newer frame than the last.
    let mut now = 1_000_000;
    for _ in 0..=62 {
        s.step_at(true, now);
        now += 16;
    }
    let paints = s.painted().1 - start;
    // 250 ms apart over 1 s: at 0, 256, 512, 768 and 1008 ms (the feed waits whole steps).
    assert!((4..=5).contains(&paints), "the preview paints the newest frame every 250 ms ({paints})");
}
