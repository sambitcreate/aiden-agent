//! port-of: main/services/browser/chat-presentation.test.ts
//!
//! A tab's sign-in windows (`setWindowOpenHandler` and `did-create-window` in
//! main/services/browser/service.ts), in the real engine against loopback pages. The engine a test
//! starts keeps every window off the screen.

#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use aiden_browser::engine::{
    BrowserEngine as _, BrowserPopupOutcome, BrowserService, SidecarBrowserEngine, UserAction,
};
use aiden_browser::files::{BrowserFileService, BrowserFileServiceOptions, BrowserFileWorkspace};
use aiden_browser::link_routing::BrowserLinkOpening;
use serde_json::{Value, json};

use crate::dev_tools_window::{Engine, quits_cleanly};
use crate::generative_ui_containment::{Reply, Site, bundled_browser_engine};

const WS: &str = "ws";

/// `/` listens for messages; `/sign-in` answers its opener once, as a provider's last page does.
fn site() -> Site {
    Site::listen(|path, _| {
        Reply::html(match path {
            "/consent" => "<!doctype html><title>Consent</title>",
            "/form" => {
                "<!doctype html><title>Form</title>
                 <input autofocus>"
            }
            "/sign-in" => {
                "<!doctype html><title>Sign in - Provider</title><script>
                   if (window.opener) {
                     window.opener.postMessage({ token: 'signed-in', cookie: document.cookie }, location.origin);
                     window.answered = true;
                   }
                   addEventListener('message', (event) => { window.heard = event.data; });
                 </script>"
            }
            _ => {
                "<!doctype html><title>Opener</title><script>
                   document.cookie = 'session=opener';
                   window.answers = [];
                   addEventListener('message', (event) => window.answers.push(event.data));
                 </script>"
            }
        })
    })
}

struct Fixture {
    engine: Arc<SidecarBrowserEngine>,
    service: Arc<BrowserService>,
    site: Site,
}

impl Fixture {
    fn launch() -> Self {
        let engine =
            Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral().with_test_hooks());
        let service = Arc::new(BrowserService::new(Arc::clone(&engine) as Arc<_>));
        Self { engine, service, site: site() }
    }

    fn open_tab(&self) -> String {
        let url = format!("{}/", self.site.origin);
        let opened = self.service.create_tab(UserAction::explicit(), WS, Some(&url), None, None, true).expect("a tab");
        // An older bundle has no such answer and stops here, before it could show a window.
        self.engine.test_hook("test_windows", json!({})).expect("the engine keeps its windows off the screen");
        opened.tab_id.expect("its id")
    }

    fn eval(&self, tab: &str, expression: &str) -> Value {
        let answer = self.engine.interact(tab, "evaluate", json!({ "expression": expression })).expect("evaluate");
        answer.get("value").cloned().unwrap_or(Value::Null)
    }

    /// Opens `path` in a window of its own and returns the window's id.
    #[track_caller]
    fn open_window(&self, tab: &str, path: &str) -> String {
        let before = self.windows().len();
        let open = format!("window.popup = window.open('{path}', '_blank', 'width=500,height=600'); !!window.popup");
        assert_eq!(self.eval(tab, &open), json!(true), "{path} opens");
        self.until("the window is there", || self.windows().len() == before + 1);
        let id = self.windows()[before]["popupId"].as_str().expect("its id").to_owned();
        self.until("its page loads", || self.ask(&id, "document.readyState") == json!("complete"));
        id
    }

    fn windows(&self) -> Vec<Value> {
        let seen = self.engine.test_hook("test_popups", json!({})).expect("the windows");
        seen.as_array().cloned().unwrap_or_default()
    }

    fn cdp(&self, window: &str, method: &str, params: Value) -> Value {
        let call = json!({ "popupId": window, "method": method, "params": params });
        self.engine.test_hook("test_popup_cdp", call).expect(method)
    }

    /// Evaluates `expression` in the page of a window.
    fn ask(&self, window: &str, expression: &str) -> Value {
        let params = json!({ "expression": expression, "returnByValue": true, "awaitPromise": true });
        self.cdp(window, "Runtime.evaluate", params)["result"]["value"].clone()
    }

    /// A key, as the window server hands it to the window.
    fn press(&self, window: &str, key: &str, key_code: u16, command: bool) {
        let press = json!({ "popupId": window, "key": key, "keyCode": key_code, "command": command });
        self.engine.test_hook("test_popup_key", press).expect("a key");
    }

    #[track_caller]
    fn until(&self, what: &str, mut holds: impl FnMut() -> bool) {
        for _ in 0..500 {
            if holds() {
                return;
            }
            std::thread::park_timeout(Duration::from_millis(20));
        }
        panic!("{what}");
    }
}

#[test]
fn a_sign_in_window_answers_the_page_that_opened_it() {
    let f = Fixture::launch();
    let tab = f.open_tab();
    let opened =
        f.eval(&tab, "window.popup = window.open('/sign-in', 'signin', 'width=500,height=600'); !!window.popup");
    assert_eq!(opened, json!(true), "window.open gives the page its window");
    f.until("the sign-in answers its opener", || f.eval(&tab, "window.answers.length") == json!(1));
    assert_eq!(
        f.eval(&tab, "JSON.stringify(window.answers[0])"),
        json!(r#"{"token":"signed-in","cookie":"session=opener"}"#),
        "the window is in the tab's session"
    );
    let popped: Vec<BrowserPopupOutcome> = f.service.open_engine_popups();
    assert!(popped.is_empty(), "it is not a tab as well: {popped:?}");
    f.engine.shutdown();
}

/// ts: a popup's document title never replaces its fixed native title
#[test]
fn a_popups_document_title_never_replaces_its_fixed_native_title() {
    let f = Fixture::launch();
    let tab = f.open_tab();
    let window = f.open_window(&tab, "/sign-in");
    let check = |title: &str| {
        assert_eq!(f.ask(&window, "document.title"), json!(title));
        let seen = f.windows().pop().expect("the window");
        assert_eq!(seen["title"], json!("Aiden Browser Popup"), "{seen}");
        assert_eq!((&seen["width"], &seen["height"]), (&json!(640.0), &json!(720.0)), "whatever the page asked for");
        let shown = f.engine.test_hook("test_windows", json!({})).expect("the engine's windows");
        assert_eq!(shown["onScreen"], json!(0), "a test's engine shows nothing: {shown}");
    };
    check("Sign in - Provider");
    f.ask(&window, "location.href = '/consent'; 0");
    f.until("the next page", || f.ask(&window, "document.title") == json!("Consent"));
    check("Consent");
    f.engine.shutdown();
}

#[test]
fn the_page_and_its_window_talk_until_the_page_closes_it() {
    let f = Fixture::launch();
    let tab = f.open_tab();
    let window = f.open_window(&tab, "/sign-in");
    f.eval(&tab, "window.popup.postMessage('from the page', location.origin)");
    f.until("the window hears the page", || f.ask(&window, "window.heard") == json!("from the page"));
    f.service.follow_popup_windows();
    assert!(f.service.has_popup_window(&tab), "the tab waits for its window");

    f.eval(&tab, "window.popup.close()");
    f.until("the window closes", || f.windows().is_empty());
    f.until("the page knows", || f.eval(&tab, "window.popup.closed") == json!(true));
    f.service.follow_popup_windows();
    assert!(!f.service.has_popup_window(&tab));
    // Chromium decides whether to exit a little after a window is gone.
    std::thread::park_timeout(Duration::from_millis(500));
    assert_eq!(f.eval(&tab, "1 + 1"), json!(2), "the tab runs on");
    f.engine.shutdown();
}

/// Auth0's popup mode: an empty window at the click, its address once the page knows it.
#[test]
fn an_empty_window_can_be_sent_to_the_sign_in_later() {
    let f = Fixture::launch();
    let tab = f.open_tab();
    assert_eq!(
        f.eval(
            &tab,
            "window.popup = window.open('', 'authorize', 'left=10,top=10,width=400,height=600'); !!window.popup"
        ),
        json!(true)
    );
    f.eval(&tab, "window.popup.location.href = '/sign-in'; 0");
    f.until("the sign-in answers its opener", || f.eval(&tab, "window.answers.length") == json!(1));
    f.engine.shutdown();
}

#[test]
fn a_link_to_a_new_tab_is_still_a_tab_and_no_link_setting_takes_a_sign_in_away() {
    let f = Fixture::launch();
    let tab = f.open_tab();
    let url = format!("{}/consent", f.site.origin);
    assert_eq!(f.eval(&tab, &format!("window.open('{url}') === null")), json!(true), "no window with an opener");
    assert!(f.windows().is_empty());
    let opened = f.service.open_engine_popups();
    assert!(matches!(opened.as_slice(), [BrowserPopupOutcome::Tab { .. }]), "{opened:?}");

    f.service.update_defaults(|defaults| defaults.link_opening = BrowserLinkOpening::External);
    f.eval(&tab, &format!("window.open('{url}'); 0"));
    let opened = f.service.open_engine_popups();
    assert_eq!(opened, [BrowserPopupOutcome::External(url)]);
    f.open_window(&tab, "/sign-in");
    f.until("the sign-in answers its opener", || f.eval(&tab, "window.answers.length") == json!(1));
    assert!(f.service.open_engine_popups().is_empty(), "the system browser gets no part of it");
    f.engine.shutdown();
}

#[test]
fn a_window_has_no_more_rights_than_its_tab() {
    let f = Fixture::launch();
    let tab = f.open_tab();
    let window = f.open_window(&tab, "/consent");
    let here = f.ask(&window, "location.href");

    // It opens nothing of its own, neither a window nor a tab.
    assert_eq!(f.ask(&window, "window.open('/form', 'more', 'width=300,height=300') === null"), json!(true));
    assert_eq!(f.ask(&window, "window.open('/form') === null"), json!(true));
    assert_eq!(f.windows().len(), 1);
    assert!(f.service.open_engine_popups().is_empty());

    // It goes nowhere a tab may not go, and opens nowhere either.
    let refused = [
        "file:///etc/hosts".to_owned(),
        f.site.origin.replace("http://", "http://user:secret@") + "/form",
        "data:text/html,<title>data</title>".to_owned(),
    ];
    for url in &refused {
        f.eval(&tab, &format!("window.popup.location.href = '{url}'; 0"));
        f.ask(&window, &format!("location.href = '{url}'; 0"));
        std::thread::park_timeout(Duration::from_millis(150));
        assert_eq!(f.ask(&window, "location.href"), here, "{url}");
        f.eval(&tab, &format!("window.open('{url}', 'refused', 'width=300,height=300'); 0"));
        assert_eq!(f.windows().len(), 1, "{url}");
        f.service.open_engine_popups();
    }

    // It is refused every permission.
    for (ask, answer) in [
        ("Notification.requestPermission()", "denied"),
        (
            "new Promise((done) => navigator.geolocation.getCurrentPosition(() => done('granted'), () => done('denied')))",
            "denied",
        ),
        ("navigator.mediaDevices.getUserMedia({ audio: true }).then(() => 'granted', () => 'denied')", "denied"),
    ] {
        assert_eq!(f.ask(&window, ask), json!(answer), "{ask}");
    }

    // A tab has a few of them at most.
    for _ in 0..8 {
        f.eval(&tab, "window.last = window.open('/consent', '_blank', 'width=300,height=300'); 0");
    }
    assert_eq!(f.windows().len(), 4);
    assert_eq!(f.eval(&tab, "window.last === null"), json!(true), "the page is told no");
    f.engine.shutdown();
}

#[test]
fn a_window_closes_with_its_tab_and_only_with_its_own() {
    let f = Fixture::launch();
    let (first, second) = (f.open_tab(), f.open_tab());
    f.open_window(&first, "/consent");
    let left = f.open_window(&second, "/consent");
    f.service.follow_popup_windows();

    f.service.close_tab(WS, &first).expect("close");
    assert!(!f.service.has_popup_window(&first));
    f.until("its window goes with it", || f.windows().len() == 1);
    assert_eq!(f.windows()[0]["popupId"], json!(left));
    assert_eq!(f.eval(&second, "window.popup.closed"), json!(false));
    f.engine.shutdown();
}

#[test]
fn a_private_tabs_window_stays_in_the_private_session() {
    let f = Fixture::launch();
    let ordinary = f.open_tab();
    f.eval(&ordinary, "document.cookie = 'who=ordinary'");
    let url = format!("{}/consent", f.site.origin);
    let private =
        f.service.create_tab(UserAction::explicit(), WS, Some(&url), Some("incognito"), None, true).expect("a tab");
    let private = private.tab_id.expect("its id");
    let window = f.open_window(&private, "/consent");
    assert_eq!(f.ask(&window, "document.cookie"), json!(""), "it sees nothing of the ordinary session");
    f.ask(&window, "document.cookie = 'who=private'");
    assert_eq!(f.eval(&private, "document.cookie"), json!("who=private"));
    assert_eq!(f.eval(&ordinary, "document.cookie"), json!("session=opener; who=ordinary"));

    f.service.close_tab(WS, &private).expect("close");
    assert!(f.windows().is_empty(), "nothing of the private session is left when its last tab is gone");
    f.engine.shutdown();
}

#[test]
fn a_person_can_type_in_a_window_at_once_and_close_it_with_a_key() {
    let f = Fixture::launch();
    let tab = f.open_tab();
    let window = f.open_window(&tab, "/form");
    let field = |of: &str| f.ask(&window, &format!("document.querySelector('input').{of}"));
    f.press(&window, "h", 4, false);
    f.press(&window, "i", 34, false);
    f.until("the keys reach the page, with no click first", || field("value") == json!("hi"));

    // No app menu is there to answer these.
    f.press(&window, "a", 0, true);
    f.until("⌘A selects all", || field("selectionEnd - document.querySelector('input').selectionStart") == json!(2));
    f.press(&window, "w", 13, true);
    f.until("⌘W closes the window", || f.windows().is_empty());
    f.until("and the page knows", || f.eval(&tab, "window.popup.closed") == json!(true));
    f.engine.shutdown();
}

/// `reserveUrl` and `commitConsumer` for `browser-popup:…`: the server of a local file's preview stays
/// up as long as a window shows it, and goes with the window.
#[test]
fn a_local_preview_stays_up_while_a_window_shows_it() {
    let folder = tempfile::tempdir().expect("a workspace");
    let root = std::fs::canonicalize(folder.path()).expect("its path");
    std::fs::write(root.join("index.html"), "<!doctype html><title>Index</title><p>Index</p>").expect("write");
    std::fs::write(root.join("popup.html"), "<!doctype html><title>Popup</title><p>Popup</p>").expect("write");
    let files = BrowserFileService::new(BrowserFileServiceOptions {
        get_workspace: Arc::new(move |id| {
            (id == WS).then(|| BrowserFileWorkspace {
                id: WS.to_owned(),
                folder_path: Some(root.clone()),
                permission: "full".to_owned(),
            })
        }),
        before_read: None,
        before_discovery_read: None,
        on_lifecycle: None,
    });
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let preview = runtime
        .block_on(files.open(WS, "index.html", None, Some(&["popup.html".to_owned()]), None))
        .expect("the preview");

    let f = Fixture::launch();
    f.service.attach_files(Arc::clone(&files));
    let opened = f.service.create_tab(UserAction::explicit(), WS, Some(&preview.url), None, None, true).expect("a tab");
    let tab = opened.tab_id.expect("its id");
    files.commit_consumer(WS, &tab, &preview.url);
    preview.release();
    let window = f.open_window(&tab, "/popup.html");
    assert_eq!(f.ask(&window, "document.title"), json!("Popup"), "it may read what its opener may");
    f.service.follow_popup_windows();

    let follow = || {
        f.service.apply_engine_page_updates(WS);
        f.service.follow_popup_windows();
    };
    f.eval(&tab, &format!("location.href = '{}/consent'; 0", f.site.origin));
    f.until("the tab leaves the preview", || {
        follow();
        f.eval(&tab, "document.title") == json!("Consent")
    });
    for _ in 0..10 {
        follow();
        std::thread::park_timeout(Duration::from_millis(20));
    }
    assert_eq!(files.preview_grants().len(), 1, "the window still shows it");
    f.ask(&window, "location.reload()");
    f.until("the window reads it again", || {
        follow();
        f.ask(&window, "document.title") == json!("Popup")
    });

    f.service.close_tab(WS, &tab).expect("close");
    assert!(files.preview_grants().is_empty(), "nobody shows it any more");
    f.engine.shutdown();
}

#[test]
fn an_engine_that_quits_with_a_sign_in_window_open_ends_cleanly() {
    let site = site();
    let dir = tempfile::tempdir().expect("engine profile");
    quits_cleanly("a sign-in window open", || {
        let mut engine = Engine::start(&dir.path().join("profile"), "--test-hooks");
        engine.open_page("a", &format!("{}/", site.origin));
        assert_eq!(engine.eval("a", "!!window.open('/sign-in', 'signin', 'width=500,height=600')"), json!(true));
        let opened = engine.call("test_popups", &json!({}));
        assert_eq!(opened.as_array().map(Vec::len), Some(1), "{opened}");
        engine
    });
}

/// `will-download` of a page that is no tab: "Browser downloads require a visible owned tab".
#[test]
fn a_window_saves_no_file() {
    let site = site();
    let dir = tempfile::tempdir().expect("engine profile");
    let mut engine = Engine::start(&dir.path().join("profile"), "--test-hooks");
    engine.open_page("a", &format!("{}/", site.origin));
    let save = "{ const a = document.createElement('a'); a.href = URL.createObjectURL(new Blob(['x'])); a.download = 'x.txt'; a.click(); } 0";
    let saved = |engine: &mut Engine| {
        std::thread::park_timeout(Duration::from_millis(500));
        engine.call("downloads_list", &json!({}))["downloads"].as_array().map(Vec::len)
    };
    engine.eval("a", save);
    assert_eq!(saved(&mut engine), Some(1), "a tab does");
    engine.eval("a", "window.open('/consent', '_blank', 'width=500,height=600'); 0");
    std::thread::park_timeout(Duration::from_millis(500));
    let window = engine.call("test_popups", &json!({}))[0]["popupId"].clone();
    let params = json!({ "expression": save, "userGesture": true });
    engine.call("test_popup_cdp", &json!({ "popupId": window, "method": "Runtime.evaluate", "params": params }));
    assert_eq!(saved(&mut engine), Some(1), "its window does not");
    engine.call("shutdown", &json!({}));
}
