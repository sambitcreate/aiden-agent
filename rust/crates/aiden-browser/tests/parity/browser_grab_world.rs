//! port-of: main/services/browser/grab-world.test.ts
//!
//! TS evaluates the scripts in happy-dom windows and drives `FrameworkBridge` directly. Here the
//! same scripts (`browser_grab_inspector_script` / `browser_grab_runtime_script` /
//! `browser_grab_start_script` around the real bundle) run in the bundled CEF engine on a loopback
//! page: the inspector in the page's world, the runtime in Grab's isolated world. The bridge is
//! the one inside the runtime, so what it read over its channel is read from the payload of a
//! real shift-click grab (`componentName`, `source`, `props`), exactly the fields the bridge's
//! `inspect` answer fills.

use aiden_browser::grab_world::{BrowserGrabBudget, GrabBudgetDecision};
#[cfg(target_os = "macos")]
use aiden_browser::{
    grab_runtime::BROWSER_GRAB_RUNTIME_SOURCE,
    grab_world::{
        GrabAccent, GrabStartOptions, browser_grab_inspector_script, browser_grab_runtime_script,
        browser_grab_start_script,
    },
};
#[cfg(target_os = "macos")]
use serde_json::{Value, json};

#[cfg(target_os = "macos")]
use crate::browser_grab_sanitize::live::Page;

/// `FIXTURE`.
#[cfg(target_os = "macos")]
const FIXTURE: &str = r#"<!doctype html><title>Grab world</title><body><main id="app"><section id="hero"><button id="cta">Go</button><input id="secret" type="password"></section></main><p id="plain">Plain</p></body>"#;

/// `withReactFibers(window)`, in the page's own world.
#[cfg(target_os = "macos")]
const WITH_REACT_FIBERS: &str = r#"(() => {
  const app = document.getElementById("app");
  const section = document.getElementById("hero");
  const button = document.getElementById("cta");
  const input = document.getElementById("secret");
  function LandingHero() {}
  const heroFiber = {
    tag: 0,
    type: LandingHero,
    memoizedProps: { variant: "primary", value: "typed-secret" },
    _debugSource: { fileName: "/src/LandingHero.tsx", lineNumber: 4, columnNumber: 2 },
    return: { tag: 5, type: "main", stateNode: app, return: null },
  };
  const sectionFiber = { tag: 5, type: "section", stateNode: section, return: heroFiber };
  section["__reactFiber$t"] = sectionFiber;
  button["__reactFiber$t"] = { tag: 5, type: "button", stateNode: button, return: sectionFiber };
  input["__reactFiber$t"] = { tag: 5, type: "input", stateNode: input, return: heroFiber };
  return true;
})()"#;

#[cfg(target_os = "macos")]
fn start_script(channel: &str) -> String {
    browser_grab_start_script(&GrabStartOptions {
        accent: GrabAccent { bg: "#000000".to_owned(), fg: "#ffffff".to_owned() },
        inspector_channel: channel.to_owned(),
    })
}

/// Installs the runtime in Grab's world and starts a session asking `channel` (no inspector).
#[cfg(target_os = "macos")]
fn start_session(page: &Page, channel: &str) {
    page.eval_isolated(&browser_grab_runtime_script(BROWSER_GRAB_RUNTIME_SOURCE));
    assert_eq!(page.eval_isolated(&start_script(channel)), json!(true));
}

#[cfg(target_os = "macos")]
fn stop_session(page: &Page) {
    page.eval_isolated("globalThis.__aidenGrabStop(); true");
}

/// ts: the page's world gets only the framework inspector, never Grab's controls, and the isolated runtime installs once
#[cfg(target_os = "macos")]
#[test]
fn the_pages_world_gets_only_the_framework_inspector_never_grabs_controls_and_the_isolated_runtime_installs_once() {
    let window = Page::open(FIXTURE);
    window.eval(&browser_grab_inspector_script(BROWSER_GRAB_RUNTIME_SOURCE, "aiden-grab-test"));
    for name in ["__aidenGrabStart", "__aidenGrabNext", "__aidenGrabResume", "__aidenGrabStop"] {
        assert_eq!(window.eval(&format!("typeof window.{name}")), json!("undefined"), "{name}");
    }

    let isolated = Page::open(FIXTURE);
    isolated.eval_isolated(&browser_grab_runtime_script(BROWSER_GRAB_RUNTIME_SOURCE));
    isolated.eval_isolated("globalThis.__start = globalThis.__aidenGrabStart; true");
    assert_eq!(isolated.eval_isolated("typeof globalThis.__aidenGrabStart"), json!("function"));
    assert_eq!(isolated.eval_isolated(&start_script("c")), json!(true));
    // Installing again for the same document keeps the running session's runtime.
    isolated.eval_isolated(&browser_grab_runtime_script(BROWSER_GRAB_RUNTIME_SOURCE));
    assert_eq!(isolated.eval_isolated("globalThis.__aidenGrabStart === globalThis.__start"), json!(true));
    stop_session(&isolated);
}

/// ts: the framework bridge reads component names and props from the page's world over its own channel
#[cfg(target_os = "macos")]
#[test]
fn the_framework_bridge_reads_component_names_and_props_from_the_pages_world_over_its_own_channel() {
    let window = Page::open(FIXTURE);
    assert_eq!(window.eval(WITH_REACT_FIBERS), json!(true));
    window.eval(&browser_grab_inspector_script(BROWSER_GRAB_RUNTIME_SOURCE, "aiden-grab-a"));

    start_session(&window, "aiden-grab-a");
    let button = window.shift_grab("#cta");
    assert_eq!(button["componentName"], json!("LandingHero"));
    assert_eq!(window.shift_grab("#plain").get("componentName"), None);

    assert_eq!(button["source"]["fileName"], json!("/src/LandingHero.tsx"));
    assert_eq!(button["props"]["variant"], json!("primary"));
    // A credential target's props carry no contents.
    let input = window.shift_grab("#secret");
    assert_eq!(input["sensitiveTarget"], json!(true));
    assert_ne!(input.get("props").and_then(|p| p.get("value")), Some(&json!("typed-secret")));
    stop_session(&window);

    // Another session's channel, and a disposed one, get no answers.
    start_session(&window, "aiden-grab-b");
    assert_eq!(window.shift_grab("#cta").get("componentName"), None);
    stop_session(&window);
    // The `aiden-grab-a` session was disposed when it stopped: its inspector no longer answers.
    start_session(&window, "aiden-grab-a");
    assert_eq!(window.shift_grab("#cta").get("componentName"), None);
    stop_session(&window);
}

/// ts: an answer the bridge did not ask for is ignored
#[cfg(target_os = "macos")]
#[test]
fn an_answer_the_bridge_did_not_ask_for_is_ignored() {
    let window = Page::open(FIXTURE);
    window.eval(&browser_grab_inspector_script(BROWSER_GRAB_RUNTIME_SOURCE, "aiden-grab-c"));
    start_session(&window, "aiden-grab-c");
    let forged: Value = window.eval(
        r#"document.dispatchEvent(new CustomEvent("aiden-grab-c:reply", { detail: JSON.stringify("Forged") })); true"#,
    );
    assert_eq!(forged, json!(true));
    assert_eq!(window.shift_grab("#plain").get("componentName"), None);
    stop_session(&window);
}

/// ts: a grab session sends a bounded number of grabs, however quickly the person clicks
#[test]
fn a_grab_session_sends_a_bounded_number_of_grabs_however_quickly_the_person_clicks() {
    let mut budget = BrowserGrabBudget::new(3);
    assert_eq!(budget.admit(), GrabBudgetDecision::Send);
    assert_eq!(budget.admit(), GrabBudgetDecision::Send);
    assert_eq!(budget.admit(), GrabBudgetDecision::End);
}
