//! Rust-only: when the engine answers for a page's icon (`page_icon.rs`). An `<img>` waits for its
//! server as long as its page lives, so every end of a page has to end the wait too.

use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_browser::engine::{BrowserEngine as _, BrowserEngineError, PageIcon, SidecarBrowserEngine, UserAction};

use crate::generative_ui_containment::{Reply, Site, bundled_browser_engine};

const TAB: &str = "favicons";
const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

type Answer = Result<Vec<u8>, BrowserEngineError>;
/// How a page goes away.
type Goes = fn(&Icons);

/// A page whose site never answers for `/slow…` icons.
struct Icons {
    engine: Arc<SidecarBrowserEngine>,
    site: Site,
    asked: Receiver<String>,
    /// The site's held answers end with it.
    _held: std::sync::mpsc::Sender<()>,
}

impl Icons {
    fn open() -> Self {
        let (ask, asked) = channel();
        let (held, until) = channel::<()>();
        let (ask, until) = (Mutex::new(ask), Arc::new(Mutex::new(until)));
        let site = Site::listen(move |path, _| {
            if path.starts_with("/slow") {
                ask.lock().expect("lock").send(path.to_owned()).ok();
                until.lock().expect("lock").recv().ok();
            }
            Reply::html("<!doctype html><link rel=icon href='data:,'><p>Page</p>")
        });
        let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
        let icons = Self { engine, site, asked, _held: held };
        icons.open_page();
        icons
    }

    fn open_page(&self) {
        let url = format!("{}/", self.site.origin);
        self.engine.create_page(UserAction::explicit(), "ws", TAB, "default", Some(&url)).expect("open the page");
    }

    fn document(&self) -> u64 {
        self.engine.latest_page_update(TAB).expect("the page").committed_navigation
    }

    /// Goes to another page. After a crash `navigate` returns before that page is open.
    fn go(&self, path: &str) {
        let before = self.document();
        self.engine.navigate(TAB, &format!("{}{path}", self.site.origin)).expect("navigate");
        for _ in 0..1_000 {
            if self.document() > before {
                return;
            }
            std::thread::park_timeout(Duration::from_millis(20));
        }
        panic!("{path} did not open");
    }

    /// Asks for `url` as the open page's icon.
    fn ask(&self, url: &str) -> Receiver<Answer> {
        self.ask_as_named_by(self.document(), url)
    }

    /// Asks on a thread of its own, so that a request without an answer fails its test.
    fn ask_as_named_by(&self, document: u64, url: &str) -> Receiver<Answer> {
        let (answer, answered) = channel();
        let (engine, icon) = (Arc::clone(&self.engine), PageIcon { url: url.to_owned(), document });
        std::thread::spawn(move || answer.send(engine.favicon_image(TAB, &icon)).ok());
        answered
    }

    /// Asks for an icon the site holds back, and returns once the site was asked.
    fn ask_slow(&self, path: &str) -> Receiver<Answer> {
        let answered = self.ask(&format!("{}{path}", self.site.origin));
        assert_eq!(self.asked.recv_timeout(Duration::from_secs(20)).as_deref(), Ok(path));
        answered
    }
}

fn answer(answered: &Receiver<Answer>) -> Answer {
    answered.recv_timeout(Duration::from_secs(20)).expect("the engine answers")
}

fn assert_unanswered(answered: &Receiver<Answer>, why: &str) {
    let error = answer(answered).expect_err("no icon came");
    assert!(error.is_favicon_unanswered() && error.to_string().contains(why), "{error}");
}

#[test]
fn an_icon_whose_address_is_not_valid_is_refused() {
    let icons = Icons::open();
    let error = answer(&icons.ask("http://[1")).expect_err("not an address");
    assert!(!error.is_favicon_unanswered(), "asking again is of no use: {error}");
    icons.engine.shutdown();
}

#[test]
fn a_tab_waits_for_one_icon_only() {
    let icons = Icons::open();
    let first = icons.ask_slow("/slow-1.png");
    let second = icons.ask_slow("/slow-2.png");
    assert_unanswered(&first, "again");
    assert!(answer(&icons.ask(PNG)).expect("the picture").starts_with(b"\x89PNG"));
    assert_unanswered(&second, "again");
    icons.engine.shutdown();
}

#[test]
fn a_page_that_goes_takes_its_icon_along() {
    let icons = Icons::open();
    let gone: [(&str, Goes); 4] = [
        ("navigated", |icons| icons.go("/next")),
        ("reloaded", |icons| {
            icons.engine.interact(TAB, "evaluate", serde_json::json!({ "expression": "location.reload()" })).ok();
        }),
        ("crashed", |icons| {
            icons.engine.interact(TAB, "kill_renderers", serde_json::json!({})).expect("crash the renderer");
        }),
        ("closed", |icons| icons.engine.close_page(TAB).expect("close the page")),
    ];
    for (nth, (name, goes)) in gone.into_iter().enumerate() {
        icons.go(&format!("/page-{nth}"));
        let waiting = icons.ask_slow(&format!("/slow-{nth}.png"));
        goes(&icons);
        let error = answer(&waiting).expect_err(name);
        assert!(error.is_favicon_unanswered(), "{name}: {error}");
    }
    icons.engine.shutdown();
}

#[test]
fn an_icon_is_not_loaded_through_the_next_page() {
    let icons = Icons::open();
    let first = icons.document();
    icons.go("/next");
    assert_unanswered(&icons.ask_as_named_by(first, PNG), "ended with its page");
    answer(&icons.ask(PNG)).expect("the open page's own icon");

    icons.engine.close_page(TAB).expect("close the page");
    assert_unanswered(&icons.ask_as_named_by(first, PNG), "ended with its page");
    icons.engine.shutdown();
}
