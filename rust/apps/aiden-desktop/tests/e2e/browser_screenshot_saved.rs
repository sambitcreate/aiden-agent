//! Rust-only: the Browser menu's "Capture screenshot" (`browser-panel.tsx`): the capture goes to
//! `save_image`'s save dialog, and only a written file shows "Screenshot saved" with its path
//! (`savedBrowserScreenshotPath(saved)`); a cancelled dialog writes nothing and shows no toast.
//! `browser-panel.test.tsx` checks this by reading the component source; here the real app runs
//! it with an in-process engine that never opens a socket.

use std::sync::Arc;

use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::types::BrowserImage;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand};
use base64::Engine as _;

struct ShotEngine {
    png: Vec<u8>,
}

fn page(url: &str) -> EnginePageInfo {
    EnginePageInfo {
        url: url.to_owned(),
        title: "Screenshot fixture".to_owned(),
        can_go_back: false,
        can_go_forward: false,
    }
}

type EngineResult<T> = Result<T, BrowserEngineError>;

impl BrowserEngine for ShotEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _a: UserAction,
        _w: &str,
        _t: &str,
        _p: &str,
        url: Option<&str>,
    ) -> EngineResult<EnginePageInfo> {
        Ok(page(url.unwrap_or("about:blank")))
    }
    fn navigate(&self, _tab_id: &str, url: &str) -> EngineResult<EnginePageInfo> {
        Ok(page(url))
    }
    fn reload(&self, _tab_id: &str, _ignore_cache: bool) -> EngineResult<EnginePageInfo> {
        Ok(page("https://screenshot.invalid/"))
    }
    fn go_back(&self, _tab_id: &str) -> EngineResult<EnginePageInfo> {
        Ok(page("https://screenshot.invalid/"))
    }
    fn go_forward(&self, _tab_id: &str) -> EngineResult<EnginePageInfo> {
        Ok(page("https://screenshot.invalid/"))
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
    fn screenshot(&self, _tab_id: &str) -> EngineResult<BrowserImage> {
        Ok(BrowserImage {
            data: base64::engine::general_purpose::STANDARD.encode(&self.png),
            mime_type: "image/png".to_owned(),
            width: 2,
            height: 2,
        })
    }
}

fn png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).expect("png");
    out.into_inner()
}

fn capture(app: &mut AppHarness) {
    app.click_role("button", "Browser menu");
    app.wait_until("the Browser menu", |a| a.role("menuitem", "Capture screenshot (\u{21e7} to record)").is_some());
    app.click_role("menuitem", "Capture screenshot (\u{21e7} to record)");
}

#[test]
fn a_captured_screenshot_is_saved_where_the_person_chooses_and_only_a_written_file_says_saved() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let bytes = png();
    let engine = Arc::new(ShotEngine { png: bytes.clone() });
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app.h.update(|s, tx| {
        s.on_browser_command(
            BrowserPanelCommand::Create { url: Some("https://screenshot.invalid/".to_owned()), profile_id: None },
            tx,
        );
    });
    app.wait_until("the browser page shows", |a| a.role("button", "Browser menu").is_some());

    // Cancel: nothing is written and nothing says saved.
    capture(&mut app);
    app.answer_file_dialog(None);
    assert!(!app.has_text("Screenshot saved"));
    assert!(app.state().composer.attachments.is_empty(), "the capture is not attached to the chat");

    let target = app.root().join("saved-shot.png");
    capture(&mut app);
    app.answer_file_dialog(Some(target.clone()));
    app.wait_until("the saved toast", |a| a.has_text("Screenshot saved"));
    assert!(app.has_text(&target.to_string_lossy()), "the toast names the written file");
    assert!(app.button("Copy image").is_some(), "the toast offers Copy image");
    assert_eq!(std::fs::read(&target).expect("the screenshot file"), bytes);
    assert!(app.state().composer.attachments.is_empty(), "the capture is not attached to the chat");
}
