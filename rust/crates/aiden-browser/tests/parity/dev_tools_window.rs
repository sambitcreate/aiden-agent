//! Rust-only: the bundled engine and a tab's DevTools window, which Chromium shows itself
//! (Electron's `webContents.openDevTools({mode:'detach'})`). An engine a test starts keeps that window
//! off the screen, and an engine asked to quit while one is open still ends cleanly. The engine runs
//! without its host here, so that a test can see how the process ended.

#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader, Lines, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use aiden_core::Clock as _;
use serde_json::{Value, json};

use crate::engine_partitions::cookie_site;
use crate::generative_ui_containment::bundled_browser_engine;

pub(crate) struct Engine {
    process: Child,
    requests: ChildStdin,
    answers: Lines<BufReader<ChildStdout>>,
    /// Says when the engine is done with its own part of a quit and calls `cef::shutdown`.
    closes: mpsc::Receiver<()>,
    last_id: u64,
}

impl Engine {
    /// Starts the engine with its profile in `profile`; `flag` is one of the two only tests pass.
    pub(crate) fn start(profile: &Path, flag: &str) -> Self {
        let mut process = Command::new(bundled_browser_engine())
            .arg(flag)
            .env("AIDEN_BROWSER_PROFILE", profile)
            .env("AIDEN_BROWSER_MOCK_KEYCHAIN", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the engine");
        let requests = process.stdin.take().expect("stdin");
        let answers = BufReader::new(process.stdout.take().expect("stdout")).lines();
        let log = BufReader::new(process.stderr.take().expect("stderr"));
        let (closed, closes) = mpsc::channel();
        std::thread::spawn(move || {
            for line in log.split(b'\n').map_while(Result::ok) {
                if line == b"aiden-browser-engine: shutting Chromium down" {
                    closed.send(()).ok();
                }
            }
        });
        Self { process, requests, answers, closes, last_id: 0 }
    }

    fn send(&mut self, method: &str, params: &Value) {
        self.last_id += 1;
        writeln!(self.requests, "{}", json!({ "id": self.last_id, "method": method, "params": params })).expect("send");
    }

    pub(crate) fn call(&mut self, method: &str, params: &Value) -> Value {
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

    pub(crate) fn open_page(&mut self, tab: &str, url: &str) {
        self.call(
            "create_page",
            &json!({
                "tabId": tab, "workspaceId": "ws", "profileId": "work", "partition": "persist:work", "url": url, "width": 400, "height": 300, "wait": true, "popupWindows": true,
            }),
        );
    }

    pub(crate) fn eval(&mut self, tab: &str, expression: &str) -> Value {
        let params = json!({ "tabId": tab, "action": "evaluate", "params": { "expression": expression } });
        self.call("interact", &params)["value"].take()
    }

    /// Opens `tab`'s DevTools, only in an engine that keeps the window off the screen: an older
    /// bundle does not know `test_windows` and fails here, before it would show one.
    fn open_dev_tools(&mut self, tab: &str) {
        self.call("test_windows", &json!({}));
        assert_eq!(self.call("devtools_open", &json!({ "tabId": tab }))["open"], json!(true));
    }

    /// Asks the engine to quit, as the app does. It has 2.5 s to close every window and tab, save the
    /// cookies and let go of its hold, and must then shut Chromium down. Whether it ended with code 0;
    /// `false` is code 2 after all of that, which `quits_cleanly` explains. Any other end fails at once:
    /// no code, it crashed; 40, it gave up on DevTools and left without `cef::shutdown`.
    #[track_caller]
    fn quit(mut self, what: &str) -> bool {
        let clock = aiden_core::SystemClock::new();
        self.send("shutdown", &json!({}));
        let closed = self.closes.recv();
        let took = clock.monotonic();
        let code = self.process.wait().expect("wait").code();
        assert!(closed.is_ok(), "{what}: the engine never said that it shuts Chromium down, code {code:?}");
        assert!(took <= Duration::from_millis(2500), "{what}: closing everything took {took:?}");
        assert!(matches!(code, Some(0 | 2)), "{what}: code {code:?} after {:?}", clock.monotonic());
        code == Some(0)
    }
}

/// Quits the engine `start` returns, which must end with code 0, or a fresh one after code 2: at most
/// two more.
///
/// Code 2 is Chromium's own limit on macOS (`chrome/browser/shutdown_watchdog_mac.cc`): it ends the
/// process when its teardown takes over 10 s. Nothing in the engine can shorten that teardown, and on
/// a busy Mac it hung in 3 of 90 quits, with DevTools and without. The app does not wait for it: it
/// ends the engine after 3 s, when the cookies are saved. A teardown that always hangs still fails.
#[track_caller]
pub(crate) fn quits_cleanly(what: &str, start: impl Fn() -> Engine) {
    for attempt in 1..=3 {
        if start().quit(what) {
            return;
        }
        eprintln!("{what}: Chromium's teardown took over 10 s, quit {attempt} of 3");
    }
    panic!("{what}: Chromium's teardown took over 10 s in all 3 quits");
}

#[test]
fn a_tests_engine_keeps_a_dev_tools_window_off_the_screen() {
    let dir = tempfile::tempdir().expect("engine profile");
    let site = cookie_site();
    quits_cleanly("DevTools closed before", || {
        let mut engine = Engine::start(&dir.path().join("profile"), "--test-hooks");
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
        engine
    });
}

#[test]
fn an_engine_that_quits_with_dev_tools_open_ends_cleanly() {
    let site = cookie_site();
    for loading in [Duration::ZERO, Duration::from_millis(300), Duration::from_millis(1500)] {
        let dir = tempfile::tempdir().expect("engine profile");
        let profile = dir.path().join("profile");

        quits_cleanly(&format!("a lasting profile, DevTools open for {loading:?}"), || {
            let mut engine = Engine::start(&profile, "--test-hooks");
            engine.open_page("a", &format!("{site}/set"));
            engine.open_dev_tools("a");
            std::thread::park_timeout(loading);
            engine
        });
        quits_cleanly("without DevTools", || {
            let mut engine = Engine::start(&profile, "--test-hooks");
            engine.open_page("a", &format!("{site}/read"));
            assert_eq!(engine.eval("a", "document.cookie"), json!("k=v1"), "the profile keeps its cookies");
            engine
        });

        // `--ephemeral` alone has no test hooks; the engine above showed that this bundle hides windows.
        quits_cleanly(&format!("a throwaway profile, DevTools open for {loading:?}"), || {
            let mut engine = Engine::start(&profile, "--ephemeral");
            engine.open_page("a", &site);
            engine.call("devtools_open", &json!({ "tabId": "a" }));
            std::thread::park_timeout(loading);
            engine
        });
        let left = std::fs::read_dir(dir.path().join("profile-throwaway")).expect("the throwaway folder").count();
        assert_eq!(left, 0, "a throwaway profile is removed");
    }
}
