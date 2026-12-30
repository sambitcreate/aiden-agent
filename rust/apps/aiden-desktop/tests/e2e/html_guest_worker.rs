//! Rust-only e2e (no TS spec twin; `HtmlArtifactIframe` in renderer/components/html-artifact-frame.tsx
//! is a DOM iframe: mounting it never blocks the renderer on another process, a failed one does
//! not stop other visuals, and a reload recovers it).
//!
//! An engine stand-in whose guest page creation blocks or fails on demand proves the desktop
//! keeps those properties: the window keeps running while a guest page is being opened (the
//! frame shows its loading well), one visual's failure shows React's preview error for that
//! visual only, and after the engine process restarts every visual on screen is opened again.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::types::{BrowserSnapshot, BrowserTab};
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, json};

type EngineResult<T> = Result<T, BrowserEngineError>;

/// A browser engine whose `create_offline_page` waits for [`GuestEngine::release`] (at most 5 s)
/// and fails while `fail_next` is above zero.
#[derive(Default)]
struct GuestEngine {
    released: Mutex<bool>,
    wake: Condvar,
    in_create: AtomicBool,
    attempts: AtomicUsize,
    fail_next: AtomicUsize,
    generation: AtomicU64,
    /// Device pixels for each CSS px that the window asked for, resize after resize.
    scales: Mutex<Vec<f32>>,
}

impl GuestEngine {
    fn release(&self) {
        *self.released.lock().expect("gate") = true;
        self.wake.notify_all();
    }
}

impl BrowserEngine for GuestEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _action: UserAction,
        _workspace_id: &str,
        _tab_id: &str,
        _profile_id: &str,
        _url: Option<&str>,
    ) -> EngineResult<EnginePageInfo> {
        Err(BrowserEngineError::CommandFailed("not a browser".to_owned()))
    }
    fn navigate(&self, _tab_id: &str, _url: &str) -> EngineResult<EnginePageInfo> {
        Err(BrowserEngineError::CommandFailed("not a browser".to_owned()))
    }
    fn reload(&self, _tab_id: &str, _ignore_cache: bool) -> EngineResult<EnginePageInfo> {
        Err(BrowserEngineError::CommandFailed("not a browser".to_owned()))
    }
    fn go_back(&self, _tab_id: &str) -> EngineResult<EnginePageInfo> {
        Err(BrowserEngineError::CommandFailed("not a browser".to_owned()))
    }
    fn go_forward(&self, _tab_id: &str) -> EngineResult<EnginePageInfo> {
        Err(BrowserEngineError::CommandFailed("not a browser".to_owned()))
    }
    fn close_page(&self, _tab_id: &str) -> EngineResult<()> {
        Ok(())
    }
    fn snapshot(&self, _tab_id: &str, _tab: &BrowserTab, _include_image: bool) -> EngineResult<BrowserSnapshot> {
        Err(BrowserEngineError::CommandFailed("not a browser".to_owned()))
    }
    fn interact(&self, _tab_id: &str, _action: &str, _args: serde_json::Value) -> EngineResult<serde_json::Value> {
        Ok(serde_json::json!({}))
    }
    fn create_guest_page(&self, _page: &aiden_browser::guest_page::GuestPage) -> EngineResult<()> {
        self.in_create.store(true, Ordering::SeqCst);
        let released = self.released.lock().expect("gate");
        drop(self.wake.wait_timeout_while(released, Duration::from_secs(5), |open| !*open).expect("gate"));
        self.attempts.fetch_add(1, Ordering::SeqCst);
        self.in_create.store(false, Ordering::SeqCst);
        if self.fail_next.load(Ordering::SeqCst) > 0 {
            self.fail_next.fetch_sub(1, Ordering::SeqCst);
            return Err(BrowserEngineError::ProcessCrashed("EOF reading sidecar response".to_owned()));
        }
        Ok(())
    }
    fn resize(&self, _tab_id: &str, _width: f32, _height: f32, scale: f32) -> EngineResult<()> {
        self.scales.lock().expect("scales").push(scale);
        Ok(())
    }
    fn process_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }
}

const HTML: &str = r#"<div style="padding:12px"><h2 style="margin:0">Weekly total</h2><p>1,460 users</p></div>"#;

fn render_artifact(title: &str) -> ScriptedCall {
    let mut args = Object::new();
    args.insert("title", json!(title));
    args.insert("html", json!(HTML));
    ScriptedCall { name: "render_artifact".to_owned(), arguments: args }
}

fn launch_with(engine: &Arc<GuestEngine>) -> AppHarness {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let engine: Arc<dyn BrowserEngine> = Arc::clone(engine) as Arc<dyn BrowserEngine>;
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app
}

fn show_visuals(app: &mut AppHarness, titles: &[&str]) {
    let prompt = format!("Guest worker scenario: draw {}.", titles.join(" and "));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.clone(),
            calls: titles.iter().map(|t| render_artifact(t)).collect(),
            final_text: "The visuals are drawn.".to_owned(),
        })
        .expect("enqueue the visuals");
    app.send(&prompt);
    app.wait_for_reply("The visuals are drawn.");
}

/// The mounted frame's owner (media id) for the visual titled `title`.
fn media_of(app: &mut AppHarness, title: &str) -> String {
    let mut found = None;
    app.h.update(|s, _| {
        found = s.transcript_ui.html_frames.frames.iter().find(|(_, f)| f.title == title).map(|(m, _)| m.clone());
    });
    found.unwrap_or_else(|| panic!("a mounted {title} frame"))
}

#[test]
fn the_window_keeps_running_while_a_guest_page_opens_and_shows_its_loading_well() {
    let engine = Arc::new(GuestEngine::default());
    let mut app = launch_with(&engine);
    show_visuals(&mut app, &["Weekly total"]);
    // The engine is still opening the page (it boots on the first one) and the window still runs.
    app.wait_until("the guest page is being opened while the window runs", |_| engine.in_create.load(Ordering::SeqCst));
    let media = media_of(&mut app, "Weekly total");
    assert!(app.h.state().html_guests.opening(&media));
    assert_eq!(app.h.state().html_guests.tab_id(&media), None);
    app.wait_until("the loading well", |a| a.has_text_containing("Loading visualization"));
    assert!(engine.in_create.load(Ordering::SeqCst), "still opening while the window drew its loading well");

    engine.release();
    app.wait_until("the guest tab is attached", |a| a.h.state().html_guests.tab_id(&media).is_some());
    assert!(!app.h.state().html_guests.opening(&media));
    assert!(app.role("document", "Weekly total").is_some());
    assert_eq!(engine.attempts.load(Ordering::SeqCst), 1);
}

#[test]
fn one_failed_guest_page_does_not_disable_other_visuals_and_an_engine_restart_reopens_them() {
    let engine = Arc::new(GuestEngine::default());
    engine.release();
    engine.fail_next.store(1, Ordering::SeqCst);
    let mut app = launch_with(&engine);
    show_visuals(&mut app, &["First total", "Second total"]);
    let (first, second) = (media_of(&mut app, "First total"), media_of(&mut app, "Second total"));
    app.wait_until("both guest pages were tried", |_| engine.attempts.load(Ordering::SeqCst) == 2);
    app.wait_until("one visual opened and one failed", |a| {
        let guests = &a.h.state().html_guests;
        [&first, &second].iter().all(|m| guests.tab_id(m).is_some() || guests.failure(m).is_some())
    });
    let (failed, live) = {
        let guests = &app.h.state().html_guests;
        if guests.failure(&first).is_some() { (first.clone(), second.clone()) } else { (second.clone(), first.clone()) }
    };
    {
        let state = app.h.state();
        assert_eq!(state.html_guests.error(), None, "a transient failure does not disable every visual");
        assert!(state.html_guests.tab_id(&live).is_some(), "the other visual still opened");
        assert_eq!(state.html_guests.tab_id(&failed), None);
        assert!(state.html_guests.failure(&failed).is_some_and(|m| m.contains("EOF reading sidecar response")));
    }
    app.wait_until("the failed visual shows React's preview error", |a| {
        a.has_text_containing("Could not load this visualization.")
    });
    // Nothing retries in a loop while the engine is the same process.
    for _ in 0..20 {
        app.pump();
    }
    assert_eq!(engine.attempts.load(Ordering::SeqCst), 2);

    // The engine process restarts (a crash, or it was ended): every visual on screen opens again.
    engine.generation.fetch_add(1, Ordering::SeqCst);
    app.wait_until("both visuals open in the new engine process", |a| {
        let guests = &a.h.state().html_guests;
        guests.tab_id(&first).is_some() && guests.tab_id(&second).is_some()
    });
    assert_eq!(engine.attempts.load(Ordering::SeqCst), 4, "the live tab and the failed one were both re-created");
    assert_eq!(app.h.state().html_guests.failure(&failed), None);
    assert!(!app.has_text_containing("Could not load this visualization."));
}

/// Chromium draws an iframe at the window's own pixels, also after the window moves to another screen
/// or is zoomed.
#[test]
fn a_visual_is_drawn_at_the_pixels_of_the_window_it_is_in() {
    let engine = Arc::new(GuestEngine::default());
    engine.release();
    let mut app = launch_with(&engine);
    show_visuals(&mut app, &["Weekly total"]);
    let media = media_of(&mut app, "Weekly total");
    app.wait_until("the guest tab is attached", |a| a.h.state().html_guests.tab_id(&media).is_some());
    let last = |engine: &GuestEngine| engine.scales.lock().expect("scales").last().copied();
    assert!(last(&engine).is_none_or(|scale| scale == 1.0));

    let viewport = app.h.viewport();
    app.h.set_viewport(viewport, 2.0);
    app.wait_until("the page at two pixels for each point", |_| last(&engine) == Some(2.0));
    app.h.set_viewport(viewport, 1.0);
    app.wait_until("the page at one again", |_| last(&engine) == Some(1.0));
}
