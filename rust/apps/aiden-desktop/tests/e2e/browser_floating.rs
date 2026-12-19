//! Rust-only: the browser floating over chat through the real app (no TS e2e covers it; the TS
//! unit `browser-floating-layout.test.ts` and the `browser-panel.test.tsx` floating case are its
//! specs). The Browser menu's "Float browser over chat" moves the page into
//! `BrowserFloatingFrame` over the transcript (`useFloatingContainerBounds`: below the toolbar,
//! above the composer), the header moves it, and "Return browser to Environment" docks it back
//! into the Environment's Browser tab. An in-process engine that never opens a socket.

use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand};

#[derive(Default)]
pub(crate) struct OfflineEngine;

fn page(url: &str) -> aiden_browser::engine::EnginePageInfo {
    aiden_browser::engine::EnginePageInfo {
        url: url.to_owned(),
        title: "Floating fixture".to_owned(),
        can_go_back: false,
        can_go_forward: false,
    }
}

type EngineResult<T> = Result<T, aiden_browser::engine::BrowserEngineError>;

impl aiden_browser::engine::BrowserEngine for OfflineEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _action: aiden_browser::engine::UserAction,
        _workspace_id: &str,
        _tab_id: &str,
        _profile_id: &str,
        url: Option<&str>,
    ) -> EngineResult<aiden_browser::engine::EnginePageInfo> {
        Ok(page(url.unwrap_or("about:blank")))
    }
    fn navigate(&self, _tab_id: &str, url: &str) -> EngineResult<aiden_browser::engine::EnginePageInfo> {
        Ok(page(url))
    }
    fn reload(&self, _tab_id: &str, _ignore_cache: bool) -> EngineResult<aiden_browser::engine::EnginePageInfo> {
        Ok(page("https://floating.invalid/"))
    }
    fn go_back(&self, _tab_id: &str) -> EngineResult<aiden_browser::engine::EnginePageInfo> {
        Ok(page("https://floating.invalid/"))
    }
    fn go_forward(&self, _tab_id: &str) -> EngineResult<aiden_browser::engine::EnginePageInfo> {
        Ok(page("https://floating.invalid/"))
    }
    fn close_page(&self, _tab_id: &str) -> EngineResult<()> {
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
}

fn active_floating(app: &AppHarness) -> bool {
    let ws = app.h.state().active_browser_workspace_id();
    let state = app.h.state().services.browser.get_state(&ws);
    state.tabs.iter().any(|t| Some(&t.id) == state.active_tab_id.as_ref() && t.floating)
}

#[test]
fn the_browser_floats_over_chat_moves_with_its_header_and_returns_to_the_environment() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| s.services.browser.set_engine_for_tests(std::sync::Arc::new(OfflineEngine)));
    app.h.update(|s, tx| {
        s.on_browser_command(
            BrowserPanelCommand::Create { url: Some("https://floating.invalid/".to_owned()), profile_id: None },
            tx,
        );
    });
    app.wait_until("the browser page shows", |a| a.role("button", "Browser menu").is_some());

    app.click_role("button", "Browser menu");
    app.wait_until("the Browser menu", |a| a.role("menuitem", "Float browser over chat").is_some());
    app.click_role("menuitem", "Float browser over chat");
    app.wait_until("the floating frame", |a| a.role("region", "Floating browser preview").is_some());
    assert!(active_floating(&app), "the tab floats");
    assert!(app.has_text("Browser is floating over chat"), "the Environment says where the page went");

    // Inside the chat area: below the transcript toolbar's top band, above the composer.
    let frame = app.role("region", "Floating browser preview").expect("frame");
    let [fx, fy, fw, fh] = frame.info.rect;
    let composer = app.h.by_key("chat-footer-column").expect("composer inset");
    assert!(
        fy + fh <= composer.info.rect[1] - 11.5,
        "above the composer: {:?} vs {:?}",
        frame.info.rect,
        composer.info.rect
    );
    // A draft has no transcript scrollport: the chat area itself bounds the frame.
    let scroll = app
        .h
        .by_key(aiden_feature_transcript::list::SCROLL_KEY)
        .or_else(|| app.h.by_key("chat-workspace-body"))
        .expect("chat area");
    assert!(fx >= scroll.info.rect[0] + 11.5 && fx + fw <= scroll.info.rect[0] + scroll.info.rect[2] - 11.5);
    // The page chrome moved into the frame.
    let address = app.h.by_name("Search or enter URL").expect("address bar");
    let (ax, ay) = address.center();
    assert!(ax > fx && ax < fx + fw && ay > fy && ay < fy + fh, "the address bar is inside the frame");

    // Arrow keys on the header move it (the keyboard form of the pointer drag).
    let header = app.role("toolbar", "Move floating browser").expect("header");
    app.h.focus(header.key());
    assert_eq!(app.h.focused().as_deref(), Some(header.key()), "the move handle takes focus");
    let start = app.role("region", "Floating browser preview").expect("frame").info.rect;
    app.press("Shift+ArrowLeft");
    // Layout eases toward the new position; wait for it to land.
    app.wait_until("the frame moves 40 left", |a| {
        a.role("region", "Floating browser preview").is_some_and(|f| (f.info.rect[0] - (start[0] - 40.0)).abs() < 1.0)
    });
    let moved = app.role("region", "Floating browser preview").expect("frame").info.rect;
    assert!((moved[0] - (start[0] - 40.0)).abs() < 1.0, "{start:?} -> {moved:?} in {:?}", scroll.info.rect);
    assert_eq!(moved[1], start[1]);

    app.click_role("button", "Return browser to Environment");
    app.wait_until("the frame closes", |a| a.role("region", "Floating browser preview").is_none());
    assert!(!active_floating(&app));
    assert!(!app.has_text("Browser is floating over chat"));
    assert!(app.h.by_name("Search or enter URL").is_some(), "the page is back in the Environment's Browser tab");
}
