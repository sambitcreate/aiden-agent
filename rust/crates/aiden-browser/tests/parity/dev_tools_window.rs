//! Rust-only: the bundled engine and a tab's DevTools window, which Chromium shows itself
//! (Electron's `webContents.openDevTools({mode:'detach'})`). An engine a test starts keeps that window
//! off the screen, and an engine asked to quit while one is open still ends cleanly. The engine runs
//! without its host here, so that a test can see how the process ended.

#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader, Lines, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use aiden_core::Clock as _;
use serde_json::{Value, json};

use crate::engine_partitions::cookie_site;
use crate::generative_ui_containment::bundled_browser_engine;

struct Engine {
    process: Child,
    requests: ChildStdin,
    answers: Lines<BufReader<ChildStdout>>,
    last_id: u64,
}

impl Engine {
    /// Starts the engine with its profile in `profile`; `flag` is one of the two only tests pass.
    fn start(profile: &Path, flag: &str) -> Self {
        let mut process = Command::new(bundled_browser_engine())
            .arg(flag)
            .env("AIDEN_BROWSER_PROFILE", profile)
            .env("AIDEN_BROWSER_MOCK_KEYCHAIN", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the engine");
        let requests = process.stdin.take().expect("stdin");
        let answers = BufReader::new(process.stdout.take().expect("stdout")).lines();
        Self { process, requests, answers, last_id: 0 }
    }

    fn send(&mut self, method: &str, params: &Value) {
        self.last_id += 1;
        writeln!(self.requests, "{}", json!({ "id": self.last_id, "method": method, "params": params })).expect("send");
    }

    fn call(&mut self, method: &str, params: &Value) -> Value {
        self.send(method, params);
        for line in self.answers.by_ref() {
            let mut answer: Value = serde_json::from_str(&line.expect("a line")).expect("JSON");
            if answer["id"] == json!(self.last_id) {
                assert_eq!(answer["error"], Value::Null, "{method}");
                return answer["result"].take();
            }
        }
        panic!("the engine ended before it answered {method}");
    }

    fn open_page(&mut self, tab: &str, url: &str) {
        self.call(
            "create_page",
            &json!({
                "tabId": tab, "workspaceId": "ws", "profileId": "work", "partition": "persist:work", "url": url, "width": 400, "height": 300, "wait": true,
            }),
        );
    }

    fn eval(&mut self, tab: &str, expression: &str) -> Value {
        let params = json!({ "tabId": tab, "action": "evaluate", "params": { "expression": expression } });
        self.call("interact", &params)["value"].take()
    }

    /// Opens `tab`'s DevTools, only in an engine that keeps the window off the screen: an older
    /// bundle does not know `test_windows` and fails here, before it would show one.
    fn open_dev_tools(&mut self, tab: &str) {
        self.call("test_windows", &json!({}));
        assert_eq!(self.call("devtools_open", &json!({ "tabId": tab }))["open"], json!(true));
    }

    /// Asks the engine to quit, as the app does, and answers how long that took. It must have shut
    /// Chromium down. Other codes: none, it crashed; 40, it gave up on DevTools and left without
    /// `cef::shutdown`; 2, Chromium's own limit on macOS, its teardown took over 10 s.
    #[track_caller]
    fn quit(mut self, what: &str) -> Duration {
        let clock = aiden_core::SystemClock::new();
        self.send("shutdown", &json!({}));
        let code = self.process.wait().expect("wait").code();
        let took = clock.monotonic();
        assert_eq!(code, Some(0), "{what}, after {took:?}");
        took
    }

    /// [`Self::quit`] before the app would end the engine.
    #[track_caller]
    fn quit_in_time(self, what: &str) {
        let took = self.quit(what);
        assert!(took < Duration::from_secs(3), "{what}: quitting took {took:?}");
    }
}

#[test]
fn a_tests_engine_keeps_a_dev_tools_window_off_the_screen() {
    let dir = tempfile::tempdir().expect("engine profile");
    let mut engine = Engine::start(&dir.path().join("profile"), "--test-hooks");
    let site = cookie_site();
    engine.open_page("a", &site);
    engine.open_page("b", &site);
    engine.open_dev_tools("a");
    // Long enough for the front-end to load, which is when Chromium shows the window again.
    for _ in 0..40 {
        let seen = engine.call("test_windows", &json!({}));
        assert_eq!(seen["devTools"], json!(1), "{seen}");
        assert!(seen["windows"].as_u64() >= Some(1), "DevTools has a window: {seen}");
        assert_eq!(seen["onScreen"], json!(0), "{seen}");
        std::thread::park_timeout(Duration::from_millis(50));
    }

    engine.call("devtools_close", &json!({ "tabId": "a" }));
    let clock = aiden_core::SystemClock::new();
    while engine.call("test_windows", &json!({}))["devTools"] != json!(0) {
        assert!(clock.monotonic() < Duration::from_secs(10), "the window never closed");
        std::thread::park_timeout(Duration::from_millis(20));
    }
    // Chromium decides whether to exit a little after the window is gone.
    for _ in 0..10 {
        for tab in ["a", "b"] {
            assert_eq!(engine.eval(tab, "1 + 1"), json!(2), "page {tab} still runs once the window is gone");
        }
        std::thread::park_timeout(Duration::from_millis(50));
    }
    engine.quit("DevTools closed before");
}

#[test]
fn an_engine_that_quits_with_dev_tools_open_ends_cleanly() {
    let site = cookie_site();
    for loading in [Duration::ZERO, Duration::from_millis(300), Duration::from_millis(1500)] {
        let dir = tempfile::tempdir().expect("engine profile");
        let profile = dir.path().join("profile");

        let mut engine = Engine::start(&profile, "--test-hooks");
        engine.open_page("a", &format!("{site}/set"));
        engine.open_dev_tools("a");
        std::thread::park_timeout(loading);
        engine.quit_in_time(&format!("a lasting profile, DevTools open for {loading:?}"));
        let mut engine = Engine::start(&profile, "--test-hooks");
        engine.open_page("a", &format!("{site}/read"));
        assert_eq!(engine.eval("a", "document.cookie"), json!("k=v1"), "the profile keeps its cookies");
        engine.quit("without DevTools");

        // `--ephemeral` alone has no test hooks; the engine above showed that this bundle hides windows.
        let mut engine = Engine::start(&profile, "--ephemeral");
        engine.open_page("a", &site);
        engine.call("devtools_open", &json!({ "tabId": "a" }));
        std::thread::park_timeout(loading);
        engine.quit_in_time(&format!("a throwaway profile, DevTools open for {loading:?}"));
        let left = std::fs::read_dir(dir.path().join("profile-throwaway")).expect("the throwaway folder").count();
        assert_eq!(left, 0, "a throwaway profile is removed");
    }
}
