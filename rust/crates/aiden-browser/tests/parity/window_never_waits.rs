//! Rust-only: the person's browser commands against an engine that takes its time. In Electron the
//! guest's `loadURL`, `goBack`, `reload` and `sendInputEvent` return at once and the page's events
//! bring the rest (`main/services/browser/service.ts`); here the engine is another process, a
//! `/bin/sh` stand-in that holds its answers until the test lets them go. Every command is called
//! while an answer is held, so a command that waits for the page fails its test.

#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aiden_browser::core_helpers::BrowserActionSource;
use aiden_browser::engine::{
    BrowserEngine as _, BrowserEngineError, BrowserHistoryStep, BrowserService, NavigateOptions, NavigateReadiness,
    SidecarBrowserEngine, UserAction,
};
use aiden_browser::residency::TabResidency;
use aiden_browser::types::{BrowserCommandResult, BrowserTab, BrowserViewport, BrowserViewportMode};
use aiden_core::{Clock as _, SystemClock};

const WS: &str = "ws";
const PAGE: &str = "https://example.com/article";

/// The stand-in's own words: `reply JSON`, `fail TEXT`, `event NAME PARAMS`, and `hold NAME`, which
/// waits for [`Stub::let_go`]. `$tab` is the request's tab. It answers what `$body` does not take.
const PROLOGUE: &str = r#"#!/bin/sh
reply() { printf '{"id":%s,"result":%s}\n' "$id" "$1"; }
fail() { printf '{"id":%s,"error":"%s"}\n' "$id" "$1"; }
event() { printf '{"event":"%s","params":{"tabId":"%s",%s}}\n' "$1" "$tab" "$2"; }
hold() { : > "$0.$1.held"; while [ ! -e "$0.$1.go" ]; do sleep 0.02; done; }
page() {
  event nav '"kind":"commit","url":"https://example.com/article"'
  event tab_update '"url":"https://example.com/article","title":"Article","loading":false,"committedNavigation":1'
  event nav '"kind":"finish"'
}
started='{"url":"https://example.com/article","title":"","canGoBack":false,"canGoForward":false}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.log"
  id=${line#*\"id\":}; id=${id%%,*}
  method=${line#*\"method\":\"}; method=${method%%\"*}
  tab=${line#*\"tabId\":\"}; tab=${tab%%\"*}
  case "$method" in
"#;

struct Stub {
    dir: tempfile::TempDir,
    service: Arc<BrowserService>,
    engine: Arc<SidecarBrowserEngine>,
}

impl Stub {
    /// `body` is the `case` of the engine's methods that matter to a test.
    fn new(body: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("stub dir");
        let bin = dir.path().join("engine");
        let script = format!("{PROLOGUE}{body}\n  *) reply '{{}}' ;;\n  esac\ndone\n");
        std::fs::write(&bin, script).expect("write stub");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod stub");
        let engine = SidecarBrowserEngine::with_binary(bin).with_rpc_timeout(Duration::from_secs(20));
        let engine = Arc::new(engine);
        Self { service: Arc::new(BrowserService::new(engine.clone())), engine, dir }
    }

    fn file(&self, name: &str) -> PathBuf {
        let bin = self.dir.path().canonicalize().expect("stub dir");
        bin.join(format!("engine.{name}"))
    }

    fn held(&self, name: &str) {
        until(name, || self.file(&format!("{name}.held")).exists());
    }

    fn let_go(&self, name: &str) {
        std::fs::write(self.file(&format!("{name}.go")), "").expect("let go");
    }

    /// The requests the engine read, in order: method, tab and the key or address if it has one.
    fn requests(&self) -> Vec<(String, serde_json::Value)> {
        let log = std::fs::read_to_string(self.file("log")).unwrap_or_default();
        let requests = log.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok());
        requests.map(|r| (r["method"].as_str().unwrap_or_default().to_owned(), r["params"].clone())).collect()
    }

    fn asked(&self, method: &str) -> bool {
        self.requests().iter().any(|(asked, _)| asked == method)
    }

    fn open(&self, url: &str) -> Result<BrowserCommandResult, BrowserEngineError> {
        self.service.open_tab(UserAction::explicit(), WS, Some(url), None, None, true)
    }

    /// Opens a page and waits until the tab has it.
    fn opened(&self) -> String {
        let tab = self.open(PAGE).expect("open").tab_id.expect("a tab");
        until("the page", || !self.tab(&tab).loading && self.service.tab_residency(&tab) == TabResidency::Active);
        tab
    }

    /// The tab as the window's next tick finds it.
    fn tab(&self, id: &str) -> BrowserTab {
        drop(self.service.apply_engine_page_updates(WS));
        let state = self.service.get_state(WS);
        state.tabs.into_iter().find(|tab| tab.id == id).expect("the tab is open")
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        for held in ["create", "history", "input"] {
            self.let_go(held);
        }
        self.engine.shutdown();
    }
}

fn until(what: &str, mut there: impl FnMut() -> bool) {
    let clock = SystemClock::new();
    while !there() {
        assert!(clock.monotonic() < Duration::from_secs(15), "{what} did not come");
        std::thread::park_timeout(Duration::from_millis(10));
    }
}

/// What a request hears when the engine ends before it answers.
const DIED: &str = "EOF reading sidecar response";

const HELD_PAGE: &str = r#"create_page) hold create; reply "$started"; page ;;"#;
const PAGE_AT_ONCE: &str = r#"create_page) reply "$started"; page ;;"#;

#[test]
fn a_tab_is_there_before_its_page_and_the_page_names_it() {
    let stub = Stub::new(HELD_PAGE);
    let opened = stub.open(PAGE).expect("the engine is there");
    let id = opened.tab_id.expect("a tab");
    let tab = opened.state.tabs.first().expect("the tab is listed").clone();
    assert_eq!((tab.url.as_str(), tab.loading, tab.error), (PAGE, true, None));
    stub.held("create");

    // Other clicks while the engine is busy: another tab, a zoom, a size, and closing that tab again.
    let second = stub.open("https://example.com/second").expect("another tab").tab_id.expect("a tab");
    stub.service.resize_tab(&id, 640.0, 480.0, 2.0).expect("the slot moved");
    stub.service.set_zoom(WS, &id, 1.5);
    let narrow = BrowserViewport { mode: BrowserViewportMode::Responsive, ..BrowserViewport::default() };
    stub.service.try_set_viewport(WS, &id, narrow).expect("another viewport");
    let left = stub.service.close_tab(WS, &second).expect("close").state.tabs;
    assert_eq!(left.len(), 1);
    assert!(stub.tab(&id).loading, "the page is still held");
    assert!(stub.service.get_state(WS).history.is_empty(), "nobody has been there yet");

    stub.let_go("create");
    until("the title", || stub.tab(&id).title == "Article");
    let tab = stub.tab(&id);
    assert_eq!((tab.url.as_str(), tab.loading, tab.error), (PAGE, false, None));
    let visits = stub.service.get_state(WS).history;
    let visits: Vec<_> = visits.iter().map(|visit| (visit.url.as_str(), visit.title.as_str())).collect();
    assert_eq!(visits, [(PAGE, "Article")]);

    // The page got what the person had asked for meanwhile, and the closed tab left none behind.
    until("the page's size", || {
        let sent = stub.requests();
        let of = |method: &str| sent.iter().rfind(|(asked, p)| asked == method && p["tabId"] == id.as_str());
        of("resize").is_some_and(|(_, p)| p["width"] == 640.0)
            && of("set_page_state").is_some_and(|(_, p)| p["zoom"] == 1.5)
    });
    until("the closed tab's page to go", || {
        let sent = stub.requests();
        let last = sent.iter().rfind(|(asked, p)| {
            p["tabId"] == second.as_str() && matches!(asked.as_str(), "create_page" | "close_page")
        });
        last.is_none_or(|(asked, _)| asked == "close_page")
    });
}

#[test]
fn a_page_that_does_not_load_says_why_on_its_tab_and_reload_tries_again() {
    let stub = Stub::new(
        r#"create_page) hold create; reply "$started"
      event nav '"kind":"fail","code":-105,"name":"ERR_NAME_NOT_RESOLVED","description":"The name was not found."' ;;
    reload) hold history; reply "$started"; page ;;"#,
    );
    let id = stub.open(PAGE).expect("open").tab_id.expect("a tab");
    stub.let_go("create");
    until("the reason", || stub.tab(&id).error.is_some());
    let tab = stub.tab(&id);
    assert_eq!((tab.error.as_deref(), tab.loading), (Some("The name was not found."), false));
    until("the page", || stub.service.tab_residency(&id) == TabResidency::Active);

    let state = stub.service.step_tab(WS, &id, BrowserHistoryStep::Reload { ignore_cache: false }).expect("reload");
    assert_eq!(state.tabs[0].error, None, "the old reason goes at once");
    stub.held("history");
    stub.let_go("history");
    until("the title", || stub.tab(&id).title == "Article");
}

#[test]
fn an_engine_that_ends_while_a_page_opens_says_so_on_the_tab() {
    let stub =
        Stub::new(r#"create_page) [ -e "$0.create.go" ] || { hold create; exit 3; }; reply "$started"; page ;;"#);
    let id = stub.open(PAGE).expect("open").tab_id.expect("a tab");
    stub.held("create");
    stub.let_go("create");
    until("the reason", || stub.tab(&id).error.is_some());
    let tab = stub.tab(&id);
    assert!(!tab.loading);
    assert_eq!(tab.error, Some(BrowserEngineError::ProcessCrashed(DIED.to_owned()).to_string()));

    // Reload opens the page again, in a new engine, without waiting for it.
    let state = stub.service.step_tab(WS, &id, BrowserHistoryStep::Reload { ignore_cache: false }).expect("reload");
    assert!(state.tabs[0].loading && state.tabs[0].error.is_none());
    until("the title", || stub.tab(&id).title == "Article");
}

/// The engine ended while a page was open, and nothing said so to its tab: Reload and an address typed
/// into it open a page in a new engine. A tab of another engine than the running one has no page either.
#[test]
fn a_tab_whose_engine_ended_opens_its_page_again() {
    let stub = Stub::new(&format!("{PAGE_AT_ONCE}\n    find) exit 3 ;;\n    navigate) reply \"$started\" ;;"));
    let end_engine = |tab: &str| {
        drop(stub.service.find_in_tab(tab, "word", true, false, false));
        until("the end of the engine", || !stub.engine.is_running());
    };
    let pages = || stub.requests().iter().filter(|(method, _)| method == "create_page").count();
    let (first, second) = (stub.opened(), stub.opened());
    end_engine(&first);
    for (tab, opened) in [(&first, 3), (&second, 4)] {
        let step = BrowserHistoryStep::Reload { ignore_cache: false };
        let state = stub.service.step_tab(WS, tab, step).expect("reload");
        let tab_now = state.tabs.iter().find(|t| t.id == *tab).expect("the tab");
        assert!(tab_now.loading && tab_now.error.is_none(), "{tab_now:?}");
        until("the page", || !stub.tab(tab).loading && stub.service.tab_residency(tab) == TabResidency::Active);
        assert_eq!((pages(), stub.tab(tab).title.as_str()), (opened, "Article"));
    }

    end_engine(&first);
    let options = NavigateOptions {
        source: BrowserActionSource::User,
        readiness: NavigateReadiness::None,
        timeout_ms: None,
        signal: None,
        before_effect: None,
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    runtime.block_on(stub.service.navigate_command(WS, &second, PAGE, options)).expect("navigate");
    assert_eq!(pages(), 5);
    assert!(stub.asked("navigate"));
}

/// `context.beforeEffect` in the tab's queue: an address whose approval ended while it waited for its
/// turn is not opened.
#[test]
fn an_address_that_is_no_longer_allowed_is_not_opened() {
    let stub = Stub::new(PAGE_AT_ONCE);
    let id = stub.opened();
    let options = NavigateOptions {
        source: BrowserActionSource::Agent,
        readiness: NavigateReadiness::None,
        before_effect: Some(Arc::new(|| Err("The page changed.".to_owned()))),
        ..NavigateOptions::user()
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    let opened = runtime.block_on(stub.service.navigate_command(WS, &id, PAGE, options));
    assert_eq!(opened.err().as_deref(), Some("The page changed."));
    assert!(!stub.asked("navigate"));
}

/// The engine never answers a key: a command that waited for one would take 20 seconds.
#[test]
fn typed_letters_and_clicks_arrive_in_the_order_they_were_made() {
    let stub = Stub::new(&format!(
        "{PAGE_AT_ONCE}\n    input_mouse) hold input ;;\n    input_key|input_wheel) ;;\n    go_back) reply \"$started\" ;;"
    ));
    let id = stub.opened();
    let clock = SystemClock::new();
    let service = &stub.service;
    service.send_mouse(&id, "down", 5.0, 6.0, "left", 0, 1).expect("press");
    service.send_mouse(&id, "up", 5.0, 6.0, "left", 0, 1).expect("release");
    stub.held("input");
    let typed = "the quick brown fox jumps over the lazy dog";
    for letter in typed.chars().map(String::from) {
        service.send_key(&id, "down", &letter, Some(&letter), 0).expect("key down");
        service.send_key(&id, "up", &letter, None, 0).expect("key up");
    }
    service.send_wheel(&id, 5.0, 6.0, 0, -40, 0).expect("wheel");
    service.send_key(&id, "down", "Enter", None, 0).expect("enter");
    service.step_tab(WS, &id, BrowserHistoryStep::Back).expect("back");
    service.send_key(&id, "down", "!", Some("!"), 0).expect("a key for the page before");
    assert!(clock.monotonic() < Duration::from_secs(10), "nothing waited for the engine");
    assert_eq!(stub.requests().iter().filter(|(method, _)| method == "input_key").count(), 0, "it is still held");

    stub.let_go("input");
    until("the last key", || stub.requests().last().is_some_and(|(_, params)| params["text"] == "!"));
    let sent = stub.requests();
    let sent = &sent[sent.iter().position(|(method, _)| method == "input_mouse").expect("the press")..];
    let arrived: Vec<String> = sent
        .iter()
        .map(|(method, p)| match method.as_str() {
            "input_mouse" => p["kind"].as_str().unwrap_or_default().to_owned(),
            "input_key" if p["down"] == false => String::new(),
            "input_key" => p["text"].as_str().or(p["named"].as_str()).unwrap_or_default().to_owned(),
            other => other.to_owned(),
        })
        .collect();
    let letters: String = arrived[2..].iter().take(typed.len() * 2).map(String::as_str).collect();
    assert_eq!((&arrived[..2], letters.as_str()), (&["down".to_owned(), "up".to_owned()][..], typed));
    assert_eq!(&arrived[2 + typed.len() * 2..], ["input_wheel", "Enter", "go_back", "!"]);
}

#[test]
fn a_step_back_waits_for_nobody_and_a_refused_one_says_why() {
    let stub = Stub::new(&format!("{PAGE_AT_ONCE}\n    go_back) hold history; fail 'Tab is gone' ;;"));
    let id = stub.opened();
    stub.service.step_tab(WS, &id, BrowserHistoryStep::Back).expect("back");
    stub.held("history");
    // Another click while the engine is busy with the step.
    stub.service.set_floating(WS, &id, true).expect("float");
    assert_eq!(stub.tab(&id).error, None);
    stub.let_go("history");
    until("the reason", || stub.tab(&id).error.is_some());
    assert!(stub.tab(&id).error.is_some_and(|why| why.contains("Tab is gone")));
}

/// `create` in an agent's tools still returns a page that loaded, and the engine answers others meanwhile.
#[test]
fn an_agent_waits_for_its_page_and_the_window_does_not_wait_for_the_agent() {
    let stub = Stub::new("create_page) reply \"$started\" ;;\n    find) reply '{}'; page ;;");
    let service = Arc::clone(&stub.service);
    let agent = std::thread::spawn(move || {
        service.create_tab(UserAction::explicit(), WS, Some(PAGE), None, None, false).map(|result| result.state)
    });
    until("the agent's page", || stub.asked("create_page"));
    assert!(!agent.is_finished(), "the page has not loaded");
    let id = stub.requests().iter().find(|(method, _)| method == "create_page").expect("asked").1["tabId"].clone();
    stub.service.find_in_tab(id.as_str().expect("an id"), "word", true, false, false).expect("answered meanwhile");
    let state = agent.join().expect("the agent").expect("its page");
    assert_eq!((state.tabs[0].title.as_str(), state.tabs[0].loading), ("Article", false));
}

#[test]
fn stop_before_there_is_a_page_stops_the_page_when_it_comes() {
    let stub = Stub::new(HELD_PAGE);
    let id = stub.open(PAGE).expect("open").tab_id.expect("a tab");
    stub.held("create");
    let state = stub.service.stop_tab(WS, &id).expect("stop").state;
    assert!(!state.tabs[0].loading);
    stub.let_go("create");
    until("the stop", || stub.asked("stop"));
}

#[test]
fn a_private_tab_leaves_no_address_in_the_launcher() {
    let stub = Stub::new(PAGE_AT_ONCE);
    let private = |url| stub.service.open_tab(UserAction::explicit(), WS, Some(url), Some("incognito"), None, true);
    let id = private(PAGE).expect("open").tab_id.expect("a tab");
    until("the title", || stub.tab(&id).title == "Article");
    assert!(stub.service.get_state(WS).history.is_empty());
}

#[test]
fn a_missing_engine_opens_no_tab() {
    let engine = SidecarBrowserEngine::with_binary(PathBuf::from("/nonexistent/engine"));
    let service = Arc::new(BrowserService::new(Arc::new(engine)));
    let refused = service.open_tab(UserAction::explicit(), WS, Some(PAGE), None, None, true).expect_err("no engine");
    assert!(matches!(refused, BrowserEngineError::SidecarUnavailable(_)), "{refused:?}");
    assert!(service.get_state(WS).tabs.is_empty());
}
