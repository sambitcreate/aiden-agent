//! Opening the page of a live frame over an engine that answers late, loses a page, or never
//! opens one. No browser runs here: the engine is the test's.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};

use aiden_browser::design_page::{DesignPage, DesignPageKind};
use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::types::{BrowserSnapshot, BrowserTab};
use aiden_e2e::AppHarness;

use crate::design_live_routes::helpers::{frame_group, frame_id_at, origin, text_of};
use crate::design_live_styles::helpers::{on_big_stack, open_live_chat, options, place_apps, poll_until, seed_fixture};

type EngineResult<T> = Result<T, BrowserEngineError>;

fn no_tabs<T>() -> EngineResult<T> {
    Err(BrowserEngineError::CommandFailed("design pages only".to_owned()))
}

/// Answers each opening the way the test planned for it, by the frame's title.
#[derive(Default)]
struct PlannedEngine {
    /// How often the page of a title still fails to open.
    failures: Mutex<HashMap<String, usize>>,
    /// The titles that were asked for, in order.
    asked: Mutex<Vec<String>>,
    /// The title whose opening does not answer until it is taken out.
    held: Mutex<Option<String>>,
    let_go: Condvar,
}

impl PlannedEngine {
    fn asked(&self, title: &str) -> usize {
        self.asked.lock().expect("asked").iter().filter(|asked| asked.as_str() == title).count()
    }

    fn release(&self) {
        *self.held.lock().expect("held") = None;
        self.let_go.notify_all();
    }
}

impl BrowserEngine for PlannedEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn availability(&self) -> EngineResult<()> {
        Ok(())
    }
    fn create_page(&self, _: UserAction, _: &str, _: &str, _: &str, _: Option<&str>) -> EngineResult<EnginePageInfo> {
        no_tabs()
    }
    fn navigate(&self, _: &str, _: &str) -> EngineResult<EnginePageInfo> {
        no_tabs()
    }
    fn reload(&self, _: &str, _: bool) -> EngineResult<EnginePageInfo> {
        no_tabs()
    }
    fn go_back(&self, _: &str) -> EngineResult<EnginePageInfo> {
        no_tabs()
    }
    fn go_forward(&self, _: &str) -> EngineResult<EnginePageInfo> {
        no_tabs()
    }
    fn close_page(&self, _: &str) -> EngineResult<()> {
        Ok(())
    }
    fn snapshot(&self, _: &str, _: &BrowserTab, _: bool) -> EngineResult<BrowserSnapshot> {
        no_tabs()
    }
    fn interact(&self, _: &str, _: &str, _: serde_json::Value) -> EngineResult<serde_json::Value> {
        no_tabs()
    }
    fn create_design_page(&self, page: &DesignPage) -> EngineResult<()> {
        if page.kind != DesignPageKind::App {
            return Ok(());
        }
        let title = if page.src.ends_with("/pricing") { "Pricing" } else { "Home" };
        self.asked.lock().expect("asked").push(title.to_owned());
        let held = self.held.lock().expect("held");
        drop(self.let_go.wait_while(held, |held| held.as_deref() == Some(title)).expect("held"));
        match self.failures.lock().expect("failures").get_mut(title) {
            Some(left) if *left > 0 => {
                *left -= 1;
                Err(BrowserEngineError::Timeout(30_000))
            }
            _ => Ok(()),
        }
    }
}

fn launch_with(engine: &Arc<PlannedEngine>) -> AppHarness {
    let mut app = AppHarness::launch(options());
    let engine: Arc<dyn BrowserEngine> = Arc::clone(engine) as Arc<dyn BrowserEngine>;
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    seed_fixture(app.workspace_dir(), ".");
    open_live_chat(&mut app, "Page opening");
    place_apps(
        &mut app,
        &[("Home", "/"), ("Pricing", "/pricing")],
        "Opening test: put home and pricing on the canvas.",
    );
    app
}

fn has_page(app: &AppHarness, title: &str) -> bool {
    frame_group(app, title).is_some_and(|node| app.state().design_pane.pages.tab_id(&frame_id_at(&node)).is_some())
}

fn says(app: &AppHarness, title: &str, words: &str) -> bool {
    frame_group(app, title).is_some_and(|node| text_of(app, &node).contains(words))
}

/// The engine loses a page while the computer is busy. Nothing but the canvas would ask again, so
/// the frame stayed empty.
#[test]
fn a_page_the_engine_lost_is_opened_again() {
    on_big_stack(|| {
        let engine = Arc::new(PlannedEngine::default());
        engine.failures.lock().expect("failures").insert("Pricing".to_owned(), 2);
        let mut app = launch_with(&engine);
        poll_until(&mut app, 30, "both pages", |a| has_page(a, "Home") && has_page(a, "Pricing"));
        assert_eq!((engine.asked("Home"), engine.asked("Pricing")), (1, 3));
        assert!(!says(&app, "Pricing", "could not be opened"));
    });
}

/// A page that never opens is not asked for without end: its frame says so.
#[test]
fn a_page_that_never_opens_says_so_and_leaves_the_others_alone() {
    on_big_stack(|| {
        let engine = Arc::new(PlannedEngine::default());
        engine.failures.lock().expect("failures").insert("Home".to_owned(), usize::MAX);
        let mut app = launch_with(&engine);
        poll_until(&mut app, 30, "the reason", |a| says(a, "Home", "The page could not be opened."));
        poll_until(&mut app, 30, "the other page", |a| has_page(a, "Pricing"));
        assert_eq!(engine.asked("Home"), 3);
        for _ in 0..50 {
            app.pump();
        }
        assert_eq!(engine.asked("Home"), 3, "asked for once and for all");
    });
}

/// Pages open one after another. One that waited behind a slow one is still let in.
#[test]
fn a_page_that_waited_its_turn_keeps_its_admission() {
    on_big_stack(|| {
        let engine = Arc::new(PlannedEngine::default());
        *engine.held.lock().expect("held") = Some("Home".to_owned());
        let mut app = launch_with(&engine);
        poll_until(&mut app, 30, "the first opening", |_| engine.asked("Home") == 1);
        poll_until(&mut app, 30, "the second in the queue", |a| {
            format!("{:?}", a.state().design_pane.pages).contains("pages: 2")
        });
        assert_eq!(engine.asked("Pricing"), 0);
        // What time does to an admission: the registry forgets it.
        let registry = app.state().services.design.page_broker.registry().expect("the policy");
        let origin = origin(&app).expect("the app's address");
        for other in 0..32 {
            registry.expect_placement(&format!("other-{other}"), "abcdefghijklmnop", &origin);
        }
        let name = {
            let id = frame_id_at(&frame_group(&app, "Pricing").expect("the frame"));
            app.state().design_pane.shell.app_nodes[&id].iframe().expect("its iframe").name
        };
        assert!(!registry.awaits(&name), "forgotten while it waited");

        engine.release();
        poll_until(&mut app, 30, "the second page", |a| has_page(a, "Pricing"));
        assert!(registry.awaits(&name), "the page would be refused and stay blank");
    });
}

/// A dot goes a second after the person could see the frame. The page has nothing to say then, so
/// the canvas has to be drawn for that alone: the dot stayed until something else drew it.
#[test]
fn a_seen_dot_goes_from_a_canvas_whose_pages_are_quiet() {
    on_big_stack(|| {
        let engine = Arc::new(PlannedEngine::default());
        let mut app = launch_with(&engine);
        poll_until(&mut app, 30, "both pages", |a| has_page(a, "Home") && has_page(a, "Pricing"));
        app.click_button("Fit to screen");
        let id = frame_id_at(&frame_group(&app, "Home").expect("the frame"));
        let marked = |a: &AppHarness| a.state().design_pane.shell.stores.feedback.borrow().frame_feedback(&id).updated;
        let dots = |a: &AppHarness| {
            let elements = a.h.elements();
            elements
                .iter()
                .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.ends_with("-updated-dot")))
                .count()
        };
        // Until nothing else draws the window any more.
        for _ in 0..200 {
            app.pump();
        }
        let updated = id.clone();
        app.h.update(move |s, _| {
            s.design_pane.shell.stores.feedback.borrow_mut().mark_frame_updated(&updated, 1);
        });
        app.pump();
        assert_eq!((marked(&app), dots(&app)), (true, 1));

        for _ in 0..200 {
            app.pump();
            if !marked(&app) {
                break;
            }
        }
        assert!(!marked(&app), "seen for a second");
        app.pump();
        assert_eq!(dots(&app), 0, "the canvas still shows a dot that is over");
    });
}
